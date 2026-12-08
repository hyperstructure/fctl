//! `/api/v1/sessions/*` and `/api/v1/projects/{id}/sessions`.

use crate::access;
use crate::ctx::Ctx;
use crate::db::{n, os, q, s};
use crate::error::{AppError, AppResult, conflict, forbidden, not_found, validation};
use crate::http;
use crate::internal::{
    self, ControlState, Deliver, Delivered, InitSession, Schedule, Stop, ViewerIdentity,
};
use crate::model::{CredentialRow, SESSION_SELECT, SessionRow, UserRow};
use fctl_domain::{naming, validate};
use fctl_proto::api::*;
use fctl_proto::event::{Attachment, EventBody, Interrupt, MessageSource, UserMessage};
use fctl_proto::runner::StopReason;
use fctl_proto::session::{SessionRole, SessionStatus, UserRef};
use fctl_proto::uplink::{Delivery, DeliveryKind};
use fctl_proto::{ApiError, ErrorCode, UserId};
use worker::{Request, Response};

/// The credential a session `user` starts or resumes in `workspace_id`
/// runs on: the one they chose for the workspace, else their default one.
pub async fn default_credential(
    ctx: &Ctx,
    user: &crate::model::UserRow,
    workspace_id: &str,
) -> AppResult<CredentialRow> {
    let chosen = credential_for(&ctx.db, user, workspace_id).await?;
    chosen.ok_or_else(|| {
        // A service account's person connects theirs themselves.
        let message = match ctx.service_account() {
            Some(_) => format!(
                "{} has no Claude subscription connected: sessions always run on their own, which they connect in fctl's Settings → Claude.",
                user.name
            ),
            None => "Connect your Claude subscription first (Settings → Claude). Sessions always run on your own subscription.".into(),
        };
        AppError(ApiError {
            code: ErrorCode::NotConfigured,
            message,
            field: Some("claude".into()),
            retry_after: None,
        })
    })
}

/// The Claude connection `user`'s sessions in `workspace_id` run on (see
/// [`default_credential`]), or `None` without one.
pub async fn credential_for(
    db: &worker::D1Database,
    user: &crate::model::UserRow,
    workspace_id: &str,
) -> AppResult<Option<CredentialRow>> {
    let creds: Vec<CredentialRow> = q(
        db,
        "SELECT * FROM claude_credentials WHERE user_id = ? AND status = 'active' ORDER BY created_at DESC",
        &[s(&user.id)],
    )?
    .all()
    .await?;
    let for_workspace = crate::workspaces::member(db, workspace_id, &user.id)
        .await?
        .and_then(|m| m.credential_id);
    Ok(for_workspace
        .as_deref()
        .and_then(|id| creds.iter().find(|c| c.id == id))
        .or_else(|| {
            user.default_credential_id
                .as_deref()
                .and_then(|id| creds.iter().find(|c| c.id == id))
        })
        .or_else(|| creds.first())
        .cloned())
}

#[derive(serde::Deserialize)]
struct Counter {
    #[serde(deserialize_with = "crate::db::int")]
    session_counter: i64,
}

