//! `/api/v1/runners/*` (people) and `/api/v1/runner/*` (hosts, with their
//! runner token).

use crate::api::workspaces::Viewer;
use crate::ctx::Ctx;
use crate::db::{n, q, s};
use crate::error::{AppError, AppResult, conflict, forbidden, not_found};
use crate::http;
use crate::internal::{self, FeedIdentity, LiveRunners};
use crate::model::{RUNNER_SELECT, RunnerRow, RunnerView};
use crate::workspaces as ws;
use fctl_domain::tokens::{SecretKind, hash_secret, new_secret};
use fctl_domain::validate;
use fctl_domain::verify::Sensitive;
use fctl_domain::workspace::RunnerOwner;
use fctl_proto::ApiError;
use fctl_proto::api::*;
use worker::{Request, Response};

async fn live(ctx: &Ctx) -> LiveRunners {
    match internal::fleet_stub(&ctx.env) {
        Ok(stub) => internal::get(&stub, "/runners").await.unwrap_or_default(),
        Err(_) => LiveRunners::default(),
    }
}

/// `GET /api/v1/runners`: the runners the caller sees: instance admins all
/// of them; others those of their workspaces, and their own.
pub async fn list(ctx: &Ctx) -> AppResult<Response> {
    let viewer = Viewer::instance(ctx).await?;
    let view = viewer.view();
    let rows: Vec<RunnerRow> = q(
        &ctx.db,
        &format!("{RUNNER_SELECT} ORDER BY r.created_at"),
        &[],
    )?
    .all()
    .await?;
    let live = live(ctx).await;
    http::ok(&RunnerList {
        runners: rows
            .iter()
            .filter(|r| r.visible_to(&view))
            .map(|r| r.to_runner(&live, &view))
            .collect(),
    })
}

/// `POST /api/v1/runners`: registers a runner for a workspace the caller
/// is in: for everyone's sessions there (its admins), or for the caller's
/// own (`api::workspaces::runs_whose`). Without `workspace`, the one they
/// are an admin of, else the one they are a member of. Instance admins may
/// register one for no workspace yet.
pub async fn create(ctx: &mut Ctx, req: &mut Request) -> AppResult<Response> {
    let body: CreateRunnerRequest = http::body(req).await?;
    let user = ctx.user()?.clone();
    let workspace = match body.workspace.as_deref().filter(|w| !w.trim().is_empty()) {
        Some(w) => Some(w.trim().to_owned()),
        None => {
            let mine = crate::workspaces::mine(&ctx.db, &user.id).await?;
            let admin_of: Vec<&str> = mine
                .iter()
                .filter(|w| {
                    w.role()
                        .is_some_and(fctl_proto::session::WorkspaceRole::is_admin)
                })
                .map(|w| w.id.as_str())
                .collect();
            match (admin_of.as_slice(), mine.as_slice()) {
                ([only], _) => Some((*only).to_owned()),
                ([], [only]) => Some(only.id.clone()),
                ([], []) if user.is_admin() => None,
                ([], []) => {
                    return Err(forbidden(
                        "A runner runs the sessions of a workspace you are in, and you are in none yet",
                    ));
                }
                _ => {
                    return Err(crate::error::validation(
                        "workspace",
                        "Choose the workspace whose sessions it runs (--workspace)",
                    ));
                }
            }
        }
    };
    // The same checks whether it is named or not: open to them (its
    // two-factor requirement), and whose sessions they may have it run.
    let (workspace, personal) = match workspace {
        Some(w) => {
            let a = crate::workspaces::load(ctx, &w).await?;
            let personal = crate::api::workspaces::runs_whose(&a, body.personal)?;
            (Some(a.row.id), personal)
        }
        None => (None, false),
    };
    let reg =
        crate::api::workspaces::register_runner(ctx, &body.name, workspace.as_deref(), personal)
            .await?;
    http::created(&reg)
}

/// A runner, as the checks of who may manage it need it.
#[derive(serde::Deserialize)]
pub(crate) struct Managed {
    pub name: String,
    created_by: Option<String>,
    /// The workspace it enrolled in: it belongs to it, unless it has an
    /// owner (`created_by`), who made the token for their own sessions.
    pub workspace_id: Option<String>,
    #[serde(deserialize_with = "crate::db::opt_int", default)]
    pub pending_until: Option<i64>,
}

impl Managed {
    /// Whom it belongs to, as the caller sees it: for a workspace's runner,
    /// whether they are an admin there, and it is open to them.
    async fn owner(&self, ctx: &Ctx) -> AppResult<RunnerOwner> {
        let user = ctx.user()?;
        Ok(match (&self.workspace_id, &self.created_by) {
            (Some(w), None) => RunnerOwner::Workspace {
                admin: match ws::load(ctx, w).await {
                    Ok(a) => a.require_admin().is_ok(),
                    Err(_) => false,
                },
            },
            (_, owner) => RunnerOwner::Person {
                mine: owner.as_deref() == Some(user.id.as_str()),
            },
        })
    }
}

