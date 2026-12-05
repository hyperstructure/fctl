//! `/api/v1/me/claude/*`: connecting Claude subscriptions.

use crate::auth;
use crate::ctx::Ctx;
use crate::db::{n, on, os, q, s};
use crate::error::{AppResult, not_found, unavailable, validation};
use crate::http;
use crate::internal::{self, LoginCode, LoginStart};
use crate::model::{CredentialRow, CredentialSecret, UserRow};
use fctl_domain::verify::Sensitive;
use fctl_proto::LoginJobId;
use fctl_proto::api::*;
use fctl_proto::runner::ClaudeCredentialKind;
use worker::{Request, Response};

pub async fn list(ctx: &Ctx) -> AppResult<Response> {
    let user = ctx.user()?;
    http::ok(&auth::me(ctx, user).await?.claude)
}

/// Stores a `claude setup-token` token.
pub async fn add_token(ctx: &mut Ctx, req: &mut Request) -> AppResult<Response> {
    let body: AddClaudeTokenRequest = http::body(req).await?;
    let user = ctx.user()?.clone();
    let token = body.token.trim().to_owned();
    if let Some(problem) = fctl_domain::claude::setup_token_problem(&token) {
        return Err(validation("token", problem));
    }
    let label = body
        .label
        .as_deref()
        .map(|l| fctl_domain::validate::name("label", l))
        .transpose()?;
    if let Some(problem) = body
        .made_at
        .and_then(|m| fctl_domain::claude_oversight::made_at_problem(m, ctx.now))
    {
        return Err(validation("made_at", &problem));
    }
    ctx.verified(Sensitive::ConnectClaude)?;
    let keys = ctx.keys()?;
    // The same token again: the connection that has it takes it back, as it
    // was, and runs out when it did, unless they give a day it could have
    // been made (not "just now" for one fctl got long ago). Its person says
    // it works: Claude's refusals of it count afresh.
    if let Some(same) = same_token(&ctx.db, &keys, &user.id, &token, false).await? {
        let had = (
            same.expires_at.unwrap_or_else(|| {
                fctl_domain::claude_oversight::runs_out(None, same.created_at).0
            }),
            same.made_at,
        );
        let (expires_at, made_at) =
            fctl_domain::claude_oversight::again(body.made_at, had, same.created_at);
        q(
            &ctx.db,
            "DELETE FROM claude_refusals WHERE credential_id = ?",
            &[s(&same.id)],
        )?
        .run()
        .await?;
        q(
            &ctx.db,
            "UPDATE claude_credentials SET label = COALESCE(?1, label), status = 'active', ended_at = NULL, \
             warned_at = CASE WHEN expires_at = ?2 THEN warned_at END, expires_at = ?2, made_at = ?3, updated_at = ?4 \
             WHERE id = ?5",
            &[
                os(label.as_deref()),
                n(expires_at),
                on(made_at),
                n(ctx.now),
                s(&same.id),
            ],
        )?
        .run()
        .await?;
        q(
            &ctx.db,
            "UPDATE users SET default_credential_id = ? WHERE id = ?",
            &[s(&same.id), s(&user.id)],
        )?
        .run()
        .await?;
        ctx.audit(
            "claude.token_added",
            Some(&same.id),
            Some(serde_json::json!({ "again": true })),
        );
        crate::autopilots::owner_moved(&ctx.env, &ctx.db, &user.id, ctx.now).await;
        let user = auth::user_by_id(ctx, &user.id)
            .await?
            .ok_or_else(|| not_found("User"))?;
        return http::ok(&auth::me(ctx, &user).await?);
    }
    let id = fctl_domain::ids::credential_id(ctx.now);
    let secret = CredentialSecret {
        access_token: token,
        refresh_token: None,
        expires_at: None,
    };
    let sealed = keys.seal_json(&CredentialRow::aad(id.as_str(), &user.id), &secret)?;
    let (expires_at, _) = fctl_domain::claude_oversight::runs_out(body.made_at, ctx.now);
    q(
        &ctx.db,
        "INSERT INTO claude_credentials (id, user_id, kind, label, secret_enc, scopes, status, expires_at, made_at, created_at, updated_at) \
         VALUES (?, ?, 'setup_token', ?, ?, 'user:inference', 'active', ?, ?, ?, ?)",
        &[
            s(id.as_str()),
            s(&user.id),
            os(label.as_deref()),
            s(&sealed),
            n(expires_at),
            on(body.made_at),
            n(ctx.now),
            n(ctx.now),
        ],
    )?
    .run()
    .await?;
    q(
        &ctx.db,
        "UPDATE users SET default_credential_id = ? WHERE id = ?",
        &[s(id.as_str()), s(&user.id)],
    )?
    .run()
    .await?;
    ctx.audit("claude.token_added", Some(id.as_str()), None);
    crate::autopilots::owner_moved(&ctx.env, &ctx.db, &user.id, ctx.now).await;
    // Best effort: the token is connected, whatever the email does.
    if ctx.cfg.email.is_some() {
        let instance = crate::instance::name(&ctx.db, &ctx.cfg)
            .await
            .unwrap_or_else(|_| ctx.cfg.instance_name.clone());
        let (subject, text) = connected_notice(&instance, &user.email, &ctx.cfg, Connected::Token);
        crate::email::notice(ctx, &user, &subject, text);
    }
    let user = auth::user_by_id(ctx, &user.id)
        .await?
        .ok_or_else(|| not_found("User"))?;
    http::created(&auth::me(ctx, &user).await?)
}