pub async fn create(ctx: &mut Ctx, req: &mut Request, project_id: &str) -> AppResult<Response> {
    let body: CreateSessionRequest = http::body(req).await?;
    let p = access::project(ctx, project_id).await?;
    // A service account starts the sessions of the person it acts for,
    // who may start them there.
    let service_account = ctx.service_account().map(|sa| sa.id.clone());
    if service_account.is_some() && !fctl_domain::perm::can_start_sessions(p.role) {
        return Err(forbidden(&format!(
            "{} can't start sessions in {}: they need the editor role there.",
            ctx.user()?.name,
            p.row.name
        )));
    }
    p.require_editor()?;
    if p.row.archived_at.is_some() {
        return Err(conflict("This project is archived"));
    }
    // An autopilot's session works for it (`crate::autopilots`), as many at
    // once as its people let it.
    let autopilot = ctx.autopilot().cloned();
    if let Some(a) = &autopilot {
        crate::autopilots::crew_room(&ctx.db, a, ctx.now).await?;
    }
    let user = ctx.user()?.clone();
    let files = validate::attachment_ids(&body.attachments)?;
    let prompt = validate::message_with_files("prompt", &body.prompt, files.len())?;
    // A task of files alone is named after them, before an autopilot's note.
    let files_only = prompt.is_empty();
    // What its agent is told of the autopilot that starts it, after the task.
    let prompt = match &autopilot {
        Some(a) => {
            let called = user.called().unwrap_or_else(|| user.name.clone());
            crate::autopilots::crew_prompt(&ctx.db, a, &prompt, &called).await?
        }
        None => prompt,
    };
    let title = body
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(validate::session_title)
        .transpose()?;
    let model = body
        .model
        .as_deref()
        .filter(|m| !m.trim().is_empty())
        .map(validate::model)
        .transpose()?;
    let effort = body
        .effort
        .as_deref()
        .filter(|e| !e.trim().is_empty())
        .map(validate::effort)
        .transpose()?;
    let base_branch = body
        .base_branch
        .as_deref()
        .filter(|b| !b.trim().is_empty())
        .map(|b| validate::branch("base_branch", b))
        .transpose()?
        .unwrap_or_else(|| p.row.default_branch.clone());
    // What its agent may do on GitHub: what it asks, within its project
    // and the token that starts it.
    let github_access = fctl_domain::limits::session_github(
        body.github_access,
        p.row.settings().github_access,
        ctx.limits().and_then(|l| l.github_access),
    )
    .map_err(AppError)?;
    // Reaching GitHub's issues whatever the project's tracker says is for
    // those who may change the tracker.
    let github_issues = body.github_issues.unwrap_or(false);
    if github_issues && !fctl_domain::perm::can_manage_project(p.role) {
        return Err(forbidden(
            "Only the project's maintainers may start a session that reaches GitHub issues its ticket tracker doesn't",
        ));
    }
    let credential = default_credential(ctx, &user, p.workspace_id()).await?;
    let id = fctl_domain::ids::session_id(ctx.now);
    // The task's files belong to the new session from here on.
    let attachments = internal::claim_files(&ctx.env, &p.row.id, &id, &user.id, &files).await?;
    let title = title.unwrap_or_else(|| {
        if files_only {
            let names: Vec<&str> = attachments.iter().map(|a| a.name.as_str()).collect();
            naming::title_from_files(&names)
        } else {
            naming::title_from_prompt(&prompt)
        }
    });
    let prompt_attachments = if attachments.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&attachments)?)
    };
    // A per-project sequence number (#12).
    let counter: Option<Counter> = q(
        &ctx.db,
        "UPDATE projects SET session_counter = session_counter + 1 WHERE id = ? RETURNING session_counter",
        &[s(&p.row.id)],
    )?
    .first()
    .await?;
    let number = counter.map_or(1, |c| c.session_counter);
    let branch = match body.branch.as_deref().filter(|b| !b.trim().is_empty()) {
        Some(b) => validate::branch("branch", b)?,
        None => naming::session_branch(number as u32, &title),
    };
    let claude_session_id = fctl_domain::ids::uuid_v4();
    q(
        &ctx.db,
        "INSERT INTO sessions (id, project_id, number, title, prompt, prompt_attachments, status, created_by, credential_id, branch, base_branch, model, effort, \
         claude_session_id, stats, created_at, updated_at, last_activity_at, github_access, github_issues, autopilot_id, autopilot_role, \
         service_account_id) \
         VALUES (?, ?, ?, ?, ?, ?, 'queued', ?, ?, ?, ?, ?, ?, ?, '{}', ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            s(id.as_str()),
            s(&p.row.id),
            n(number),
            s(&title),
            s(&prompt),
            os(prompt_attachments.as_deref()),
            s(&user.id),
            s(&credential.id),
            s(&branch),
            s(&base_branch),
            os(model.as_deref()),
            os(effort.as_deref()),
            s(&claude_session_id),
            n(ctx.now),
            n(ctx.now),
            n(ctx.now),
            s(github_access.as_str()),
            n(i64::from(github_issues)),
            os(autopilot.as_ref().map(|a| a.project_id.as_str())),
            os(autopilot.as_ref().map(|_| "crew")),
            os(service_account.as_deref()),
        ],
    )?
    .run()
    .await?;
    // Following is not worth failing a session over: it can be done later.
    // Sessions a limited token starts, for CI or a bot, notify nobody unless
    // someone follows them: each review's end would. Nor do an autopilot's:
    // it hears of them itself, and asks people what only they can answer.
    // A service account's person follows theirs, as one they started: they
    // asked for it, in a program of their workspace's.
    if (ctx.limits().is_none() || service_account.is_some())
        && let Err(e) = crate::notify::follow_own(&ctx.db, id.as_str(), &user.id, ctx.now).await
    {
        worker::console_error!("following a new session failed: {}", e.0.message);
    }
    // Nor is remembering what it asked for: not an autopilot's choice, nor
    // a service account's, which aren't their person's.
    if autopilot.is_none()
        && service_account.is_none()
        && let Err(e) = remember_choice(
            ctx,
            &p.row.id,
            &user.id,
            model.as_deref(),
            effort.as_deref(),
        )
        .await
    {
        worker::console_error!("remembering a session's model failed: {}", e.0.message);
    }
    // Nor is noting when its person was last active, which sessions a
    // limited token starts don't count as.
    if ctx.limits().is_none()
        && let Err(e) = crate::auth::mark_active(&ctx.db, &user.id, ctx.now).await
    {
        worker::console_error!(
            "noting when a person was last active failed: {}",
            e.0.message
        );
    }
    let created = access::session(ctx, id.as_str()).await?;
    let session = created.row.to_session(Some(created.role));
    let stub = internal::session_stub(&ctx.env, id.as_str())?;
    let prompt_msg = UserMessage {
        slack: None,
        ticket: None,
        autopilot: autopilot.as_ref().map(|a| a.author()),
        wake: None,
        id: fctl_domain::ids::delivery_id(ctx.now),
        author: Some(user.to_ref()),
        text: prompt,
        source: source_of(ctx),
        attachments,
        follow_up: None,
        review: None,
    };
    let _: serde_json::Value = internal::post(
        &stub,
        "/init",
        &InitSession {
            session: session.clone(),
            prompt: prompt_msg,
        },
    )
    .await?;
    let fleet = internal::fleet_stub(&ctx.env)?;
    let _: serde_json::Value = internal::post(
        &fleet,
        "/schedule",
        &Schedule {
            session_id: id.clone(),
        },
    )
    .await?;
    ctx.audit_in(
        Some(p.workspace_id()),
        "session.created",
        Some(id.as_str()),
        Some(serde_json::json!({
            "project": p.row.slug,
            "number": number,
            "github_access": github_access,
            "github_issues": github_issues.then_some(true),
            "token": ctx.auth.as_ref().filter(|a| a.kind == TokenKind::Pat && a.autopilot.is_none() && a.service_account.is_none()).map(|a| &a.token_id),
            "autopilot": autopilot.as_ref().map(|a| &a.project_id),
        })),
    );
    http::created(&session)
}