async fn managed(ctx: &Ctx, id: &str) -> AppResult<Managed> {
    q(
        &ctx.db,
        "SELECT name, created_by, workspace_id, pending_until FROM runners WHERE id = ?",
        &[s(id)],
    )?
    .first()
    .await?
    .ok_or_else(|| not_found("Runner"))
}

/// The caller may manage a runner as a machine (rename, disable, drain,
/// remove): who registered it, the admins of the workspace it belongs to,
/// or an instance admin (`fctl_domain::workspace::can_manage_runner`). A
/// new token is for its owners alone ([`rotate_token`]).
pub(crate) async fn require_manager(ctx: &Ctx, id: &str) -> AppResult<Managed> {
    let runner = managed(ctx, id).await?;
    let owner = runner.owner(ctx).await?;
    if fctl_domain::workspace::can_manage_runner(owner, ctx.user()?.is_admin()) {
        return Ok(runner);
    }
    Err(forbidden(match owner {
        RunnerOwner::Workspace { .. } => {
            "Only the admins of the workspace this runner belongs to, and instance admins, can do this"
        }
        RunnerOwner::Person { .. } => "Only the runner's owner and instance admins can do this",
    }))
}

/// A runner the caller sees, as they see it; not found otherwise.
pub(crate) async fn visible_runner(ctx: &Ctx, id: &str) -> AppResult<Runner> {
    let viewer = Viewer::instance(ctx).await?;
    let view = viewer.view();
    let rows: Vec<RunnerRow> = q(
        &ctx.db,
        &format!("{RUNNER_SELECT} WHERE r.id = ?"),
        &[s(id)],
    )?
    .all()
    .await?;
    let row = rows
        .first()
        .filter(|r| r.visible_to(&view))
        .ok_or_else(|| not_found("Runner"))?;
    Ok(row.to_runner(&live(ctx).await, &view))
}

/// One runner as the caller sees it.
async fn one(ctx: &Ctx, id: &str, live: &LiveRunners) -> AppResult<Runner> {
    let viewer = Viewer::instance(ctx).await?;
    let view = viewer.view();
    let rows: Vec<RunnerRow> = q(
        &ctx.db,
        &format!("{RUNNER_SELECT} WHERE r.id = ?"),
        &[s(id)],
    )?
    .all()
    .await?;
    Ok(rows
        .first()
        .ok_or_else(|| not_found("Runner"))?
        .to_runner(live, &view))
}

/// Tells FleetObject that a runner's workspaces changed (after the
/// response): feeds update, queued sessions may start on it, and the
/// sessions it runs where it no longer serves stop. `approved`: an admin
/// of its workspace approved it, which its host hears.
pub(crate) fn changed(ctx: &Ctx, runner_id: &str, approved: bool) {
    let env = ctx.env.clone();
    let runner_id = runner_id.to_owned();
    ctx.defer(async move {
        let stub = internal::fleet_stub(&env)?;
        let _: serde_json::Value = internal::post(
            &stub,
            "/runner-changed",
            &internal::RunnerChanged {
                runner_id,
                approved,
            },
        )
        .await?;
        Ok(())
    });
}

/// Tells FleetObject that a pool (enrollment token `token_id`) changed its
/// labels, placement or name: its runners carry them at once, feeds show
/// them, and sessions that wait for its labels may start.
pub(crate) fn pool_changed(ctx: &Ctx, token_id: &str) {
    let env = ctx.env.clone();
    let token_id = token_id.to_owned();
    ctx.defer(async move {
        let stub = internal::fleet_stub(&env)?;
        let _: serde_json::Value =
            internal::post(&stub, "/pool-changed", &internal::PoolChanged { token_id }).await?;
        Ok(())
    });
}

/// Tells FleetObject that a runner is gone: its control connection and
/// uplinks close, the sessions it ran stop, saying `reason`, and lists
/// drop it. Call it once its row is deleted, which is what decides: a host
/// that connects as it goes, or a connected runner FleetObject wasn't told
/// of, finds the row gone at the connection's next hello or heartbeat, and
/// FleetObject lets the runner go then (`FleetObject::in_d1`); an offline
/// one goes at the hourly sweep, or once its sessions stop waiting for it.
pub(crate) async fn removed(env: &worker::Env, runner_id: &str, reason: &str) -> AppResult<()> {
    let stub = internal::fleet_stub(env)?;
    let _: serde_json::Value = internal::post(
        &stub,
        "/runner-removed",
        &internal::RunnerRemoved {
            runner_id: runner_id.to_owned(),
            reason: reason.to_owned(),
        },
    )
    .await?;
    Ok(())
}