/// The connection of `user_id`'s that keeps `token`, a long-lived token
/// fctl keeps: among those an admin token set (`provisioned`), or among
/// their own.
pub async fn same_token(
    db: &worker::D1Database,
    keys: &crate::crypto::Keys,
    user_id: &str,
    token: &str,
    provisioned: bool,
) -> AppResult<Option<CredentialRow>> {
    let rows: Vec<CredentialRow> = q(
        db,
        "SELECT * FROM claude_credentials WHERE user_id = ? AND kind = 'setup_token' AND on_runners = 0 \
         AND provisioned = ? AND secret_enc != ''",
        &[s(user_id), n(i64::from(provisioned))],
    )?
    .all()
    .await?;
    Ok(rows.into_iter().find(|r| {
        keys.open_json::<CredentialSecret>(&CredentialRow::aad(&r.id, &r.user_id), &r.secret_enc)
            .is_ok_and(|secret| secret.access_token == token)
    }))
}

/// What a new Claude connection is, for the email about it.
#[derive(Clone, Copy)]
pub enum Connected {
    /// A long-lived token from `claude setup-token`.
    Token,
    /// A full Claude login, through a host, whose Claude account sees the
    /// sessions that run on it (Remote Control).
    Login,
    /// The token the person keeps on their runners.
    OnRunners,
}

/// The email that tells someone a Claude subscription was connected to
/// their account: the sessions they start run on it from now on, so one
/// they didn't connect is someone else's subscription running their
/// sessions, and for a full login, watching them.
pub fn connected_notice(
    instance: &str,
    email: &str,
    cfg: &crate::config::Config,
    kind: Connected,
) -> (String, String) {
    let what = match kind {
        Connected::Login => format!(
            "A Claude login now runs the sessions you start on {instance} ({email}), and its Claude account sees them in Claude's apps."
        ),
        Connected::Token => format!(
            "A Claude token now runs the sessions you start on {instance} ({email}), on its Claude subscription."
        ),
        Connected::OnRunners => format!(
            "The Claude token kept on your runners now runs the sessions you start on {instance} ({email})."
        ),
    };
    (
        "A Claude subscription was connected to your account".to_owned(),
        format!(
            "{what}\n\nIf you didn't connect it, remove it in Settings now, sign out your other devices there and change your password: {}",
            cfg.url("/settings?tab=claude")
        ),
    )
}