/// Keeps the model and effort level a session in project `project_id` asked
/// for as `user_id`'s last ones there (`Project::last_model`), where the
/// web app's composer starts next time. `None`: the project's.
async fn remember_choice(
    ctx: &Ctx,
    project_id: &str,
    user_id: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> AppResult<()> {
    q(
        &ctx.db,
        "INSERT INTO project_choices (project_id, user_id, model, effort, updated_at) VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT (project_id, user_id) DO UPDATE SET model = excluded.model, effort = excluded.effort, \
         updated_at = excluded.updated_at",
        &[s(project_id), s(user_id), os(model), os(effort), n(ctx.now)],
    )?
    .run()
    .await?;
    Ok(())
}

pub fn source_of(ctx: &Ctx) -> MessageSource {
    match ctx.auth.as_ref().map(|a| a.kind) {
        Some(TokenKind::Web) => MessageSource::Web,
        Some(TokenKind::Cli) => MessageSource::Cli,
        _ => MessageSource::Api,
    }
}

/// The statuses of sessions that haven't ended, for SQL's `IN`.
const UNENDED: &str = "'queued','provisioning','preparing','running','idle','paused','stopping'";

/// `GET /api/v1/sessions`: the sessions the caller sees, in all their
/// workspaces (`?workspace=` one), newest first, without review agents'
/// (`?reviews=1` keeps them) or those of schedules that hide theirs
/// (`?hidden=1` keeps them). `?active_since=` leaves out those that
/// ended before then. `?number=12` with `?project=` is the one session
/// `project#12`, however many came after it.
pub async fn list(ctx: &Ctx, req: &Request) -> AppResult<Response> {
    let user = ctx.user()?;
    let settings = ctx.settings();
    let limit = http::query(req, "limit")
        .and_then(|l| l.parse::<i64>().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let before = http::query(req, "before").and_then(|b| b.parse::<i64>().ok());
    // Starting a session counts only while its person may start sessions
    // in its project, who then sees the project (`perm::session_role`).
    let mut sql = format!(
        "{SESSION_SELECT} WHERE wm.user_id IS NOT NULL AND (wm.role IN ('owner', 'admin') OR w.base_role != 'none' \
         OR m.role IS NOT NULL OR sh.role IS NOT NULL)"
    );
    let mut params = vec![s(&user.id)];
    if let Some(w) = http::query(req, "workspace") {
        params.push(s(&w));
        sql.push_str(&format!(
            " AND (w.id = ?{n} OR w.slug = ?{n})",
            n = params.len()
        ));
    }
    let project = http::query(req, "project");
    if let Some(project) = &project {
        let p = access::project(ctx, project).await?;
        params.push(s(&p.row.id));
        sql.push_str(&format!(" AND s.project_id = ?{}", params.len()));
    }
    if let Some(number) = http::query(req, "number") {
        if project.is_none() {
            return Err(validation(
                "number",
                "A session's number is its project's: say which with project",
            ));
        }
        let number: i64 = number
            .parse()
            .map_err(|_| validation("number", "A session's number, like 12"))?;
        params.push(n(number));
        sql.push_str(&format!(" AND s.number = ?{}", params.len()));
    }
    if let Some(status) = http::query(req, "status") {
        match status.as_str() {
            "active" => sql.push_str(&format!(" AND s.status IN ({UNENDED})")),
            "ended" => sql.push_str(" AND s.status IN ('stopped','failed')"),
            other => {
                let st = SessionStatus::parse(other)
                    .ok_or_else(|| validation("status", "Unknown status"))?;
                params.push(s(st.as_str()));
                sql.push_str(&format!(" AND s.status = ?{}", params.len()));
            }
        }
    }
    // The sessions at work at some time since then: those that haven't
    // ended, and those that ended since (the web app's sidebar lists the
    // last hour's). Each found by its own index, `sessions_status` and
    // `sessions_ended`, rather than among all the caller's sessions.
    if let Some(since) = http::query(req, "active_since") {
        let since: i64 = since.parse().map_err(|_| {
            validation(
                "active_since",
                "A time in milliseconds since 1970, like created_at",
            )
        })?;
        params.push(n(since));
        sql.push_str(&format!(
            " AND s.id IN (SELECT id FROM sessions WHERE status IN ({UNENDED}) \
             UNION ALL SELECT id FROM sessions WHERE ended_at >= ?{})",
            params.len()
        ));
    }
    if http::query(req, "mine").is_some_and(|v| v == "1" || v == "true") {
        match ctx.service_account().filter(|sa| sa.acting_for.is_none()) {
            // A service account's own, acting for nobody: those it started,
            // for whomever.
            Some(sa) => {
                params.push(s(&sa.id));
                sql.push_str(&format!(" AND s.service_account_id = ?{}", params.len()));
            }
            None => sql.push_str(" AND s.created_by = ?1"),
        }
    }
    // Those a service account started (`?service_account=sva_…`).
    if let Some(sa) = http::query(req, "service_account") {
        params.push(s(&sa));
        sql.push_str(&format!(" AND s.service_account_id = ?{}", params.len()));
    }
    // The sessions the caller started or follows (`session_followers`,
    // joined for the caller in SESSION_SELECT): what the web app's Needs
    // you looks through.
    if http::query(req, "yours").is_some_and(|v| v == "1" || v == "true") {
        sql.push_str(" AND (s.created_by = ?1 OR f.user_id IS NOT NULL)");
    }
    // The sessions that list a pull request, in a state, for the pull
    // requests page and the sidebar: among those `pull_request_sessions`
    // has, those whose own list (what their pages show, from their agents'
    // lookups and GitHub's webhooks) has one in that state; sessions from
    // before that list have their one. One nobody looked up counts as open.
    if let Some(pulls) = http::query(req, "pulls") {
        let states = match pulls.as_str() {
            "any" | "1" | "true" => None,
            "open" => Some("'open','draft','queued'"),
            "merged" => Some("'merged'"),
            "closed" => Some("'closed'"),
            _ => {
                return Err(validation("pulls", "Use open, merged, closed or any"));
            }
        };
        sql.push_str(" AND s.id IN (SELECT session_id FROM pull_request_sessions)");
        if let Some(states) = states {
            sql.push_str(&format!(
                " AND EXISTS (SELECT 1 FROM json_each(COALESCE(s.pull_requests, json_array(json_object('state', s.pr_state)))) j \
                 WHERE COALESCE(json_extract(j.value, '$.state'), 'open') IN ({states}))"
            ));
        }
    }
    // Review agents' sessions have a list of their own (the project's
    // reviews), and stay off the Agent Floor and the project's sessions.
    if !http::query(req, "reviews").is_some_and(|v| v == "1" || v == "true") {
        sql.push_str(" AND rv.session_id IS NULL");
    }
    // Nor do those of schedules that keep theirs off them, such as an
    // hourly triage's: their runs list them.
    // Nor do autopilots' own sessions: the Autopilot tab follows them.
    if !http::query(req, "hidden").is_some_and(|v| v == "1" || v == "true") {
        sql.push_str(" AND (sc.hide_sessions IS NULL OR sc.hide_sessions = 0)");
        sql.push_str(" AND (s.autopilot_role IS NULL OR s.autopilot_role != 'pilot')");
    }
    // The sessions of one autopilot (its home project, by id or slug): its
    // own and those it started.
    if let Some(autopilot) = http::query(req, "autopilot") {
        let home = access::project(ctx, &autopilot).await?;
        params.push(s(&home.row.id));
        sql.push_str(&format!(" AND s.autopilot_id = ?{}", params.len()));
    }
    if !http::query(req, "archived").is_some_and(|v| v == "1" || v == "true") {
        sql.push_str(" AND s.archived = 0");
    }
    if let Some(b) = before {
        params.push(n(b));
        sql.push_str(&format!(" AND s.created_at < ?{}", params.len()));
    }
    sql.push_str(&access::places_sql(ctx.limits(), &mut params));
    params.push(n(limit + 1));
    sql.push_str(&format!(
        " ORDER BY s.created_at DESC LIMIT ?{}",
        params.len()
    ));
    let mut rows: Vec<SessionRow> = q(&ctx.db, &sql, &params)?.all().await?;
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let next_before = if more {
        rows.last().map(|r| r.created_at)
    } else {
        None
    };
    http::ok(&SessionList {
        sessions: rows
            .iter()
            .filter_map(|r| {
                access::session_role(user, &settings, ctx.limits(), r)
                    .map(|role| r.to_session(Some(role)))
            })
            .collect(),
        next_before,
    })
}

pub async fn get(ctx: &Ctx, id: &str) -> AppResult<Response> {
    let a = access::session(ctx, id).await?;
    let mut session = a.row.to_session(Some(a.role));
    // Where its last snapshot is, for those who look (its details).
    session.snapshot = crate::snapshots::info(&ctx.db, id, ctx.now).await?;
    http::ok(&session)
}

pub async fn update(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: UpdateSessionRequest = http::body(req).await?;
    let a = access::session(ctx, id).await?;
    a.require_owner()?;
    let title = body
        .title
        .as_deref()
        .map(validate::session_title)
        .transpose()?;
    // Absent: unchanged. Empty: cleared.
    let description = body
        .description
        .as_deref()
        .map(validate::session_description)
        .transpose()?;
    let model = body.model.as_deref().map(validate::model).transpose()?;
    let effort = body.effort.as_deref().map(validate::effort).transpose()?;
    let stub = internal::session_stub(&ctx.env, id)?;
    // First, as SessionDO refuses a change a run under way can't take.
    let settings = model.is_some() || effort.is_some();
    if settings {
        refuse_review(&a.row)?;
        let _: serde_json::Value = internal::post(
            &stub,
            "/settings",
            &internal::SessionSettings {
                model: model.clone(),
                effort: effort.clone(),
                by: ctx.user()?.to_ref(),
            },
        )
        .await?;
    }
    // Its next run starts on the model and the effort level asked for.
    q(
        &ctx.db,
        "UPDATE sessions SET title = COALESCE(?, title), description = CASE WHEN ? THEN ? ELSE description END, \
         archived = COALESCE(?, archived), model = COALESCE(?, model), effort = COALESCE(?, effort), updated_at = ? WHERE id = ?",
        &[
            os(title.as_deref()),
            crate::db::b(description.is_some()),
            os(description.clone().flatten().as_deref()),
            body.archived.map_or(crate::db::null(), crate::db::b),
            os(model.as_deref()),
            os(effort.as_deref()),
            n(ctx.now),
            s(id),
        ],
    )?
    .run()
    .await?;
    if settings {
        ctx.audit_in(
            Some(a.workspace_id()),
            "session.settings_changed",
            Some(id),
            Some(serde_json::json!({ "model": model, "effort": effort })),
        );
    }
    let _: serde_json::Value = internal::post(
        &stub,
        "/control",
        &ControlState {
            title,
            description: description.map(Option::unwrap_or_default),
            archived: body.archived,
            ..Default::default()
        },
    )
    .await?;
    // Putting a session away hides it from its workspace's lists.
    if let Some(archived) = body.archived {
        ctx.audit_in(
            Some(a.workspace_id()),
            if archived {
                "session.archived"
            } else {
                "session.unarchived"
            },
            Some(id),
            None,
        );
    }
    get(ctx, id).await
}

/// Review agents' sessions take no messages, interrupts or resumes: their
/// agent reviews one commit, posts and ends.
pub fn refuse_review(row: &SessionRow) -> AppResult<()> {
    if row.is_review() {
        return Err(conflict(
            "Review agents take no messages: this one reviews its pull request's commit, posts what it found on GitHub, and ends. A new commit starts a new review.",
        ));
    }
    Ok(())
}

pub async fn send_message(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: SendMessageRequest = http::body(req).await?;
    let a = access::session(ctx, id).await?;
    a.require_editor()?;
    refuse_review(&a.row)?;
    let files = validate::attachment_ids(&body.attachments)?;
    let text = validate::message_with_files("text", &body.text, files.len())?;
    // A stopped session resumes for the message (SessionObject::wake).
    let status = a.row.status();
    if !status.accepts_messages() && !status.resumes_for_messages() {
        return Err(conflict("The session failed. Resume it to continue."));
    }
    // The paused autopilot whose own session this is, which the message
    // resumes: checked before anything goes.
    let waking = match body.wake_autopilot {
        Some(true) => wakes(ctx, &a.row).await?,
        _ => None,
    };
    let author = ctx.user()?.clone();
    let attachments = internal::claim_files(
        &ctx.env,
        &a.row.project_id,
        &a.row.session_id(),
        &author.id,
        &files,
    )
    .await?;
    // Each person's own, as over the viewer socket: someone else's id,
    // which is easy to guess, would make their message count as sent.
    let client_key = body.client_id.map(|c| format!("{}:{c}", author.id));
    // An autopilot's message to one of its sessions that rests, while as
    // many of them work as its people allow, waits for room.
    if let Some(caller) = ctx.autopilot()
        && let Some(held) = crate::autopilots::hold(
            ctx,
            caller,
            &a.row.id,
            &text,
            &attachments,
            client_key.as_deref(),
        )
        .await?
    {
        return http::ok(&held);
    }
    // On the Claude connection the autopilot runs on once resumed, as its
    // wake would move it, should someone take it over as they resume it.
    if let Some((_, on)) = &waking
        && a.row.credential_id.as_deref() != Some(on.credential.id.as_str())
        && let Ok(way) = fctl_domain::claude::moving(status)
    {
        move_to(
            &ctx.env,
            &ctx.db,
            &a.row.session_id(),
            way,
            &on.credential,
            &on.user.to_ref(),
            false,
            ctx.now,
        )
        .await?;
    }
    let delivery_id = deliver_message(
        ctx,
        id,
        text,
        &author,
        source_of(ctx),
        client_key,
        attachments,
    )
    .await?;
    // Then the autopilot: its wake finds the session about to take the
    // message up (`ap::own_status`) and reaches it there, at its next step,
    // rather than in a fresh session. The message went, whatever happens
    // here: a failure is no refusal, which people would send again.
    let (woke_autopilot, not_woken) = match &waking {
        None => (false, None),
        Some((r, _)) => {
            match crate::api::autopilots::resumed(ctx, r, crate::api::autopilots::With::Message)
                .await
            {
                Ok(Ok(())) => (true, None),
                // Resumed, or taken off, by someone else meanwhile: the
                // message went as it is.
                Ok(Err(crate::api::autopilots::NotResumed::NotPaused)) => (false, None),
                Ok(Err(why)) => (false, Some(why.message().to_owned())),
                Err(e) => {
                    worker::console_error!(
                        "session {id}: resuming its autopilot after a message: {}",
                        e.0.message
                    );
                    (
                        false,
                        Some(
                            "Resuming it failed: resume it on its project's Autopilot tab."
                                .to_owned(),
                        ),
                    )
                }
            }
        }
    };
    http::ok(&SendMessageResponse {
        delivery_id,
        held: None,
        woke_autopilot,
        not_woken,
    })
}

/// The resume of the paused autopilot whose own session `row` is, for a
/// message to it that wakes it (`SendMessageRequest::wake_autopilot`), with
/// the Claude connection it runs on then: `None` when it is on already,
/// and the message goes as it is.
async fn wakes(
    ctx: &Ctx,
    row: &SessionRow,
) -> AppResult<Option<(crate::api::autopilots::Resuming, crate::autopilots::Owner)>> {
    let (true, Some(home)) = (row.is_pilot(), row.autopilot_id.as_deref()) else {
        return Err(validation(
            "wake_autopilot",
            "Only a message to an autopilot's own session wakes it.",
        ));
    };
    match crate::autopilots::by_pilot(&ctx.db, &row.id).await? {
        None => {
            return Err(conflict(
                "The autopilot works in a newer session of its own now: send the message there, where it wakes.",
            ));
        }
        Some(a) if a.state() == fctl_proto::autopilot::AutopilotState::Off => {
            return Err(conflict(
                "This project is off autopilot: send the message without waking it, or put the project on autopilot again on its Autopilot tab.",
            ));
        }
        Some(_) => {}
    }
    let Some(r) = crate::api::autopilots::resuming(ctx, home).await? else {
        return Ok(None);
    };
    // One that couldn't run would pause again at its wake, its message
    // taken up alone.
    let on = r.runs_on(ctx).await?.map_err(|why| conflict(&why))?;
    Ok(Some((r, on)))
}

/// The autopilot whose request this is, as a message's author shows it.
fn message_autopilot(ctx: &Ctx) -> Option<fctl_proto::autopilot::AutopilotAuthor> {
    ctx.autopilot().map(|a| a.author())
}

/// Stores a message and queues it for the agent. Shared with SessionDO
/// viewer messages, which call the DO directly.
pub async fn deliver_message(
    ctx: &Ctx,
    session_id: &str,
    text: String,
    user: &UserRow,
    source: MessageSource,
    client_key: Option<String>,
    attachments: Vec<Attachment>,
) -> AppResult<fctl_proto::DeliveryId> {
    deliver_as(
        &ctx.env,
        session_id,
        fctl_domain::ids::delivery_id(ctx.now),
        text,
        user,
        source,
        client_key,
        attachments,
        message_autopilot(ctx),
    )
    .await
}

/// [`deliver_message`] as the delivery `delivery_id`, from `autopilot`
/// when one sends it: a message fctl held for room goes out this way
/// (`crate::autopilots::release`).
#[allow(clippy::too_many_arguments)]
pub async fn deliver_as(
    env: &worker::Env,
    session_id: &str,
    delivery_id: fctl_proto::DeliveryId,
    text: String,
    user: &UserRow,
    source: MessageSource,
    client_key: Option<String>,
    attachments: Vec<Attachment>,
    autopilot: Option<fctl_proto::autopilot::AutopilotAuthor>,
) -> AppResult<fctl_proto::DeliveryId> {
    let author = user.to_ref();
    let stub = internal::session_stub(env, session_id)?;
    let out: Delivered = internal::post(
        &stub,
        "/deliver",
        &Deliver {
            delivery: Delivery {
                id: delivery_id.clone(),
                kind: DeliveryKind::Message {
                    text: text.clone(),
                    author: Some(author.clone()),
                    author_called: user.called(),
                    attachments: attachments.clone(),
                    autopilot: autopilot.clone(),
                },
            },
            client_key,
            by_autopilot: false,
            event: EventBody::UserMessage(UserMessage {
                slack: None,
                ticket: None,
                autopilot,
                wake: None,
                id: delivery_id,
                author: Some(author),
                text,
                source,
                attachments,
                follow_up: None,
                review: None,
            }),
        },
    )
    .await?;
    Ok(out.delivery_id)
}

pub async fn interrupt(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let a = access::session(ctx, id).await?;
    a.require_editor()?;
    refuse_review(&a.row)?;
    let by = ctx.user()?.to_ref();
    let delivery_id = fctl_domain::ids::delivery_id(ctx.now);
    let stub = internal::session_stub(&ctx.env, id)?;
    let out: Delivered = internal::post(
        &stub,
        "/deliver",
        &Deliver {
            delivery: Delivery {
                id: delivery_id.clone(),
                kind: DeliveryKind::Interrupt {
                    by: Some(by.clone()),
                },
            },
            client_key: None,
            by_autopilot: ctx.autopilot().is_some(),
            event: EventBody::Interrupt(Interrupt {
                id: delivery_id,
                by: Some(by),
            }),
        },
    )
    .await?;
    http::ok(&SendMessageResponse {
        delivery_id: out.delivery_id,
        held: None,
        woke_autopilot: false,
        not_woken: None,
    })
}

/// Puts away the question the session's agent asks (`fctl ask`) without
/// answering it, for those who may answer it: the agent isn't woken, and
/// the transcript says who dismissed it. Answers the session as it is now.
pub async fn dismiss_question(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: DismissQuestionRequest = http::body(req).await?;
    let a = access::session(ctx, id).await?;
    a.require_editor()?;
    let stub = internal::session_stub(&ctx.env, id)?;
    let _: serde_json::Value = internal::post(
        &stub,
        "/dismiss-question",
        &internal::DismissQuestion {
            asked_at: body.asked_at,
            by: ctx.user()?.to_ref(),
        },
    )
    .await?;
    get(ctx, id).await
}

/// Passes on to the session's agent the findings of review `review`, which
/// fctl held back from it (`ReviewCheck::held_after`), or which went to no
/// session (`ReviewCheck::unsent`) where this one lists the review's pull
/// request: the agent gets the message from fctl it would have got, which
/// resumes a stopped session on the subscription it ran on, and those of as
/// many reviews in a row as the review's project's review agents pass on,
/// these included, before fctl holds them back again. For those who may
/// message the agent, and the autopilot that started the session or
/// manages it, which the transcript names (`autopilots::gate`).
pub async fn pass_on(ctx: &mut Ctx, id: &str, review: &str) -> AppResult<Response> {
    let a = access::session(ctx, id).await?;
    a.require_editor()?;
    refuse_review(&a.row)?;
    let Some(review) = fctl_proto::SessionId::parse(review) else {
        return Err(not_found("Review"));
    };
    let status = a.row.status();
    if !status.accepts_messages() && !status.resumes_for_messages() {
        return Err(conflict("The session failed. Resume it to continue."));
    }
    let mut by = ctx.user()?.to_ref();
    // The transcript says who passed them on: an autopilot acts as its
    // owner, but its owner didn't.
    if let Some(caller) = ctx.autopilot() {
        by.name = format!("{}'s autopilot", caller.project_slug);
    }
    if let Some(out) = crate::reviews::pass_on_unsent(ctx, &a.row, &review, &by).await? {
        ctx.audit_in(
            Some(a.workspace_id()),
            "review.unsent_passed_on",
            Some(id),
            Some(serde_json::json!({ "review": review })),
        );
        return http::ok(&SendMessageResponse {
            delivery_id: out.delivery_id,
            held: None,
            woke_autopilot: false,
            not_woken: None,
        });
    }
    let rounds = crate::reviews::rounds_of(&ctx.db, review.as_str()).await?;
    let stub = internal::session_stub(&ctx.env, id)?;
    let out: Delivered = internal::post(
        &stub,
        "/pass-on",
        &internal::PassOn {
            review: review.clone(),
            by,
            rounds,
            unsent: None,
        },
    )
    .await?;
    ctx.audit_in(
        Some(a.workspace_id()),
        "review.held_passed_on",
        Some(id),
        Some(serde_json::json!({ "review": review })),
    );
    http::ok(&SendMessageResponse {
        delivery_id: out.delivery_id,
        held: None,
        woke_autopilot: false,
        not_woken: None,
    })
}

/// The session's status as its SessionDO has it now, or as D1's row says
/// when the object can't say. The row follows the object's summary, but
/// only once a write to D1 lands: one that failed leaves it behind until
/// the object tries again (`fctl_domain::write_through`).
async fn status_now(ctx: &Ctx, row: &SessionRow) -> SessionStatus {
    #[derive(serde::Deserialize)]
    struct Live {
        status: SessionStatus,
    }
    let live = match internal::session_stub(&ctx.env, &row.id) {
        Ok(stub) => internal::get::<Live>(&stub, "/summary").await.ok(),
        Err(_) => None,
    };
    live.map_or_else(|| row.status(), |l| l.status)
}

pub async fn stop(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let a = access::session(ctx, id).await?;
    a.require_owner()?;
    // Over only when the object says so too: D1's row may say it stopped
    // while a write that says it runs again hasn't landed.
    if a.row.status().is_terminal() && status_now(ctx, &a.row).await.is_terminal() {
        return get(ctx, id).await;
    }
    let fleet = internal::fleet_stub(&ctx.env)?;
    let _: serde_json::Value = internal::post(
        &fleet,
        "/stop",
        &Stop {
            session_id: a.row.session_id(),
            reason: StopReason::User,
            destroy: false,
        },
    )
    .await?;
    ctx.audit_in(Some(a.workspace_id()), "session.stopped", Some(id), None);
    get(ctx, id).await
}

/// `POST /sessions/{id}/move`: the session leaves the runner it runs on,
/// which doesn't get it back, and starts on another that would run it, as
/// a resume there does (FleetDO's `move_session`). For a runner that went
/// quiet, or sleeps but for a moment now and then, which a session waits
/// for otherwise.
pub async fn move_off(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let a = access::session(ctx, id).await?;
    a.require_owner()?;
    refuse_review(&a.row)?;
    if status_now(ctx, &a.row).await.is_terminal() {
        return Err(conflict(
            "It isn't running: a resume starts it on any runner that would run it.",
        ));
    }
    let fleet = internal::fleet_stub(&ctx.env)?;
    let moved: internal::Moved = internal::post(
        &fleet,
        "/move",
        &internal::Move {
            session_id: id.to_owned(),
        },
    )
    .await?;
    ctx.audit_in(
        Some(a.workspace_id()),
        "session.moved",
        Some(id),
        Some(serde_json::json!({ "from": moved.from })),
    );
    get(ctx, id).await
}

pub async fn resume(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: ResumeSessionRequest = if http::header(req, "Content-Type").is_some() {
        http::body(req).await?
    } else {
        ResumeSessionRequest {
            prompt: None,
            attachments: Vec::new(),
        }
    };
    let a = access::session(ctx, id).await?;
    a.require_owner()?;
    refuse_review(&a.row)?;
    // As the object has it: D1's row may still say it runs after it failed
    // or stopped, while the write that says so hasn't landed.
    if !status_now(ctx, &a.row).await.is_terminal() {
        return Err(conflict("The session is still running"));
    }
    let user = ctx.user()?.clone();
    let files = validate::attachment_ids(&body.attachments)?;
    let prompt = body.prompt.as_deref().unwrap_or_default();
    let message = if files.is_empty() && prompt.trim().is_empty() {
        None
    } else {
        Some(validate::message_with_files("prompt", prompt, files.len())?)
    };
    // Resumed sessions run on the resumer's subscription, but for one people
    // started that an autopilot manages and resumes (`autopilots::gate`
    // lets it only for those it started, and those): it carries on on its
    // own, its people's, as a message to it would.
    let theirs = ctx.autopilot().is_some() && a.row.autopilot_role.is_none();
    let credential_id = match (theirs, a.row.credential_id.clone()) {
        // Only while its person may still run it there: otherwise it
        // would fail again at once, which wakes the autopilot to resume it.
        (true, Some(id)) => {
            if !crate::spec::credential_serves(&ctx.db, &id, &a.row.id).await? {
                return Err(conflict(
                    "The person whose Claude connection this session ran on can no longer run it: its people resume it.",
                ));
            }
            id
        }
        (true, None) => {
            return Err(conflict(
                "This session has no Claude connection to carry on with: its people resume it.",
            ));
        }
        (false, _) => default_credential(ctx, &user, a.workspace_id()).await?.id,
    };
    let attachments = internal::claim_files(
        &ctx.env,
        &a.row.project_id,
        &a.row.session_id(),
        &user.id,
        &files,
    )
    .await?;
    q(
        &ctx.db,
        "UPDATE sessions SET status = 'queued', status_reason = NULL, credential_id = ?, ended_at = NULL, updated_at = ? WHERE id = ?",
        &[s(&credential_id), n(ctx.now), s(id)],
    )?
    .run()
    .await?;
    if ctx.limits().is_none()
        && let Err(e) = crate::notify::follow_own(&ctx.db, id, &user.id, ctx.now).await
    {
        worker::console_error!("following a resumed session failed: {}", e.0.message);
    }
    let stub = internal::session_stub(&ctx.env, id)?;
    let _: serde_json::Value = internal::post(
        &stub,
        "/control",
        &ControlState {
            status: Some(SessionStatus::Queued),
            reason: Some("Resuming".into()),
            clear_runner: true,
            claude_user: (!theirs).then(|| user.to_ref()),
            ..Default::default()
        },
    )
    .await?;
    if let Some(text) = message {
        deliver_message(ctx, id, text, &user, source_of(ctx), None, attachments).await?;
    }
    let fleet = internal::fleet_stub(&ctx.env)?;
    let _: serde_json::Value = internal::post(
        &fleet,
        "/schedule",
        &Schedule {
            session_id: a.row.session_id(),
        },
    )
    .await?;
    ctx.audit_in(Some(a.workspace_id()), "session.resumed", Some(id), None);
    get(ctx, id).await
}

/// `POST /sessions/{id}/take-over`: the session runs on the caller's
/// Claude connection from now on (the one they chose for its workspace):
/// one that waits for its subscription's limit, or for a message, starts
/// again on theirs, where Claude continues the same conversation; a
/// stopped one resumes on it. For whoever may message its agent, and for
/// someone who moved to another connection of their own. Messages keep a
/// session on the subscription it ran on: this is how it moves.
pub async fn take_over(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let a = access::session(ctx, id).await?;
    a.require_editor()?;
    refuse_review(&a.row)?;
    if a.row.is_pilot() {
        return Err(conflict(
            "An autopilot's own session runs on its owner's Claude subscription: take the autopilot over, on its Autopilot tab, to run it on yours.",
        ));
    }
    let way = fctl_domain::claude::moving(a.row.status()).map_err(conflict)?;
    let user = ctx.user()?.clone();
    let credential = default_credential(ctx, &user, a.workspace_id()).await?;
    // One that stopped on it already (a move whose restart failed, say)
    // just starts again.
    if a.row.credential_id.as_deref() == Some(credential.id.as_str())
        && way != fctl_domain::claude::Move::Start
    {
        return Err(conflict(
            "It runs on your Claude connection already. To move it to another of yours, choose that one for this workspace in Settings → Claude first.",
        ));
    }
    let limits = crate::schedules::usage_of(&ctx.db, &credential.id).await?;
    if let Some(limit) = fctl_domain::schedules::at_limit(&limits, ctx.now) {
        let why =
            fctl_domain::schedules::limit_reason(&user.name, limit, &fctl_domain::cron::Utc, true);
        return Err(conflict(&format!(
            "{why} Connect another subscription in Settings → Claude, or let it wait."
        )));
    }
    move_to(
        &ctx.env,
        &ctx.db,
        &a.row.session_id(),
        way,
        &credential,
        &user.to_ref(),
        true,
        ctx.now,
    )
    .await?;
    if ctx.limits().is_none()
        && let Err(e) = crate::notify::follow_own(&ctx.db, id, &user.id, ctx.now).await
    {
        worker::console_error!("following a session taken over failed: {}", e.0.message);
    }
    ctx.audit_in(
        Some(a.workspace_id()),
        "session.taken_over",
        Some(id),
        Some(serde_json::json!({ "from": a.row.claude_user_id })),
    );
    get(ctx, id).await
}

/// Moves session `id` to `credential`, `user`'s Claude connection, as
/// `way` says ([`fctl_domain::claude::moving`]): its runs from now on are
/// theirs. A run that waits stops, and the session starts again on it; a
/// stopped one starts again only with `start`, and otherwise when
/// something next resumes it. Should starting it again fail, it stays
/// stopped on the new connection.
#[allow(clippy::too_many_arguments)]
pub async fn move_to(
    env: &worker::Env,
    db: &worker::D1Database,
    id: &fctl_proto::SessionId,
    way: fctl_domain::claude::Move,
    credential: &CredentialRow,
    user: &UserRef,
    start: bool,
    now: i64,
) -> AppResult<()> {
    use fctl_domain::claude::Move;
    let again = match way {
        Move::Restart => true,
        Move::Start => start,
        Move::Queued => false,
    };
    let fleet = internal::fleet_stub(env)?;
    if way == Move::Restart {
        // Stopping first, so that messages wait for the run on the new
        // connection; that run starts once this one has stopped. Should
        // that fail, nothing has moved yet.
        let _: serde_json::Value = internal::post(
            &fleet,
            "/stop",
            &Stop {
                session_id: id.clone(),
                reason: StopReason::User,
                destroy: false,
            },
        )
        .await?;
    }
    // From here on a failure leaves it stopped, or stopping, on the new
    // connection: a message, a resume or taking it over again starts it
    // there.
    connect(db, id.as_str(), &credential.id).await?;
    let stub = internal::session_stub(env, id.as_str())?;
    if !again {
        let _: serde_json::Value = internal::post(
            &stub,
            "/control",
            &ControlState {
                claude_user: Some(user.clone()),
                keep_updated_at: true,
                ..Default::default()
            },
        )
        .await?;
        return Ok(());
    }
    q(
        db,
        "UPDATE sessions SET status = 'queued', status_reason = NULL, ended_at = NULL, updated_at = ? WHERE id = ?",
        &[n(now), s(id.as_str())],
    )?
    .run()
    .await?;
    let _: serde_json::Value = internal::post(
        &stub,
        "/control",
        &ControlState {
            status: Some(SessionStatus::Queued),
            reason: Some(format!("Continuing on {}'s Claude subscription", user.name)),
            clear_runner: true,
            claude_user: Some(user.clone()),
            ..Default::default()
        },
    )
    .await?;
    let _: serde_json::Value = internal::post(
        &fleet,
        "/schedule",
        &Schedule {
            session_id: id.clone(),
        },
    )
    .await?;
    Ok(())
}

/// Puts session `id`'s runs on Claude connection `credential_id` in D1
/// ([`move_to`]). When it last changed stays as it was: a session that
/// rests where it is, now on another subscription, did nothing new, and
/// its autopilot's wakes take its sessions that changed since it last
/// woke for news (`autopilots::News`). SessionDO keeps its summary's as
/// it was too (`ControlState::keep_updated_at`). One that starts again
/// changes as it does.
pub async fn connect(db: &worker::D1Database, id: &str, credential_id: &str) -> AppResult<()> {
    q(
        db,
        "UPDATE sessions SET credential_id = ? WHERE id = ?",
        &[s(credential_id), s(id)],
    )?
    .run()
    .await?;
    Ok(())
}

pub async fn events(ctx: &Ctx, req: &Request, id: &str) -> AppResult<Response> {
    access::session(ctx, id).await?;
    let mut path = String::from("/events?");
    for key in ["after", "before", "limit"] {
        if let Some(v) = http::query(req, key).filter(|v| v.bytes().all(|b| b.is_ascii_digit())) {
            path.push_str(&format!("{key}={v}&"));
        }
    }
    let stub = internal::session_stub(&ctx.env, id)?;
    let page: EventPage = internal::get(&stub, &path).await?;
    http::ok(&page)
}

/// `GET /api/v1/sessions/{id}/diff`: the diffs of the session's changes, as
/// its agent last read them, for anyone who can see the session: all of
/// them, or with `?path=` (and `?repo=owner/name` for another repository
/// than the primary one) that file's.
pub async fn diff(ctx: &Ctx, req: &Request, id: &str) -> AppResult<Response> {
    access::session(ctx, id).await?;
    let mut path = String::from("/diff?");
    for key in ["repo", "path"] {
        if let Some(v) = http::query(req, key) {
            let v: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
            path.push_str(&format!("{key}={v}&"));
        }
    }
    let stub = internal::session_stub(&ctx.env, id)?;
    // As SessionDO wrote it: a diff can be large, and needs no reading here.
    let diff: Box<serde_json::value::RawValue> = internal::get(&stub, &path).await?;
    http::ok(&diff)
}

/// Upgrades to the viewer WebSocket of a session.
pub async fn websocket(ctx: &Ctx, req: &Request, id: &str) -> AppResult<Response> {
    if !http::is_websocket_upgrade(req) {
        return Err(AppError(ApiError::bad_request(
            "Expected a WebSocket upgrade",
        )));
    }
    // Browsers: the socket must be opened by the app itself.
    if ctx.auth.as_ref().is_some_and(|a| a.via_cookie) {
        http::check_same_origin(req, ctx.cfg.origin(), ctx.cfg.dev)?;
    }
    let a = access::session(ctx, id).await?;
    let ident = ViewerIdentity {
        user: ctx.user()?.to_ref(),
        called: ctx.user()?.called(),
        role: a.role,
        token_id: ctx.auth.as_ref().map(|t| t.token_id.clone()),
    };
    let mut path = String::from("/viewer");
    if let Some(after) = http::query(req, "after").filter(|v| v.bytes().all(|b| b.is_ascii_digit()))
    {
        path.push_str(&format!("?after={after}"));
    }
    let stub = internal::session_stub(&ctx.env, id)?;
    let ident_json = serde_json::to_string(&ident)?;
    internal::upgrade(&stub, &path, &[(internal::HDR_VIEWER, &ident_json)]).await
}

/// `PUT /sessions/{id}/follow`: notifications about it for the caller.
pub async fn follow(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let a = access::session(ctx, id).await?;
    crate::notify::follow(&ctx.db, &a.row.id, &ctx.user()?.id, ctx.now).await?;
    get(ctx, id).await
}

/// `DELETE /sessions/{id}/follow`: no more notifications about it.
pub async fn unfollow(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let a = access::session(ctx, id).await?;
    crate::notify::unfollow(&ctx.db, &a.row.id, &ctx.user()?.id).await?;
    get(ctx, id).await
}

// ───────────────────────────── shares ─────────────────────────────

#[derive(serde::Deserialize)]
struct ShareRow {
    user_id: String,
    name: String,
    email: String,
    avatar_url: Option<String>,
    role: String,
    #[serde(deserialize_with = "crate::db::int")]
    created_at: i64,
}

pub async fn shares(ctx: &Ctx, id: &str) -> AppResult<Response> {
    access::session(ctx, id).await?;
    let rows: Vec<ShareRow> = q(
        &ctx.db,
        "SELECT sh.user_id, u.name, COALESCE(wm.email, u.email) AS email, u.avatar_url, sh.role, sh.created_at \
         FROM session_shares sh JOIN users u ON u.id = sh.user_id JOIN sessions x ON x.id = sh.session_id \
         JOIN projects p ON p.id = x.project_id \
         LEFT JOIN workspace_members wm ON wm.workspace_id = p.workspace_id AND wm.user_id = sh.user_id \
         WHERE sh.session_id = ? ORDER BY sh.created_at",
        &[s(id)],
    )?
    .all()
    .await?;
    http::ok(&ShareList {
        shares: rows
            .into_iter()
            .map(|r| SessionShare {
                user: UserRef {
                    id: UserId(r.user_id),
                    name: r.name,
                    avatar_url: r.avatar_url,
                },
                email: r.email,
                role: SessionRole::parse(&r.role).unwrap_or(SessionRole::Viewer),
                created_at: r.created_at,
            })
            .collect(),
    })
}

pub async fn add_share(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: CreateShareRequest = http::body(req).await?;
    let a = access::session(ctx, id).await?;
    a.require_owner()?;
    let workspace_admin = a
        .row
        .workspace
        .workspace_role
        .as_deref()
        .and_then(fctl_proto::session::WorkspaceRole::parse)
        .is_some_and(fctl_proto::session::WorkspaceRole::is_admin);
    if body.role == SessionRole::Owner && a.row.created_by != ctx.user()?.id && !workspace_admin {
        return Err(forbidden(
            "Only the person who started the session can share ownership",
        ));
    }
    let target = crate::api::auth::member_by_email(ctx, a.workspace_id(), &body.email)
        .await?
        .ok_or_else(|| {
            validation(
                "email",
                "No one in this workspace has this address. Sessions are shared with its people.",
            )
        })?;
    // A share of one's own would outlast the role that let them make it.
    if target.id == ctx.user()?.id {
        return Err(validation(
            "email",
            "That's you: sessions are shared with other people.",
        ));
    }
    q(
        &ctx.db,
        "INSERT INTO session_shares (session_id, user_id, role, created_by, created_at) VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT (session_id, user_id) DO UPDATE SET role = excluded.role",
        &[s(id), s(&target.id), s(body.role.as_str()), s(&ctx.user()?.id), n(ctx.now)],
    )?
    .run()
    .await?;
    ctx.audit_in(
        Some(a.workspace_id()),
        "session.shared",
        Some(id),
        Some(serde_json::json!({ "user": target.id, "role": body.role.as_str() })),
    );
    // Sharing it again as a viewer can take back what let them run it.
    crate::workspaces::changed(ctx, vec![target.id.clone()]);
    shares(ctx, id).await
}

pub async fn remove_share(ctx: &mut Ctx, id: &str, user_id: &str) -> AppResult<Response> {
    let a = access::session(ctx, id).await?;
    if ctx.user()?.id != user_id {
        a.require_owner()?;
    }
    let changed = q(
        &ctx.db,
        "DELETE FROM session_shares WHERE session_id = ? AND user_id = ?",
        &[s(id), s(user_id)],
    )?
    .run()
    .await?;
    if changed == 0 {
        return Err(not_found("Share"));
    }
    ctx.audit_in(
        Some(a.workspace_id()),
        "session.unshared",
        Some(id),
        Some(serde_json::json!({ "user": user_id })),
    );
    // A session they resumed through the share runs on their subscription
    // only while they may still run it (`spec::credential_serves`).
    crate::workspaces::changed(ctx, vec![user_id.to_owned()]);
    shares(ctx, id).await
}