pub async fn update(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: UpdateRunnerRequest = http::body(req).await?;
    let runner = require_manager(ctx, id).await?;
    let name = body
        .name
        .as_deref()
        .map(|v| validate::name("name", v))
        .transpose()?;
    let updated = q(
        &ctx.db,
        "UPDATE runners SET name = COALESCE(?, name), enabled = COALESCE(?, enabled) WHERE id = ?",
        &[
            crate::db::os(name.as_deref()),
            body.enabled.map_or(crate::db::null(), crate::db::b),
            s(id),
        ],
    )?
    .run()
    .await?;
    if updated == 0 {
        return Err(not_found("Runner"));
    }
    if body.enabled == Some(false) {
        disconnect(ctx, id).await?;
    }
    if let Some(draining) = body.draining {
        let name: Option<NameRow> = q(&ctx.db, "SELECT name FROM runners WHERE id = ?", &[s(id)])?
            .first()
            .await?;
        let by = ctx.user()?.to_ref();
        drain(
            ctx,
            id,
            &name.map(|n| n.name).unwrap_or_default(),
            draining,
            false,
            Some(by),
        )
        .await?;
    }
    ctx.audit("runner.updated", Some(id), None);
    if let Some(w) = &runner.workspace_id {
        ctx.audit_in(
            Some(w),
            "workspace.runner_updated",
            Some(id),
            Some(serde_json::json!({
                "name": name.as_deref().unwrap_or(&runner.name),
                "enabled": body.enabled,
                "draining": body.draining,
            })),
        );
    }
    // Feeds show its new name.
    if name.is_some() {
        changed(ctx, id, false);
    }
    let live = live(ctx).await;
    http::ok(&one(ctx, id, &live).await?)
}

/// `DELETE /api/v1/runners/{id}`: removes a runner: its token stops
/// working, and the sessions it ran stop and resume elsewhere.
pub async fn delete(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let runner = require_manager(ctx, id).await?;
    let changed = q(&ctx.db, "DELETE FROM runners WHERE id = ?", &[s(id)])?
        .run()
        .await?;
    if changed == 0 {
        return Err(not_found("Runner"));
    }
    ctx.audit("runner.deleted", Some(id), None);
    if let Some(w) = &runner.workspace_id {
        ctx.audit_in(
            Some(w),
            "workspace.runner_removed",
            Some(id),
            Some(serde_json::json!({ "name": runner.name })),
        );
    }
    let_go(ctx, id, &format!("Its runner {} was removed.", runner.name)).await;
    http::ok(&Ok { ok: true })
}

/// Tells FleetObject that a runner whose row is deleted is gone. Should it
/// not answer, FleetObject lets the runner go at its connection's next
/// heartbeat, which finds the row gone, or, while it is offline, at the
/// hourly job's sweep, or once its sessions stop waiting for it (ten
/// minutes), whichever comes first.
pub(crate) async fn let_go(ctx: &Ctx, id: &str, reason: &str) {
    if let Err(e) = removed(&ctx.env, id, reason).await {
        worker::console_error!(
            "telling FleetObject runner {id} was removed (it lets it go at its next heartbeat, or its sweep): {}",
            e.0.message
        );
    }
}

/// A runner that enrolled and may wait for approval, for those who
/// approve or reject it: the admins of the workspace it belongs to, or,
/// for one that enrolled with a token a member made for their own
/// sessions, that member, while the workspace is open to them.
async fn waiting_for_caller(ctx: &Ctx, id: &str) -> AppResult<(Managed, String)> {
    let runner = managed(ctx, id).await?;
    let Some(w) = runner.workspace_id.clone() else {
        return Err(conflict(
            "Only runners that enrolled with an enrollment token wait for approval",
        ));
    };
    // People outside the workspace are told it doesn't exist.
    let a = ws::load(ctx, &w).await.map_err(|_| not_found("Runner"))?;
    match runner.created_by.as_deref() {
        Some(owner) => {
            let mine = owner == ctx.user()?.id.as_str();
            if !mine {
                return Err(forbidden(
                    "Only the person whose runner this is approves or rejects it: it enrolled with a token they made for their own sessions",
                ));
            }
            a.require_open().map_err(|_| not_found("Runner"))?;
        }
        None => {
            a.require_admin().map_err(|_| {
                forbidden(
                    "Only the admins of the workspace this runner enrolled in approve or reject it",
                )
            })?;
        }
    }
    Ok((runner, w))
}

/// `POST /api/v1/runners/{id}/approve`: an admin of the workspace a runner
/// enrolled in lets it run everyone's sessions there, or its owner lets it
/// run theirs. Its host takes sessions at once, without a restart.
/// Approving one that is approved already changes nothing.
pub async fn approve(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let (runner, workspace_id) = waiting_for_caller(ctx, id).await?;
    if runner.pending_until.is_some() {
        // It gets the workspace's sessions, or its owner's, with their
        // code, secrets and tokens, as a runner added for them does.
        ctx.verified(Sensitive::ApproveRunner)?;
        let me = ctx.user()?.id.clone();
        let changes = crate::db::batch_changes(
            &ctx.db,
            vec![
                q(
                    &ctx.db,
                    "UPDATE runners SET pending_until = NULL WHERE id = ? AND pending_until IS NOT NULL",
                    &[s(id)],
                )?,
                q(
                    &ctx.db,
                    "INSERT OR IGNORE INTO runner_workspaces (runner_id, workspace_id, added_by, created_at, personal) \
                     SELECT r.id, r.workspace_id, ?3, ?4, r.created_by IS NOT NULL FROM runners r \
                     WHERE r.id = ?1 AND r.workspace_id = ?2 AND r.pending_until IS NULL",
                    &[s(id), s(&workspace_id), s(&me), n(ctx.now)],
                )?,
            ],
        )
        .await?;
        if changes.first().copied().unwrap_or(0) > 0 {
            ctx.audit_in(
                Some(&workspace_id),
                "workspace.runner_approved",
                Some(id),
                Some(serde_json::json!({ "name": runner.name })),
            );
            changed(ctx, id, true);
        }
    }
    let live = live(ctx).await;
    http::ok(&one(ctx, id, &live).await?)
}