/// Connects the Claude token the caller keeps on their runners (`fctl
/// host claude set-token`), which they never give to fctl: a connection
/// without a secret whose sessions run only on those of their runners that
/// keep one (`spec::claude_credential`, FleetDO's scheduling). One per
/// person: connecting it again makes it their default again, and names it
/// anew with a label.
pub async fn add_on_runners(ctx: &mut Ctx, req: &mut Request) -> AppResult<Response> {
    let body: AddClaudeOnRunnersRequest = http::body(req).await?;
    let user = ctx.user()?.clone();
    let label = body
        .label
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| fctl_domain::validate::name("label", l))
        .transpose()?;
    // It becomes their default, as a token or a sign-in does.
    ctx.verified(Sensitive::ConnectClaude)?;
    #[derive(serde::Deserialize)]
    struct Existing {
        id: String,
    }
    let existing: Option<Existing> = q(
        &ctx.db,
        "SELECT id FROM claude_credentials WHERE user_id = ? AND on_runners = 1",
        &[s(&user.id)],
    )?
    .first()
    .await?;
    let (id, created) = match existing {
        Some(e) => {
            // Connected again, it works again: a token Claude refused is
            // replaced on the runners before, and its refusals count afresh.
            q(
                &ctx.db,
                "DELETE FROM claude_refusals WHERE credential_id = ?",
                &[s(&e.id)],
            )?
            .run()
            .await?;
            q(
                &ctx.db,
                "UPDATE claude_credentials SET label = COALESCE(?, label), status = 'active', ended_at = NULL, \
                 updated_at = ? WHERE id = ?",
                &[os(label.as_deref()), n(ctx.now), s(&e.id)],
            )?
            .run()
            .await?;
            (e.id, false)
        }
        None => {
            let id = fctl_domain::ids::credential_id(ctx.now).as_str().to_owned();
            // `INSERT OR IGNORE`: a request alongside this one may have
            // connected it first (the index allows one per person).
            q(
                &ctx.db,
                "INSERT OR IGNORE INTO claude_credentials (id, user_id, kind, label, secret_enc, scopes, status, on_runners, created_at, updated_at) \
                 VALUES (?, ?, 'setup_token', ?, '', 'user:inference', 'active', 1, ?, ?)",
                &[
                    s(&id),
                    s(&user.id),
                    os(label.as_deref()),
                    n(ctx.now),
                    n(ctx.now),
                ],
            )?
            .run()
            .await?;
            let stored: Option<Existing> = q(
                &ctx.db,
                "SELECT id FROM claude_credentials WHERE user_id = ? AND on_runners = 1",
                &[s(&user.id)],
            )?
            .first()
            .await?;
            let stored = stored.ok_or_else(|| not_found("Credential"))?.id;
            let created = stored == id;
            (stored, created)
        }
    };
    q(
        &ctx.db,
        "UPDATE users SET default_credential_id = ? WHERE id = ?",
        &[s(&id), s(&user.id)],
    )?
    .run()
    .await?;
    crate::autopilots::owner_moved(&ctx.env, &ctx.db, &user.id, ctx.now).await;
    if created {
        ctx.audit("claude.on_runners_added", Some(&id), None);
        // Best effort, as for a token.
        if ctx.cfg.email.is_some() {
            let instance = crate::instance::name(&ctx.db, &ctx.cfg)
                .await
                .unwrap_or_else(|_| ctx.cfg.instance_name.clone());
            let (subject, text) =
                connected_notice(&instance, &user.email, &ctx.cfg, Connected::OnRunners);
            crate::email::notice(ctx, &user, &subject, text);
        }
    }
    let user = auth::user_by_id(ctx, &user.id)
        .await?
        .ok_or_else(|| not_found("User"))?;
    let me = auth::me(ctx, &user).await?;
    if created {
        http::created(&me)
    } else {
        http::ok(&me)
    }
}

pub async fn remove(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let user = ctx.user()?.clone();
    remove_credential(ctx, &user.id, id).await?;
    ctx.audit("claude.removed", Some(id), None);
    let user = auth::user_by_id(ctx, &user.id)
        .await?
        .ok_or_else(|| not_found("User"))?;
    http::ok(&auth::me(ctx, &user).await?)
}