/// `POST /api/v1/runners/{id}/reject`: an admin of the workspace a runner
/// enrolled in, or its owner, turns it away: it is removed, and its token
/// stops working. It no longer counts against its enrollment token's limit.
pub async fn reject(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let (runner, workspace_id) = waiting_for_caller(ctx, id).await?;
    if runner.pending_until.is_none() {
        return Err(conflict(&format!(
            "{} was approved already: remove it instead, from the Runners tab or with `fctl runners remove {id}`.",
            runner.name
        )));
    }
    let changed = q(
        &ctx.db,
        "DELETE FROM runners WHERE id = ? AND pending_until IS NOT NULL",
        &[s(id)],
    )?
    .run()
    .await?;
    if changed == 0 {
        return Err(conflict(&format!(
            "{} was approved or removed meanwhile",
            runner.name
        )));
    }
    ctx.audit_in(
        Some(&workspace_id),
        "workspace.runner_rejected",
        Some(id),
        Some(serde_json::json!({ "name": runner.name })),
    );
    let_go(ctx, id, "Its runner was rejected.").await;
    http::ok(&Ok { ok: true })
}

/// `POST /api/v1/runners/{id}/token`: a new token for a runner, for the
/// person it belongs to (who registered it, or enrolled it with a token for
/// their own sessions), or the admins of the workspace it belongs to
/// (`fctl_domain::workspace::check_replace_runner_token`).
pub async fn rotate_token(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let user_id = ctx.user()?.id.clone();
    let runner = managed(ctx, id).await?;
    fctl_domain::workspace::check_replace_runner_token(runner.owner(ctx).await?)?;
    if runner.pending_until.is_some() {
        return Err(conflict(&format!(
            "{} waits for approval: approve or reject it first",
            runner.name
        )));
    }
    if let (Some(w), None) = (runner.workspace_id.clone(), &runner.created_by) {
        // Its workspace is open to them as its admin, as `owner` checked:
        // the new token runs its sessions, as approving it does.
        ctx.verified(Sensitive::AddRunner)?;
        let token = new_secret(SecretKind::Runner);
        let changed = q(
            &ctx.db,
            "UPDATE runners SET token_hash = ? WHERE id = ? AND workspace_id = ?",
            &[s(&hash_secret(&token)), s(id), s(&w)],
        )?
        .run()
        .await?;
        if changed == 0 {
            return Err(not_found("Runner"));
        }
        disconnect(ctx, id).await?;
        ctx.audit("runner.token_rotated", Some(id), None);
        ctx.audit_in(
            Some(&w),
            "workspace.runner_token_rotated",
            Some(id),
            Some(serde_json::json!({ "name": runner.name })),
        );
        let runner = one(ctx, id, &LiveRunners::default()).await?;
        return http::ok(&RunnerRegistration { runner, token });
    }
    // The new token gets the sessions of the workspaces the runner serves,
    // as adding it to them would: not while one of them is closed to its
    // owner by its two-factor requirement, which a password alone would
    // otherwise get round, and confirming it's them where the instance
    // asks for that.
    #[derive(serde::Deserialize)]
    struct Served {
        name: String,
        #[serde(deserialize_with = "crate::db::int_bool")]
        require_two_factor: bool,
        #[serde(default)]
        sign_in: Option<String>,
    }
    let served: Vec<Served> = q(
        &ctx.db,
        concat!(
            "SELECT w.name AS name, w.require_two_factor AS require_two_factor, ",
            crate::workspace_sign_in!("w", "m.email"),
            " AS sign_in FROM runner_workspaces rw \
         JOIN workspaces w ON w.id = rw.workspace_id \
         JOIN workspace_members m ON m.workspace_id = rw.workspace_id AND m.user_id = ? \
         WHERE rw.runner_id = ?"
        ),
        &[s(&user_id), s(id)],
    )?
    .all()
    .await?;
    let user = ctx.user()?;
    if let Some(closed) = served.iter().find(|w| {
        crate::workspaces::blocked_for(ctx, user, w.require_two_factor, w.sign_in.as_deref())
    }) {
        if user.sign_in_blocked(closed.sign_in.as_deref()) {
            return Err(forbidden(&crate::workspaces::sign_in_refusal(
                &closed.name,
                closed.sign_in.as_deref(),
                "replace the runner's token, as it runs its sessions",
            )));
        }
        return Err(forbidden(&format!(
            "This runner runs the sessions of {}, which requires two-factor sign-in: set it up in Settings before you replace the runner's token.",
            closed.name
        )));
    }
    // Also for one that serves no workspace: their runners run their Claude
    // sign-ins first, which pass a full login's long-lived tokens through
    // the host (`api::claude::login_runners`).
    ctx.verified(Sensitive::AddRunner)?;
    let token = new_secret(SecretKind::Runner);
    // Only while it is still theirs.
    let changed = q(
        &ctx.db,
        "UPDATE runners SET token_hash = ? WHERE id = ? AND created_by = ?",
        &[s(&hash_secret(&token)), s(id), s(&user_id)],
    )?
    .run()
    .await?;
    if changed == 0 {
        return Err(not_found("Runner"));
    }
    disconnect(ctx, id).await?;
    ctx.audit("runner.token_rotated", Some(id), None);
    let runner = one(ctx, id, &LiveRunners::default()).await?;
    http::ok(&RunnerRegistration { runner, token })
}

/// Closes a runner's control connection and its sessions' uplinks: it was
/// disabled, or its token replaced.
async fn disconnect(ctx: &Ctx, id: &str) -> AppResult<()> {
    let stub = internal::fleet_stub(&ctx.env)?;
    let _: serde_json::Value = internal::post(
        &stub,
        "/runner-disabled",
        &serde_json::json!({ "runner_id": id }),
    )
    .await?;
    Ok(())
}

#[derive(serde::Deserialize)]
struct NameRow {
    name: String,
}

/// Drains a runner or stops draining it (`by`: the admin, or `None` for its
/// host), and records who did. With `stop_sessions` it also stops the
/// sessions the runner runs, which then resume elsewhere.
async fn drain(
    ctx: &Ctx,
    id: &str,
    name: &str,
    draining: bool,
    stop_sessions: bool,
    by: Option<fctl_proto::session::UserRef>,
) -> AppResult<()> {
    let stub = internal::fleet_stub(&ctx.env)?;
    let _: serde_json::Value = internal::post(
        &stub,
        "/drain",
        &internal::Drain {
            runner_id: id.to_owned(),
            runner_name: name.to_owned(),
            draining,
            by: by.clone(),
            stop_sessions: draining && stop_sessions,
        },
    )
    .await?;
    ctx.audit(
        if draining {
            "runner.drained"
        } else {
            "runner.undrained"
        },
        Some(id),
        Some(serde_json::json!({
            "by": if by.is_some() { "admin" } else { "host" },
            "stop_sessions": draining && stop_sessions,
        })),
    );
    Ok(())
}

/// The runner and the sessions it runs, as its host asks for them.
async fn detail(ctx: &Ctx, id: &str) -> AppResult<RunnerDetail> {
    #[derive(serde::Deserialize)]
    struct Row {
        id: String,
        project_slug: String,
        #[serde(deserialize_with = "crate::db::int")]
        number: i64,
        title: String,
        status: String,
        #[serde(deserialize_with = "crate::db::opt_int", default)]
        resume_at: Option<i64>,
    }
    let rows: Vec<RunnerRow> = q(
        &ctx.db,
        &format!("{RUNNER_SELECT} WHERE r.id = ?"),
        &[s(id)],
    )?
    .all()
    .await?;
    let live = live(ctx).await;
    // Its host sees every workspace it serves, and what fctl knows of the
    // Claude token it keeps.
    let row = rows.first().ok_or_else(|| not_found("Runner"))?;
    let mut runner = row.to_runner(&live, &RunnerView::default());
    runner.claude_token = row.hello().and_then(|h| h.claude_token);
    let sessions: Vec<Row> = q(
        &ctx.db,
        "SELECT s.id, p.slug AS project_slug, s.number, s.title, s.status, s.resume_at FROM sessions s \
         JOIN projects p ON p.id = s.project_id WHERE s.runner_id = ? \
         AND s.status IN ('provisioning','preparing','running','idle','paused','stopping') ORDER BY s.created_at",
        &[s(id)],
    )?
    .all()
    .await?;
    // The autopilots that wake here: best effort, as the rest of the
    // runner's detail matters more, but logged, since an empty list tells
    // its host that none would.
    let homes: AppResult<internal::HomeSessions> = match internal::fleet_stub(&ctx.env) {
        Ok(stub) => {
            internal::post(
                &stub,
                "/homes",
                &internal::Homes {
                    runner_id: id.to_owned(),
                },
            )
            .await
        }
        Err(e) => Err(e),
    };
    let draining = runner.drain.is_some();
    let autopilots = match homes {
        Ok(homes) => autopilots_here(&ctx.db, &homes.sessions, draining, ctx.now).await,
        Err(e) => Err(e),
    }
    .unwrap_or_else(|e| {
        worker::console_error!("the autopilots that wake on runner {id}: {}", e.0.message);
        Vec::new()
    });
    Ok(RunnerDetail {
        runner,
        autopilots,
        sessions: sessions
            .into_iter()
            .filter_map(|r| {
                Some(RunnerSession {
                    id: fctl_proto::SessionId(r.id),
                    project_slug: r.project_slug,
                    number: r.number.max(0) as u32,
                    title: r.title,
                    status: fctl_proto::session::SessionStatus::parse(&r.status)?,
                    resume_at: r.resume_at,
                })
            })
            .collect(),
    })
}