/// Removes `user_id`'s Claude connection `id`. The sessions that run on it
/// stop with it: nobody's subscription runs them from then on, so they get
/// no new tokens, and their runners act for them no more
/// (`spec::check_runs`).
pub async fn remove_credential(ctx: &Ctx, user_id: &str, id: &str) -> AppResult<()> {
    #[derive(serde::Deserialize)]
    struct Running {
        id: String,
        #[serde(default)]
        runner_id: Option<String>,
    }
    let running: Vec<Running> = q(
        &ctx.db,
        "SELECT s.id, s.runner_id FROM sessions s JOIN claude_credentials c ON c.id = s.credential_id \
         WHERE c.id = ? AND c.user_id = ? \
         AND s.status IN ('queued','provisioning','preparing','running','idle','paused')",
        &[s(id), s(user_id)],
    )?
    .all()
    .await?;
    let changed = q(
        &ctx.db,
        "DELETE FROM claude_credentials WHERE id = ? AND user_id = ?",
        &[s(id), s(user_id)],
    )?
    .run()
    .await?;
    if changed == 0 {
        return Err(not_found("Credential"));
    }
    stop_running(
        ctx,
        &running
            .iter()
            .map(|r| (r.id.as_str(), r.runner_id.as_deref()))
            .collect::<Vec<_>>(),
    )
    .await;
    q(
        &ctx.db,
        "UPDATE users SET default_credential_id = NULL WHERE id = ? AND default_credential_id = ?",
        &[s(user_id), s(id)],
    )?
    .run()
    .await?;
    Ok(())
}

/// Stops sessions (`id`, `runner_id`) whose Claude connection was removed,
/// and closes their runners' uplinks, as FleetDO does for those whose
/// person may no longer run them. A session that doesn't stop is left to
/// its runner, which gets nothing more for it.
async fn stop_running(ctx: &Ctx, running: &[(&str, Option<&str>)]) {
    let Ok(fleet) = internal::fleet_stub(&ctx.env) else {
        return;
    };
    for &(session_id, runner_id) in running {
        let stopped: AppResult<serde_json::Value> = internal::post(
            &fleet,
            "/stop",
            &internal::Stop {
                session_id: fctl_proto::SessionId(session_id.to_owned()),
                reason: fctl_proto::runner::StopReason::User,
                destroy: false,
            },
        )
        .await;
        if let Err(e) = stopped {
            worker::console_error!(
                "stopping {session_id}, whose Claude connection went: {}",
                e.0.message
            );
        }
        if let Some(runner_id) = runner_id {
            internal::close_uplink(&ctx.env, session_id, runner_id).await;
        }
    }
}

/// `PATCH /api/v1/me/claude/{id}`: names one of the caller's connections,
/// or takes its name away.
pub async fn update(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: UpdateClaudeCredentialRequest = http::body(req).await?;
    let user = ctx.user()?.clone();
    if let Some(label) = body.label {
        let label = label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| fctl_domain::validate::name("label", l))
            .transpose()?;
        #[derive(serde::Deserialize)]
        struct Owned {
            #[serde(deserialize_with = "crate::db::int_bool", default)]
            provisioned: bool,
        }
        let owned: Option<Owned> = q(
            &ctx.db,
            "SELECT provisioned FROM claude_credentials WHERE id = ? AND user_id = ?",
            &[s(id), s(&user.id)],
        )?
        .first()
        .await?;
        let Some(owned) = owned else {
            return Err(not_found("Credential"));
        };
        // Its admins named it, read its name (`api::provision::read`) and
        // name the next one: a name of the person's would reach them.
        if owned.provisioned {
            return Err(validation(
                "label",
                "Your admins set this token, and its name: they rename it",
            ));
        }
        q(
            &ctx.db,
            "UPDATE claude_credentials SET label = ?, updated_at = ? WHERE id = ? AND user_id = ?",
            &[os(label.as_deref()), n(ctx.now), s(id), s(&user.id)],
        )?
        .run()
        .await?;
        // Not the name: admins read the log, and never see it.
        ctx.audit("claude.renamed", Some(id), None);
    }
    let user = auth::user_by_id(ctx, &user.id)
        .await?
        .ok_or_else(|| not_found("User"))?;
    http::ok(&auth::me(ctx, &user).await?)
}

pub async fn set_default(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let user = ctx.user()?.clone();
    let owned: Option<crate::db::Count> = q(
        &ctx.db,
        "SELECT COUNT(*) AS n FROM claude_credentials WHERE id = ? AND user_id = ?",
        &[s(id), s(&user.id)],
    )?
    .first()
    .await?;
    if owned.map_or(0, |c| c.n) == 0 {
        return Err(not_found("Credential"));
    }
    q(
        &ctx.db,
        "UPDATE users SET default_credential_id = ? WHERE id = ?",
        &[s(id), s(&user.id)],
    )?
    .run()
    .await?;
    crate::autopilots::owner_moved(&ctx.env, &ctx.db, &user.id, ctx.now).await;
    let user = auth::user_by_id(ctx, &user.id)
        .await?
        .ok_or_else(|| not_found("User"))?;
    http::ok(&auth::me(ctx, &user).await?)
}