/// The autopilots that are on whose own session is among `homes`, the
/// sessions whose sandboxes a runner keeps, and whose next wake resumes it
/// there rather than start a fresh session anywhere: those a runner that
/// shuts down would cut off. While the runner drains (`draining`), only
/// one paused there mid-turn: the others' next wake, once their turn has
/// ended, starts a fresh session elsewhere. Soonest to wake first.
async fn autopilots_here(
    db: &worker::D1Database,
    homes: &[String],
    draining: bool,
    now: i64,
) -> AppResult<Vec<RunnerAutopilot>> {
    use fctl_domain::autopilot as ap;
    use fctl_proto::autopilot::{AutopilotScope, AutopilotWakeReason};
    use fctl_proto::session::SessionStatus;
    #[derive(serde::Deserialize)]
    struct Row {
        id: String,
        project_slug: String,
        #[serde(deserialize_with = "crate::db::int")]
        number: i64,
        title: String,
        status: String,
        #[serde(deserialize_with = "crate::db::opt_int", default)]
        resume_at: Option<i64>,
        #[serde(deserialize_with = "crate::db::int")]
        created_at: i64,
        #[serde(deserialize_with = "crate::db::opt_int", default)]
        context: Option<i64>,
        #[serde(deserialize_with = "crate::db::opt_int", default)]
        handoff_at: Option<i64>,
        #[serde(deserialize_with = "crate::db::opt_int", default)]
        wake_at: Option<i64>,
        #[serde(default)]
        wake_reasons: String,
        scope: String,
    }
    if homes.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<Row> = q(
        db,
        "SELECT s.id, p.slug AS project_slug, s.number, s.title, s.status, s.resume_at, s.created_at, \
         json_extract(s.stats, '$.context_tokens') AS context, a.handoff_at, a.wake_at, a.wake_reasons, a.scope \
         FROM autopilots a JOIN sessions s ON s.id = a.session_id JOIN projects p ON p.id = s.project_id \
         WHERE a.state = 'on' AND a.session_id IN (SELECT value FROM json_each(?)) \
         ORDER BY a.wake_at IS NULL, a.wake_at",
        &[s(&serde_json::to_string(homes)?)],
    )?
    .all()
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let status = SessionStatus::parse(&r.status)?;
            let own = ap::OwnSession {
                status,
                started_at: r.created_at,
                context_tokens: r.context.and_then(|t| u64::try_from(t).ok()),
            };
            let handoff_at = r.handoff_at.and_then(|t| u32::try_from(t).ok());
            let asked = r
                .wake_reasons
                .split(',')
                .any(|w| AutopilotWakeReason::parse(w.trim()) == Some(AutopilotWakeReason::Fresh));
            let wake = r.wake_at.unwrap_or(now).max(now);
            ap::wakes_in_own(own, handoff_at, asked, wake, draining).then(|| RunnerAutopilot {
                session: RunnerSession {
                    id: fctl_proto::SessionId(r.id),
                    project_slug: r.project_slug,
                    number: r.number.max(0) as u32,
                    title: r.title,
                    status,
                    resume_at: r.resume_at,
                },
                scope: AutopilotScope::parse(&r.scope).unwrap_or_default(),
                wake_at: r.wake_at,
            })
        })
        .collect())
}

/// `GET /api/v1/runner`: the runner whose token this is, and its sessions.
pub async fn this_runner(ctx: &Ctx, req: &Request) -> AppResult<Response> {
    let r = runner_auth(ctx, req).await?;
    http::ok(&detail(ctx, &r.id).await?)
}

/// `DELETE /api/v1/runner`: a runner that enrolled in a workspace removes
/// itself, as its host uninstalls (`fctl host uninstall`), so that machines
/// autoscaling destroys don't pile up. A person's runner is theirs to
/// remove.
pub async fn remove_this_runner(ctx: &mut Ctx, req: &Request) -> AppResult<Response> {
    let r = runner_auth(ctx, req).await?;
    let Some(w) = r.workspace_id.clone() else {
        return Err(forbidden(
            "Only runners that enrolled with an enrollment token remove themselves. Its owner removes this one, in the app or with `fctl runners remove`.",
        ));
    };
    q(&ctx.db, "DELETE FROM runners WHERE id = ?", &[s(&r.id)])?
        .run()
        .await?;
    ctx.audit_in(
        Some(&w),
        "workspace.runner_removed",
        Some(&r.id),
        Some(serde_json::json!({ "name": r.name, "by": "host" })),
    );
    let_go(
        ctx,
        &r.id,
        &format!("Its runner {} was uninstalled.", r.name),
    )
    .await;
    http::ok(&Ok { ok: true })
}

/// `POST /api/v1/runner/drain`: the host drains its runner (`fctl host
/// drain`), or stops draining it.
pub async fn drain_this_runner(ctx: &mut Ctx, req: &mut Request) -> AppResult<Response> {
    let r = runner_auth(ctx, req).await?;
    let body: DrainRequest = http::body(req).await?;
    let stop = body.stop_sessions.unwrap_or(false);
    drain(ctx, &r.id, &r.name, body.draining, stop, None).await?;
    http::ok(&detail(ctx, &r.id).await?)
}