/// A Claude sign-in, with the runner it runs on and whose that is
/// ([`JobRow`]): `WHERE j.…` follows.
pub const JOB_SELECT: &str = "SELECT j.id, j.state, j.created_at, j.updated_at, j.user_id, j.runner_id, \
    r.name AS runner_name, r.created_by AS runner_owner, ou.name AS runner_owner_name, \
    w.name AS runner_workspace_name FROM claude_login_jobs j \
    LEFT JOIN runners r ON r.id = j.runner_id LEFT JOIN users ou ON ou.id = r.created_by \
    LEFT JOIN workspaces w ON w.id = r.workspace_id";

#[derive(serde::Deserialize)]
pub struct JobRow {
    pub id: String,
    pub state: String,
    #[serde(deserialize_with = "crate::db::int")]
    pub created_at: i64,
    #[serde(deserialize_with = "crate::db::int")]
    pub updated_at: i64,
    #[serde(default)]
    pub user_id: Option<String>,
    /// The runner it runs on, once one took it.
    #[serde(default)]
    pub runner_id: Option<String>,
    #[serde(default)]
    pub runner_name: Option<String>,
    /// Who registered that runner; none for one that enrolled in a
    /// workspace, which is the workspace's.
    #[serde(default)]
    pub runner_owner: Option<String>,
    #[serde(default)]
    pub runner_owner_name: Option<String>,
    #[serde(default)]
    pub runner_workspace_name: Option<String>,
}

impl JobRow {
    pub fn to_job(&self) -> ClaudeLoginJob {
        ClaudeLoginJob {
            id: LoginJobId(self.id.clone()),
            state: serde_json::from_str(&self.state).unwrap_or(ClaudeLoginState::Failed {
                error: "unreadable state".into(),
            }),
            created_at: self.created_at,
            updated_at: self.updated_at,
            runner: self.runner(),
        }
    }

    /// The runner it runs on, and whether it is its person's own: one of
    /// someone else's sees the login's tokens, which the app and the CLI
    /// say before the person approves the sign-in.
    fn runner(&self) -> Option<ClaudeLoginRunner> {
        let (id, name) = (self.runner_id.as_ref()?, self.runner_name.as_ref()?);
        let yours = self.runner_owner.is_some() && self.runner_owner == self.user_id;
        Some(ClaudeLoginRunner {
            id: fctl_proto::RunnerId(id.clone()),
            name: name.clone(),
            yours,
            owner: (!yours)
                .then(|| {
                    self.runner_owner_name
                        .clone()
                        .or_else(|| self.runner_workspace_name.clone())
                })
                .flatten(),
        })
    }
}

/// Starts `claude auth login` on a runner, for a full-scope login (Remote Control).
pub async fn start_login(ctx: &mut Ctx) -> AppResult<Response> {
    let user = ctx.user()?.clone();
    // Before the rate limit, so that asking to confirm costs no sign-in.
    ctx.verified(Sensitive::ConnectClaude)?;
    ctx.rate_limit(&format!("claude-login:{}", user.id)).await?;
    let id = fctl_domain::ids::login_job_id(ctx.now);
    let state = serde_json::to_string(&ClaudeLoginState::Pending)?;
    q(
        &ctx.db,
        "INSERT INTO claude_login_jobs (id, user_id, state, created_at, updated_at) VALUES (?, ?, ?, ?, ?)",
        &[s(id.as_str()), s(&user.id), s(&state), n(ctx.now), n(ctx.now)],
    )?
    .run()
    .await?;
    let stub = internal::fleet_stub(&ctx.env)?;
    let started: serde_json::Value = internal::post(
        &stub,
        "/login/start",
        &LoginStart {
            job_id: id.clone(),
            user: user.to_ref(),
            runners: Some(login_runners(ctx, &user).await?),
        },
    )
    .await?;
    if started.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err(unavailable(
            "None of the runners that may run your Claude sign-in is online: yours, and those that run your sessions in your workspaces. Start one, or connect a long-lived token instead.",
        ));
    }
    // Where it runs, from the start: the person sees whose runner it is
    // before they approve it.
    if let Some(runner) = started.get("runner_id").and_then(serde_json::Value::as_str) {
        q(
            &ctx.db,
            "UPDATE claude_login_jobs SET runner_id = ? WHERE id = ? AND runner_id IS NULL",
            &[s(runner), s(id.as_str())],
        )?
        .run()
        .await?;
    }
    job(ctx, id.as_str()).await
}