#[derive(serde::Deserialize)]
pub(crate) struct RunnerAuth {
    pub id: String,
    pub name: String,
    /// The workspace it enrolled in, if it did.
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub workspace_name: Option<String>,
    /// The name of the person it belongs to, when it enrolled with a token
    /// they made for their own sessions: they approve it.
    #[serde(default)]
    pub owner_name: Option<String>,
    /// While it waits for approval there: until when.
    #[serde(deserialize_with = "crate::db::opt_int", default)]
    pub pending_until: Option<i64>,
    /// Its enrollment token removes it once offline this long.
    #[serde(deserialize_with = "crate::db::opt_int", default)]
    pub remove_offline_after_minutes: Option<i64>,
    /// The SHA-256 of the token it presented, which the sockets it opens
    /// check again while they stay open: once the runner is disabled or
    /// its token replaced, they close.
    #[serde(skip)]
    pub token_hash: String,
}

/// Authenticates a host by its runner token.
pub(crate) async fn runner_auth(ctx: &Ctx, req: &Request) -> AppResult<RunnerAuth> {
    let token = http::header(req, "Authorization")
        .and_then(|h| h.strip_prefix("Bearer ").map(str::to_owned))
        .filter(|t| t.starts_with(SecretKind::Runner.prefix()))
        .ok_or_else(|| AppError(ApiError::unauthorized()))?;
    let token_hash = hash_secret(&token);
    let row: Option<RunnerAuth> = q(
        &ctx.db,
        "SELECT r.id, r.name, r.workspace_id, w.name AS workspace_name, \
         CASE WHEN r.workspace_id IS NOT NULL THEN u.name END AS owner_name, r.pending_until, \
         r.remove_offline_after_minutes FROM runners r LEFT JOIN workspaces w ON w.id = r.workspace_id \
         LEFT JOIN users u ON u.id = r.created_by \
         WHERE r.token_hash = ? AND r.enabled = 1",
        &[s(&token_hash)],
    )?
    .first()
    .await?;
    let mut row = row.ok_or_else(|| {
        AppError(ApiError::new(
            fctl_proto::ErrorCode::Unauthorized,
            "Unknown or disabled runner token: the runner was removed, rejected or disabled, or its token replaced",
        ))
    })?;
    row.token_hash = token_hash;
    Ok(row)
}

/// `GET /api/v1/runner/connect`: the host's control connection. A runner
/// that waits for approval connects as any other, and gets no sessions
/// until it is approved.
pub async fn connect(ctx: &Ctx, req: &Request) -> AppResult<Response> {
    if !http::is_websocket_upgrade(req) {
        return Err(AppError(ApiError::bad_request(
            "Expected a WebSocket upgrade",
        )));
    }
    let r = runner_auth(ctx, req).await?;
    let stub = internal::fleet_stub(&ctx.env)?;
    let ident = serde_json::to_string(&internal::RunnerIdent {
        id: r.id.clone(),
        name: r.name.clone(),
        pending: r
            .pending_until
            .map(|until| fctl_proto::runner::PendingApproval {
                workspace: r.workspace_name.clone().unwrap_or_default(),
                until,
                owner: r.owner_name.clone(),
            }),
        remove_after_ms: r
            .remove_offline_after_minutes
            .map(|m| m.saturating_mul(fctl_domain::enrollment::MINUTE_MS)),
        token_hash: Some(r.token_hash.clone()),
    })?;
    internal::upgrade(&stub, "/runner", &[(internal::HDR_RUNNER, &ident)]).await
}

/// `GET /api/v1/runner/sessions/{id}/uplink`: a session's event stream.
pub async fn uplink(ctx: &Ctx, req: &Request, session_id: &str) -> AppResult<Response> {
    if !http::is_websocket_upgrade(req) {
        return Err(AppError(ApiError::bad_request(
            "Expected a WebSocket upgrade",
        )));
    }
    let r = runner_auth(ctx, req).await?;
    crate::spec::check_runs(&ctx.db, &r.id, session_id).await?;
    let stub = internal::session_stub(&ctx.env, session_id)?;
    // SessionDO checks both again while the uplink stays open
    // (`SessionObject::recheck_uplink`).
    internal::upgrade(
        &stub,
        "/uplink",
        &[
            (internal::HDR_RUNNER, &r.id),
            (internal::HDR_RUNNER_TOKEN, &r.token_hash),
        ],
    )
    .await
}