pub async fn job(ctx: &Ctx, id: &str) -> AppResult<Response> {
    let user = ctx.user()?;
    let row: Option<JobRow> = q(
        &ctx.db,
        &format!("{JOB_SELECT} WHERE j.id = ? AND j.user_id = ?"),
        &[s(id), s(&user.id)],
    )?
    .first()
    .await?;
    http::ok(&row.ok_or_else(|| not_found("Sign-in"))?.to_job())
}

pub async fn submit_code(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: ClaudeLoginCodeRequest = http::body(req).await?;
    let user = ctx.user()?.clone();
    let code = body.code.trim().to_owned();
    if code.is_empty() || code.len() > 2000 || !code.contains('#') {
        return Err(validation(
            "code",
            "Paste the whole code claude.ai showed (it contains a #)",
        ));
    }
    let row: Option<JobRow> = q(
        &ctx.db,
        "SELECT * FROM claude_login_jobs WHERE id = ? AND user_id = ?",
        &[s(id), s(&user.id)],
    )?
    .first()
    .await?;
    row.ok_or_else(|| not_found("Sign-in"))?;
    let stub = internal::fleet_stub(&ctx.env)?;
    let _: serde_json::Value = internal::post(
        &stub,
        "/login/code",
        &LoginCode {
            job_id: LoginJobId(id.to_owned()),
            code,
        },
    )
    .await?;
    job(ctx, id).await
}

pub fn _kind_name(k: ClaudeCredentialKind) -> &'static str {
    k.as_str()
}

/// The runners that may run someone's Claude sign-in, which passes their
/// tokens through the host, in the order to try them: the ones they
/// registered or enrolled (once approved: a token for their own sessions
/// may have leaked), then those that run their sessions in the workspaces open to
/// them (not ones whose two-factor requirement shuts them out). A runner of
/// someone else's runs them only where it runs everyone's sessions and
/// they don't keep theirs on their own runners
/// (`fctl_domain::schedule::runs_for`).
async fn login_runners(ctx: &Ctx, user: &UserRow) -> AppResult<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct R {
        id: String,
        owner: Option<String>,
        workspace_id: Option<String>,
        #[serde(deserialize_with = "crate::db::int_bool", default)]
        personal: bool,
        #[serde(deserialize_with = "crate::db::int_bool", default)]
        own_runners: bool,
    }
    let rows: Vec<R> = q(
        &ctx.db,
        concat!(
            "SELECT r.id, r.created_by AS owner, rw.workspace_id, rw.personal, m.own_runners FROM runners r \
             LEFT JOIN runner_workspaces rw ON rw.runner_id = r.id \
             LEFT JOIN workspace_members m ON m.workspace_id = rw.workspace_id AND m.user_id = ?1 \
             WHERE r.enabled = 1 AND ((m.user_id IS NOT NULL AND ",
            crate::serves!(),
            ") OR (r.created_by = ?1 AND r.pending_until IS NULL))"
        ),
        &[s(&user.id)],
    )?
    .all()
    .await?;
    let open: Vec<String> = crate::workspaces::mine(&ctx.db, &user.id)
        .await?
        .into_iter()
        .filter(|w| !w.closed_to(user, &ctx.settings()))
        .map(|w| w.id)
        .collect();
    let mine = |r: &R| r.owner.as_deref() == Some(user.id.as_str());
    let mut ids: Vec<String> = rows
        .iter()
        .filter(|r| mine(r))
        .map(|r| r.id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    let mut others: Vec<String> = rows
        .iter()
        .filter(|r| {
            !mine(r)
                && r.workspace_id.as_ref().is_some_and(|w| open.contains(w))
                && fctl_domain::schedule::runs_for(
                    r.owner.as_deref(),
                    r.personal,
                    Some(&user.id),
                    r.own_runners,
                )
        })
        .map(|r| r.id.clone())
        .collect();
    others.sort();
    others.dedup();
    ids.extend(others);
    Ok(ids)
}