/// `GET /api/v1/feed/ws`: live updates for dashboards.
pub async fn feed(ctx: &Ctx, req: &Request) -> AppResult<Response> {
    if !http::is_websocket_upgrade(req) {
        return Err(AppError(ApiError::bad_request(
            "Expected a WebSocket upgrade",
        )));
    }
    if ctx.auth.as_ref().is_some_and(|a| a.via_cookie) {
        http::check_same_origin(req, ctx.cfg.origin(), ctx.cfg.dev)?;
    }
    let user = ctx.user()?;
    let mut ident: FeedIdentity =
        crate::workspaces::feed_identity(&ctx.db, user, &ctx.settings()).await?;
    ident.token_id = ctx.auth.as_ref().map(|a| a.token_id.clone());
    ident.checked_at = Some(ctx.now);
    let stub = internal::fleet_stub(&ctx.env)?;
    let json = serde_json::to_string(&ident)?;
    internal::upgrade(&stub, "/feed", &[(internal::HDR_VIEWER, &json)]).await
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::testing;
    use fctl_proto::session::SessionStatus;
    use wasm_bindgen_test::wasm_bindgen_test;
    use worker::D1Database;

    const NOW: i64 = 1_790_000_000_000;
    const HOUR: i64 = 3_600_000;

    /// Project `slug`'s autopilot, `state`, waking at `wake_at`, and its own
    /// session `ses_<slug>`, `status`, which started `ago` before now.
    async fn autopilot(
        db: &D1Database,
        slug: &str,
        state: &str,
        status: &str,
        ago: i64,
        wake_at: i64,
    ) -> AppResult<()> {
        q(
            db,
            "INSERT INTO projects (id, slug, name, created_by, created_at, updated_at, workspace_id) \
             VALUES ('prj_' || ?1, ?1, ?1, 'usr_ada', 0, 0, 'wsp_acme')",
            &[s(slug)],
        )?
        .run()
        .await?;
        q(
            db,
            "INSERT INTO sessions (id, project_id, number, title, prompt, status, created_by, claude_session_id, created_at, updated_at, \
             autopilot_id, autopilot_role) \
             VALUES ('ses_' || ?1, 'prj_' || ?1, 7, 'Autopilot', 'Run it', ?2, 'usr_ada', 'ses_' || ?1, ?3, ?3, 'prj_' || ?1, 'pilot')",
            &[s(slug), s(status), n(NOW - ago)],
        )?
        .run()
        .await?;
        q(
            db,
            "INSERT INTO autopilots (project_id, workspace_id, state, owner_id, direction, direction_at, session_id, \
             wake_at, created_at, updated_at) \
             VALUES ('prj_' || ?1, 'wsp_acme', ?2, 'usr_ada', 'Run it.', 0, 'ses_' || ?1, ?3, 0, 0)",
            &[s(slug), s(state), n(wake_at)],
        )?
        .run()
        .await?;
        Ok(())
    }

    /// Only the autopilots that are on, whose own session's sandbox is
    /// here, and whose next wake resumes that session rather than start a
    /// fresh one, soonest first: while the runner drains, only one paused
    /// there mid-turn.
    #[wasm_bindgen_test]
    async fn lists_the_autopilots_whose_next_wake_resumes_here() -> AppResult<()> {
        let db = testing::database();
        for sql in [
            "INSERT INTO users (id, email, name, created_at, updated_at) VALUES ('usr_ada', 'ada@example.com', 'Ada', 0, 0)",
            "INSERT INTO workspaces (id, slug, name, created_at, updated_at, autopilots) VALUES ('wsp_acme', 'acme', 'Acme', 0, 0, 1)",
        ] {
            q(&db, sql, &[])?.run().await?;
        }
        autopilot(&db, "shop", "on", "stopped", HOUR, NOW + HOUR).await?;
        autopilot(&db, "blog", "on", "idle", HOUR, NOW + 30 * 60_000).await?;
        autopilot(&db, "paused", "paused", "stopped", HOUR, NOW + HOUR).await?;
        // Its shift ends before it wakes: a fresh session starts anywhere.
        autopilot(&db, "old", "on", "stopped", 11 * HOUR, NOW + 2 * HOUR).await?;
        autopilot(&db, "failed", "on", "failed", HOUR, NOW + HOUR).await?;
        autopilot(&db, "away", "on", "stopped", HOUR, NOW + HOUR).await?;
        let homes: Vec<String> = ["shop", "blog", "paused", "old", "failed"]
            .iter()
            .map(|p| format!("ses_{p}"))
            .collect();
        let here = autopilots_here(&db, &homes, false, NOW).await?;
        let listed: Vec<(&str, Option<i64>)> = here
            .iter()
            .map(|a| (a.session.project_slug.as_str(), a.wake_at))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("blog", Some(NOW + 30 * 60_000)),
                ("shop", Some(NOW + HOUR))
            ]
        );
        let shop = here.last().map(|a| (a.session.number, a.session.status));
        assert_eq!(shop, Some((7, SessionStatus::Stopped)));
        assert!(autopilots_here(&db, &[], false, NOW).await?.is_empty());
        // While the runner drains, only one paused there mid-turn comes
        // back to it: the others' next wake, once their turn has ended,
        // starts a fresh session on another runner.
        autopilot(&db, "limit", "on", "paused", HOUR, NOW + HOUR).await?;
        autopilot(&db, "busy", "on", "running", HOUR, NOW + 45 * 60_000).await?;
        let mut all = homes.clone();
        all.extend(["ses_limit".to_owned(), "ses_busy".to_owned()]);
        let draining: Vec<String> = autopilots_here(&db, &all, true, NOW)
            .await?
            .into_iter()
            .map(|a| a.session.project_slug)
            .collect();
        assert_eq!(draining, vec!["limit".to_owned()]);
        Ok(())
    }
}
