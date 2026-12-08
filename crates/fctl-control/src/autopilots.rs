//! Autopilots (experimental; docs/architecture.md#autopilots): an agent
//! that runs a project, or its whole workspace, on its own.
//!
//! D1 keeps each autopilot (`autopilots`, one per project, its home), the
//! notes people steer it with, what it asks them and its log. It works in
//! sessions of its own in its home project (`sessions.autopilot_role =
//! 'pilot'`), and through sessions it starts (`'crew'`), all on its owner's
//! Claude subscription. ScheduleObject's alarm wakes it ([`run_due`]): at
//! its check-in, at the time it asked for, and soon after something needs
//! it ([`nudge`]): people steered or answered it, one of its sessions ended
//! a turn, asks something or failed ([`session_moved`]); not one that ended
//! its turn only to wait for its background work, whose wake comes with its
//! next turn's end, or as it stops (`fctl_domain::autopilot::crew_wakes`).
//! A wake is a
//! message from fctl to its session ([`take_up`]), which a session that
//! started less than [`fctl_domain::autopilot::SHIFT_MS`] ago takes as it
//! is; otherwise fctl starts it a fresh one, briefed.
//!
//! Its sandbox's `fctl` reaches the API through fctl-agent and its host
//! ([`relay`]): the control plane answers each request as the autopilot's
//! owner, held to its places and a maintainer's role (`Limits`), and to
//! what `fctl_domain::autopilot::allows` lets an autopilot do ([`gate`]).

use crate::access;
use crate::ctx::{Authed, AutopilotCaller, Ctx};
use crate::db::{Query, int, int_bool, n, opt_int, os, q, s};
use crate::error::{AppError, AppResult, forbidden, not_found};
use crate::model::{CredentialRow, PROJECT_SELECT, ProjectRow, UserRow, user_columns};
use fctl_domain::autopilot::{self as ap, Gate};
use fctl_domain::limits::{Limits, Places};
use fctl_proto::api::{
    AgentAnswer, RELAYED_STATUS_HEADER, SendMessageResponse, TokenAccess, TokenKind,
};
use fctl_proto::autopilot::{
    AutopilotEntryKind, AutopilotFile, AutopilotPower, AutopilotRole, AutopilotScope,
    AutopilotSpec, AutopilotState, AutopilotWake, AutopilotWakeReason, HeldMessage, Pauser,
};
use fctl_proto::event::{Attachment, EventBody, MessageSource, UserMessage};
use fctl_proto::session::{SessionRef, SessionSchedule, SessionStatus, WorkspaceRole};
use fctl_proto::uplink::{Delivery, DeliveryKind};
use fctl_proto::{ApiError, DeliveryId, ProjectId, ScheduleId, SessionId};
use serde::Deserialize;
use serde_json::{Value, json};
use worker::{D1Database, Env};

/// Autopilots one alarm takes up at most; it rings again at once for more.
const DUE_PER_ALARM: i64 = 20;

/// The statuses of a session at work, as `fctl_domain::autopilot::at_work`
/// has them, for SQL.
const AT_WORK: &str = "'queued','provisioning','preparing','running','stopping'";

// ───────────────────────────── rows ─────────────────────────────

/// An autopilot as D1 keeps it, with its people's names and its own
/// session.
#[derive(Clone, Debug, Deserialize)]
pub struct AutopilotRow {
    pub project_id: String,
    pub workspace_id: String,
    pub scope: String,
    pub state: String,
    pub paused_reason: Option<String>,
    pub paused_by: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub paused_at: Option<i64>,
    /// Who paused it: `itself`, `fctl` or `person` ([`Pauser`]), and none
    /// for pauses whose log didn't say.
    pub pauser: Option<String>,
    pub owner_id: Option<String>,
    #[serde(deserialize_with = "int_bool", default)]
    pub keep_owner: bool,
    pub direction: String,
    pub direction_by: Option<String>,
    #[serde(deserialize_with = "int")]
    pub direction_at: i64,
    #[serde(deserialize_with = "int_bool", default)]
    pub direction_new: bool,
    pub plan: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub plan_at: Option<i64>,
    pub powers: String,
    #[serde(deserialize_with = "int")]
    pub check_in_minutes: i64,
    #[serde(deserialize_with = "int")]
    pub crew_max: i64,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Where a fresh session takes over from its own, in tokens of context.
    #[serde(deserialize_with = "opt_int", default)]
    pub handoff_at: Option<i64>,
    pub session_id: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub wake_at: Option<i64>,
    #[serde(default)]
    pub wake_reasons: String,
    #[serde(deserialize_with = "opt_int", default)]
    pub asked_wake_at: Option<i64>,
    #[serde(deserialize_with = "opt_int", default)]
    pub woken_at: Option<i64>,
    #[serde(deserialize_with = "int")]
    pub check_ins: i64,
    #[serde(deserialize_with = "int")]
    pub failures: i64,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    #[serde(deserialize_with = "int")]
    pub updated_at: i64,
    // Joined.
    pub owner_name: Option<String>,
    pub owner_avatar: Option<String>,
    pub paused_by_name: Option<String>,
    pub paused_by_avatar: Option<String>,
    pub direction_by_name: Option<String>,
    pub direction_by_avatar: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub session_number: Option<i64>,
    pub session_status: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub session_created_at: Option<i64>,
    /// The Claude connection its own session runs on.
    #[serde(default)]
    pub session_credential_id: Option<String>,
    /// The tokens in its own session's context, as it last said.
    #[serde(deserialize_with = "opt_int", default)]
    pub session_context: Option<i64>,
    /// When a person last messaged its own session, and when that session
    /// last changed: a message since says it is about to work.
    #[serde(deserialize_with = "opt_int", default)]
    pub session_messaged_at: Option<i64>,
    #[serde(deserialize_with = "opt_int", default)]
    pub session_updated_at: Option<i64>,
    /// The runner its own session runs on, and when D1 last heard from it
    /// (each of its heartbeats, while it is enabled).
    #[serde(default)]
    pub session_runner_id: Option<String>,
    #[serde(default)]
    pub session_runner_name: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub session_runner_seen_at: Option<i64>,
}

pub const AUTOPILOT_SELECT: &str = "SELECT a.project_id, a.workspace_id, a.scope, a.state, a.paused_reason, \
    a.paused_by, a.paused_at, a.pauser, a.owner_id, a.keep_owner, a.direction, a.direction_by, a.direction_at, a.direction_new, a.plan, \
    a.plan_at, a.powers, a.check_in_minutes, a.crew_max, a.model, a.effort, a.handoff_at, a.session_id, a.wake_at, a.wake_reasons, \
    a.asked_wake_at, a.woken_at, a.check_ins, a.failures, a.created_at, a.updated_at, \
    ou.name AS owner_name, ou.avatar_url AS owner_avatar, pu.name AS paused_by_name, pu.avatar_url AS paused_by_avatar, \
    du.name AS direction_by_name, du.avatar_url AS direction_by_avatar, \
    ps.number AS session_number, ps.status AS session_status, ps.created_at AS session_created_at, \
    ps.credential_id AS session_credential_id, json_extract(ps.stats, '$.context_tokens') AS session_context, \
    ps.messaged_at AS session_messaged_at, ps.updated_at AS session_updated_at, \
    ps.runner_id AS session_runner_id, psr.name AS session_runner_name, \
    CASE WHEN psr.enabled = 1 THEN psr.last_seen_at END AS session_runner_seen_at \
    FROM autopilots a \
    LEFT JOIN users ou ON ou.id = a.owner_id \
    LEFT JOIN users pu ON pu.id = a.paused_by \
    LEFT JOIN users du ON du.id = a.direction_by \
    LEFT JOIN sessions ps ON ps.id = a.session_id \
    LEFT JOIN runners psr ON psr.id = ps.runner_id";

impl AutopilotRow {
    pub fn scope(&self) -> AutopilotScope {
        AutopilotScope::parse(&self.scope).unwrap_or_default()
    }

    pub fn state(&self) -> AutopilotState {
        AutopilotState::parse(&self.state).unwrap_or(AutopilotState::Paused)
    }

    pub fn powers(&self) -> Vec<AutopilotPower> {
        ap::parse_powers(&self.powers)
    }

    pub fn check_in(&self) -> u32 {
        u32::try_from(self.check_in_minutes).unwrap_or(ap::DEFAULT_CHECK_IN)
    }

    pub fn crew_max(&self) -> u32 {
        u32::try_from(self.crew_max).unwrap_or(ap::DEFAULT_CREW)
    }

    /// Where a fresh session takes over from its own: `None`, only after
    /// [`ap::SHIFT_MS`].
    pub fn handoff_at(&self) -> Option<u32> {
        self.handoff_at
            .and_then(|t| u32::try_from(t).ok())
            .filter(|&t| t > 0)
    }

    /// The tokens in its own session's context, as it last said.
    pub fn session_context(&self) -> Option<u64> {
        self.session_context.and_then(|t| u64::try_from(t).ok())
    }

    /// Its own session as people and the API see it, as of `now`.
    pub fn session(&self, now: i64) -> Option<fctl_proto::autopilot::AutopilotSession> {
        match (
            &self.session_id,
            self.session_number,
            self.session_status(),
            self.session_created_at,
        ) {
            (Some(id), Some(number), Some(status), Some(started_at)) => {
                Some(fctl_proto::autopilot::AutopilotSession {
                    id: SessionId(id.clone()),
                    number: u32::try_from(number).unwrap_or(0),
                    status,
                    started_at,
                    context_tokens: self.session_context(),
                    runner: match (&self.session_runner_id, &self.session_runner_name) {
                        (Some(id), Some(name)) => Some(fctl_proto::session::RunnerRef {
                            id: fctl_proto::ids::RunnerId(id.clone()),
                            name: name.clone(),
                        }),
                        _ => None,
                    },
                    // Only while it runs there: a stopped session's runner
                    // keeps its sandbox, but holds up nothing.
                    runner_away_since: ap::away_since(self.session_runner_seen_at, now)
                        .filter(|_| ap::on_runner(status)),
                })
            }
            _ => None,
        }
    }

    /// Why it wakes next, gathered since it last woke.
    pub fn reasons(&self) -> Vec<AutopilotWakeReason> {
        let mut out: Vec<AutopilotWakeReason> = self
            .wake_reasons
            .split(',')
            .filter_map(|r| AutopilotWakeReason::parse(r.trim()))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Why it wakes at `wake_at`: what gathered, else the time it asked
    /// for, else its check-in.
    pub fn wake_reason(&self) -> Option<AutopilotWakeReason> {
        self.wake_at?;
        Some(match self.reasons().first() {
            Some(r) => *r,
            None if self.asked_wake_at.is_some() && self.asked_wake_at == self.wake_at => {
                AutopilotWakeReason::Asked
            }
            None => AutopilotWakeReason::CheckIn,
        })
    }

    pub fn pauser(&self) -> Option<Pauser> {
        self.pauser.as_deref().and_then(Pauser::parse)
    }

    pub fn session_status(&self) -> Option<SessionStatus> {
        self.session_status
            .as_deref()
            .and_then(SessionStatus::parse)
    }

    /// Its own session's status as a wake weighs it: at work once a
    /// person's message is on its way to it ([`ap::own_status`]).
    pub fn session_status_now(&self, now: i64) -> Option<SessionStatus> {
        self.session_status()
            .map(|st| ap::own_status(st, self.session_messaged_at, self.session_updated_at, now))
    }

    /// Until when a person's message on its way keeps its own session at
    /// work for a wake, as its status doesn't ([`ap::message_on_its_way`]).
    pub fn message_on_its_way(&self, now: i64) -> Option<i64> {
        self.session_status().and_then(|st| {
            ap::message_on_its_way(st, self.session_messaged_at, self.session_updated_at, now)
        })
    }

    pub fn owner_ref(&self) -> Option<fctl_proto::session::UserRef> {
        user_ref(
            self.owner_id.as_deref(),
            self.owner_name.as_deref(),
            &self.owner_avatar,
        )
    }

    pub fn paused_by_ref(&self) -> Option<fctl_proto::session::UserRef> {
        user_ref(
            self.paused_by.as_deref(),
            self.paused_by_name.as_deref(),
            &self.paused_by_avatar,
        )
    }

    pub fn direction_by_ref(&self) -> Option<fctl_proto::session::UserRef> {
        user_ref(
            self.direction_by.as_deref(),
            self.direction_by_name.as_deref(),
            &self.direction_by_avatar,
        )
    }
}

pub fn user_ref(
    id: Option<&str>,
    name: Option<&str>,
    avatar: &Option<String>,
) -> Option<fctl_proto::session::UserRef> {
    Some(fctl_proto::session::UserRef {
        id: fctl_proto::UserId(id?.to_owned()),
        name: name?.to_owned(),
        avatar_url: avatar.clone(),
    })
}

/// The autopilot of project `project_id`, if it has one.
pub async fn row(db: &D1Database, project_id: &str) -> AppResult<Option<AutopilotRow>> {
    q(
        db,
        &format!("{AUTOPILOT_SELECT} WHERE a.project_id = ?"),
        &[s(project_id)],
    )?
    .first()
    .await
}

/// The workspace's own autopilot, if it has one.
pub async fn of_workspace(db: &D1Database, workspace_id: &str) -> AppResult<Option<AutopilotRow>> {
    q(
        db,
        &format!(
            "{AUTOPILOT_SELECT} WHERE a.workspace_id = ? AND a.scope = 'workspace' AND a.state != 'off'"
        ),
        &[s(workspace_id)],
    )?
    .first()
    .await
}

// ───────────────────────────── its log ─────────────────────────────

/// An entry for an autopilot's log.
pub struct Entry<'a> {
    pub kind: AutopilotEntryKind,
    pub text: String,
    /// The person who did it.
    pub user: Option<&'a str>,
    /// The session it concerns.
    pub session: Option<&'a str>,
    /// The project it concerns, when another than its home.
    pub other_project: Option<&'a str>,
    /// Its own session that did it.
    pub from: Option<&'a str>,
}

impl<'a> Entry<'a> {
    pub fn new(kind: AutopilotEntryKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            user: None,
            session: None,
            other_project: None,
            from: None,
        }
    }

    pub fn by(mut self, user: &'a str) -> Self {
        self.user = Some(user);
        self
    }

    pub fn about(mut self, session: Option<&'a str>) -> Self {
        self.session = session;
        self
    }
}

/// Adds `entry` to the log of the autopilot of `project_id`, keeping its
/// newest [`ap::LOG_KEPT`]. A failure is logged: nothing hangs on it.
pub async fn log(db: &D1Database, project_id: &str, entry: Entry<'_>, now: i64) {
    let id = fctl_domain::ids::new_id("apl", now);
    let written: AppResult<()> = async {
        q(
            db,
            "INSERT INTO autopilot_log (id, project_id, at, kind, text, user_id, session_id, other_project_id, from_session_id) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                s(&id),
                s(project_id),
                n(now),
                s(entry.kind.as_str()),
                s(&entry.text),
                os(entry.user),
                os(entry.session),
                os(entry.other_project.filter(|p| *p != project_id)),
                os(entry.from),
            ],
        )?
        .run()
        .await?;
        // Now and then, rather than at every entry.
        if id.ends_with('0') {
            q(
                db,
                "DELETE FROM autopilot_log WHERE project_id = ?1 AND id NOT IN \
                 (SELECT id FROM autopilot_log WHERE project_id = ?1 ORDER BY at DESC, id DESC LIMIT ?2)",
                &[s(project_id), n(ap::LOG_KEPT)],
            )?
            .run()
            .await?;
        }
        Ok(())
    }
    .await;
    if let Err(e) = written {
        worker::console_error!("autopilot log: {}", e.0.message);
    }
}

// ───────────────────────────── its files ─────────────────────────────

/// One of the files it keeps across its sessions (`autopilot_files`), with
/// what it holds when read alone.
#[derive(Deserialize)]
pub struct FileRow {
    pub name: String,
    #[serde(deserialize_with = "int")]
    pub size: i64,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    #[serde(deserialize_with = "int")]
    pub updated_at: i64,
    #[serde(default)]
    pub content: Option<String>,
}

impl FileRow {
    pub fn file(self) -> AutopilotFile {
        AutopilotFile {
            name: self.name,
            size: u64::try_from(self.size).unwrap_or(0),
            created_at: self.created_at,
            updated_at: self.updated_at,
            content: self.content,
            in_plan: None,
        }
    }
}

/// The files of the autopilot of `project_id`, by name, without what they
/// hold.
pub async fn files(db: &D1Database, project_id: &str) -> AppResult<Vec<FileRow>> {
    q(
        db,
        "SELECT name, size, created_at, updated_at FROM autopilot_files WHERE project_id = ? ORDER BY name",
        &[s(project_id)],
    )?
    .all()
    .await
}

/// Its file `name`, with what it holds.
pub async fn file(db: &D1Database, project_id: &str, name: &str) -> AppResult<Option<FileRow>> {
    q(
        db,
        "SELECT name, size, created_at, updated_at, content FROM autopilot_files WHERE project_id = ? AND name = ?",
        &[s(project_id), s(name)],
    )?
    .first()
    .await
}

/// What a write of a file did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Put {
    /// It added a file.
    New,
    /// It replaced the one of that name.
    Replaced,
}

/// Writes its file `name` whole (a name and content checked already), from
/// its own session `from`, where it fits beside its other files
/// (`fctl_domain::autopilot::file_room`). The write checks the room
/// itself, in one statement, so that two at once can't both take the last
/// of it.
pub async fn put_file(
    db: &D1Database,
    project_id: &str,
    name: &str,
    content: &str,
    from: Option<&str>,
    now: i64,
) -> AppResult<Put> {
    #[derive(Deserialize)]
    struct Room {
        #[serde(deserialize_with = "int", default)]
        others: i64,
        #[serde(deserialize_with = "int", default)]
        bytes: i64,
        #[serde(deserialize_with = "int_bool", default)]
        had: bool,
    }
    let room = || async {
        let r: Option<Room> = q(
            db,
            "SELECT COALESCE(SUM(name != ?2), 0) AS others, \
             COALESCE(SUM(CASE WHEN name != ?2 THEN size ELSE 0 END), 0) AS bytes, \
             COALESCE(MAX(name = ?2), 0) AS had FROM autopilot_files WHERE project_id = ?1",
            &[s(project_id), s(name)],
        )?
        .first()
        .await?;
        let r = r.unwrap_or(Room {
            others: 0,
            bytes: 0,
            had: false,
        });
        AppResult::Ok(r)
    };
    let size = content.len() as u64;
    let fits = |r: &Room| {
        ap::file_room(
            u32::try_from(r.others).unwrap_or(u32::MAX),
            u64::try_from(r.bytes).unwrap_or(u64::MAX),
            size,
        )
        .map_err(AppError)
    };
    let before = room().await?;
    fits(&before)?;
    let written = q(
        db,
        "INSERT INTO autopilot_files (project_id, name, content, size, created_at, updated_at, session_id) \
         SELECT ?1, ?2, ?3, ?4, ?5, ?5, ?6 \
         WHERE (SELECT COUNT(*) FROM autopilot_files WHERE project_id = ?1 AND name != ?2) < ?7 \
         AND (SELECT COALESCE(SUM(size), 0) FROM autopilot_files WHERE project_id = ?1 AND name != ?2) + ?4 <= ?8 \
         ON CONFLICT (project_id, name) DO UPDATE SET content = excluded.content, size = excluded.size, \
         updated_at = excluded.updated_at, session_id = excluded.session_id",
        &[
            s(project_id),
            s(name),
            s(content),
            n(i64::try_from(size).unwrap_or(i64::MAX)),
            n(now),
            os(from),
            n(i64::from(ap::MAX_FILES)),
            n(i64::try_from(ap::MAX_FILES_BYTES).unwrap_or(i64::MAX)),
        ],
    )?
    .run()
    .await?;
    if written == 0 {
        // Another write took the room meanwhile.
        fits(&room().await?)?;
        return Err(AppError(ApiError::conflict(
            "Its files changed meanwhile: look again with `fctl autopilot files`, then try again",
        )));
    }
    Ok(if before.had { Put::Replaced } else { Put::New })
}

/// Removes its file `name`: whether it had one.
pub async fn remove_file(db: &D1Database, project_id: &str, name: &str) -> AppResult<bool> {
    let gone = q(
        db,
        "DELETE FROM autopilot_files WHERE project_id = ? AND name = ?",
        &[s(project_id), s(name)],
    )?
    .run()
    .await?;
    Ok(gone > 0)
}

/// An entry in the workspace's audit log for what fctl did for an
/// autopilot, which nobody asked for then.
async fn audit(
    db: &D1Database,
    workspace_id: &str,
    action: &str,
    target: &str,
    data: Value,
    now: i64,
) {
    let id = fctl_domain::ids::new_id("aud", now);
    let written: AppResult<usize> = async {
        q(
            db,
            "INSERT INTO audit_log (id, ts, actor_id, action, target, data, ip, workspace_id) VALUES (?, ?, NULL, ?, ?, ?, NULL, ?)",
            &[
                s(&id),
                n(now),
                s(action),
                s(target),
                s(&data.to_string()),
                os(Some(workspace_id).filter(|w| !w.is_empty())),
            ],
        )?
        .run()
        .await
    }
    .await;
    if let Err(e) = written {
        worker::console_error!("audit for an autopilot: {}", e.0.message);
    }
}

// ───────────────────────────── its owner ─────────────────────────────

/// The person an autopilot runs for, and their Claude connection for its
/// workspace.
pub struct Owner {
    pub user: UserRow,
    pub credential: CredentialRow,
}

/// Its owner, or why it can't run on their subscription and act as them:
/// their account is gone or disabled, they can no longer manage its home
/// project (or, for a workspace's autopilot, its workspace), or they have
/// no Claude connection.
pub async fn owner(
    db: &D1Database,
    project: &ProjectRow,
    row: &AutopilotRow,
) -> AppResult<Result<Owner, String>> {
    let Some(id) = row.owner_id.as_deref() else {
        return Ok(Err(
            "The account the autopilot ran for is gone: someone who manages the project takes it over.".into(),
        ));
    };
    // Why it stops, kept in its log and pause, says "its owner" rather
    // than their name, which leaves with their account.
    let user: Option<UserRow> = q(
        db,
        &format!("SELECT {} FROM users u WHERE u.id = ?", user_columns("u")),
        &[s(id)],
    )?
    .first()
    .await?;
    let Some(user) = user.filter(UserRow::is_active) else {
        return Ok(Err(
            "The autopilot acts as its owner, whose account is gone or disabled: someone who manages the project takes it over."
                .into(),
        ));
    };
    let theirs: Option<ProjectRow> = q(
        db,
        &format!("{PROJECT_SELECT} WHERE p.id = ?2"),
        &[s(&user.id), s(&project.id)],
    )?
    .first()
    .await?;
    let settings = crate::instance::settings(db).await?;
    let role = theirs.and_then(|r| access::project_role(&user, &settings, None, &r));
    if !fctl_domain::perm::can_manage_project(role) {
        return Ok(Err(format!(
            "The autopilot acts as its owner, who no longer manages {}: someone who does takes it over.",
            project.name
        )));
    }
    if row.scope() == AutopilotScope::Workspace {
        let admin = crate::workspaces::member(db, &row.workspace_id, &user.id)
            .await?
            .and_then(|m| WorkspaceRole::parse(&m.role))
            .is_some_and(|r| matches!(r, WorkspaceRole::Owner | WorkspaceRole::Admin));
        if !admin {
            return Ok(Err(
                "The autopilot runs the workspace as its owner, who is no longer one of its admins: an admin takes it over."
                    .into(),
            ));
        }
    }
    let credential =
        crate::api::sessions::credential_for(db, &user, project.workspace_id()).await?;
    let Some(credential) = credential else {
        return Ok(Err(
            "The autopilot runs on its owner's Claude subscription, and they have no Claude connection: they connect one in Settings → Claude, or someone who manages the project takes the autopilot over."
                .into(),
        ));
    };
    Ok(Ok(Owner { user, credential }))
}

/// Why it wouldn't wake now, while it is on, if anything: what pauses it
/// at its next wake, or its owner's plan at its limit.
pub async fn problem(
    db: &D1Database,
    project: &ProjectRow,
    row: &AutopilotRow,
    now: i64,
) -> AppResult<Option<String>> {
    if row.state() != AutopilotState::On {
        return Ok(None);
    }
    if project.archived_at.is_some() {
        return Ok(Some(
            "The project is archived, so the autopilot pauses when it next wakes.".into(),
        ));
    }
    if !workspace_allows(db, &row.workspace_id).await? {
        return Ok(Some(
            "The workspace's admins turned autopilots off, so the autopilot pauses when it next wakes.".into(),
        ));
    }
    Ok(match owner(db, project, row).await? {
        Err(why) => Some(format!("{why} The autopilot pauses when it next wakes.")),
        Ok(o) => {
            let limits = crate::schedules::usage_of(db, &o.credential.id).await?;
            fctl_domain::schedules::at_limit(&limits, now).map(|limit| {
                let zone = fctl_domain::cron::Utc;
                format!(
                    "{} The autopilot wakes once the limit resets.",
                    fctl_domain::schedules::limit_reason(&o.user.name, limit, &zone, true)
                )
            })
        }
    })
}

/// Whether the workspace lets its projects have autopilots.
pub async fn workspace_allows(db: &D1Database, workspace_id: &str) -> AppResult<bool> {
    #[derive(Deserialize)]
    struct Row {
        #[serde(deserialize_with = "int_bool", default)]
        autopilots: bool,
    }
    let row: Option<Row> = q(
        db,
        "SELECT autopilots FROM workspaces WHERE id = ?",
        &[s(workspace_id)],
    )?
    .first()
    .await?;
    Ok(row.is_some_and(|r| r.autopilots))
}

// ───────────────────────────── waking ─────────────────────────────

/// The ScheduleObject, whose alarm wakes autopilots as it starts schedules:
/// to ring after changing when one wakes.
pub async fn ring(env: &Env) {
    crate::schedules::wake(env).await;
}

/// Wakes the autopilot of `project_id` at `at` at the latest, for `reason`,
/// while it is on: what wakes it sooner stays.
pub async fn nudge(
    env: &Env,
    db: &D1Database,
    project_id: &str,
    reason: AutopilotWakeReason,
    at: i64,
) -> AppResult<()> {
    let moved = nudging(db, project_id, reason, at, None)?.run().await?;
    if moved > 0 {
        ring(env).await;
    }
    Ok(())
}

/// What [`nudge`] writes, for a batch that wakes an autopilot together
/// with what it hears of then; [`ring`] once it ran. `only_if` adds a
/// condition, with its parameters from `?4` on.
pub fn nudging(
    db: &D1Database,
    project_id: &str,
    reason: AutopilotWakeReason,
    at: i64,
    only_if: Option<(&str, Vec<crate::db::Val>)>,
) -> AppResult<Query> {
    let (condition, extra) = match only_if {
        Some((c, params)) => (format!(" AND {c}"), params),
        None => (String::new(), Vec::new()),
    };
    let mut params = vec![s(project_id), n(at), s(reason.as_str())];
    params.extend(extra);
    q(
        db,
        &format!(
            "UPDATE autopilots SET wake_at = CASE WHEN wake_at IS NULL OR wake_at > ?2 THEN ?2 ELSE wake_at END, \
             wake_reasons = CASE WHEN instr(',' || wake_reasons || ',', ',' || ?3 || ',') > 0 THEN wake_reasons \
               WHEN wake_reasons = '' THEN ?3 ELSE wake_reasons || ',' || ?3 END \
             WHERE project_id = ?1 AND state = 'on'{condition}"
        ),
        &params,
    )
}

/// When the earliest autopilot that is on wakes.
pub async fn earliest(db: &D1Database) -> AppResult<Option<i64>> {
    #[derive(Deserialize)]
    struct Row {
        #[serde(deserialize_with = "opt_int", default)]
        at: Option<i64>,
    }
    let row: Option<Row> = q(
        db,
        "SELECT MIN(wake_at) AS at FROM autopilots WHERE state = 'on' AND wake_at IS NOT NULL",
        &[],
    )?
    .first()
    .await?;
    Ok(row.and_then(|r| r.at))
}

/// Wakes the autopilots due at `now`, the longest due first: returns how
/// many it woke. One that fails is logged, and the others go on.
pub async fn run_due(env: &Env, now: i64) -> AppResult<usize> {
    let db = env.d1("DB")?;
    let due: Vec<AutopilotRow> = q(
        &db,
        &format!(
            "{AUTOPILOT_SELECT} WHERE a.state = 'on' AND a.wake_at IS NOT NULL AND a.wake_at <= ? \
             ORDER BY a.wake_at LIMIT ?"
        ),
        &[n(now), n(DUE_PER_ALARM)],
    )?
    .all()
    .await?;
    let mut woke = 0;
    for row in &due {
        match take_up(env, &db, row, now).await {
            Ok(true) => woke += 1,
            Ok(false) => {}
            Err(e) => worker::console_error!("autopilot {}: {}", row.project_id, e.0.message),
        }
    }
    Ok(woke)
}

/// Who pauses an autopilot ([`pause`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PausedBy<'a> {
    /// fctl, which can't run it.
    Fctl,
    /// The autopilot itself, done or waiting for people.
    Itself,
    /// A person, by id.
    Person(&'a str),
}

impl PausedBy<'_> {
    pub fn pauser(self) -> Pauser {
        match self {
            Self::Fctl => Pauser::Fctl,
            Self::Itself => Pauser::Itself,
            Self::Person(_) => Pauser::Person,
        }
    }
}

/// Pauses an autopilot, saying why.
pub async fn pause(
    db: &D1Database,
    project_id: &str,
    why: Option<&str>,
    by: PausedBy<'_>,
    now: i64,
) -> AppResult<bool> {
    let person = match by {
        PausedBy::Person(id) => Some(id),
        PausedBy::Fctl | PausedBy::Itself => None,
    };
    let paused = q(
        db,
        "UPDATE autopilots SET state = 'paused', paused_reason = ?, paused_by = ?, paused_at = ?, pauser = ?, \
         wake_at = NULL, wake_reasons = '', asked_wake_at = NULL, updated_at = ? WHERE project_id = ? AND state = 'on'",
        &[
            os(why),
            os(person),
            n(now),
            s(by.pauser().as_str()),
            n(now),
            s(project_id),
        ],
    )?
    .run()
    .await?;
    Ok(paused > 0)
}

/// Pauses the autopilots of a workspace whose admins turned them off,
/// saying so in each one's log.
pub async fn pause_workspace(
    db: &D1Database,
    workspace_id: &str,
    by: &str,
    now: i64,
) -> AppResult<()> {
    #[derive(Deserialize)]
    struct Id {
        project_id: String,
    }
    let on: Vec<Id> = q(
        db,
        "SELECT project_id FROM autopilots WHERE workspace_id = ? AND state = 'on'",
        &[s(workspace_id)],
    )?
    .all()
    .await?;
    let why = "The workspace's admins turned autopilots off.";
    for a in on {
        if pause(db, &a.project_id, Some(why), PausedBy::Person(by), now).await? {
            log(
                db,
                &a.project_id,
                Entry::new(AutopilotEntryKind::State, format!("Paused: {why}")).by(by),
                now,
            )
            .await;
        }
    }
    Ok(())
}

/// Wakes one autopilot that is due: claims the wake (moving it to its next
/// check-in), then gives its session what is new, or starts it a fresh one.
/// `false` when another alarm took it, or it changed meanwhile.
async fn take_up(env: &Env, db: &D1Database, row: &AutopilotRow, now: i64) -> AppResult<bool> {
    let Some(due) = row.wake_at else {
        return Ok(false);
    };
    let next = ap::next_check_in(now, row.check_in());
    // Only as it was read: what moved it meanwhile waits for the next alarm.
    let took = q(
        db,
        "UPDATE autopilots SET wake_at = ?, wake_reasons = '', asked_wake_at = NULL WHERE project_id = ? \
         AND state = 'on' AND wake_at = ? AND wake_reasons = ?",
        &[n(next), s(&row.project_id), n(due), s(&row.wake_reasons)],
    )?
    .run()
    .await?;
    if took == 0 {
        return Ok(false);
    }
    // Once claimed, what woke it is gone from its row: should waking it
    // fail, it goes back for a retry soon ([`wake_failed`]), rather than
    // wait for the next check-in.
    let woke: AppResult<bool> = async {
        let mut reasons = row.reasons();
        if reasons.is_empty() {
            reasons.push(row.wake_reason().unwrap_or(AutopilotWakeReason::CheckIn));
        }
        let Some(project) = crate::spec::project_row(db, &row.project_id).await? else {
            return Ok(false);
        };
        if project.archived_at.is_some() {
            stop_for(db, row, "The project is archived.", now).await?;
            return Ok(true);
        }
        if !workspace_allows(db, &row.workspace_id).await? {
            stop_for(
                db,
                row,
                "The workspace's admins turned autopilots off.",
                now,
            )
            .await?;
            return Ok(true);
        }
        let owner = match owner(db, &project, row).await? {
            Ok(o) => o,
            Err(why) => {
                stop_for(db, row, &why, now).await?;
                return Ok(true);
            }
        };
        // Its messages held for room go, should there be room that no move
        // of its sessions' freed, or should it have been paused meanwhile.
        if let Err(e) = release(env, db, &row.project_id, now).await {
            worker::console_error!(
                "autopilot {}: sending its held messages: {}",
                row.project_id,
                e.0.message
            );
        }
        // Its owner's plan at its limit: it wakes once the limit resets, with
        // what it would have woken for.
        let limits = crate::schedules::usage_of(db, &owner.credential.id).await?;
        if let Some(limit) = fctl_domain::schedules::at_limit(&limits, now) {
            let resets = limit
                .resets_at
                .filter(|r| *r > now)
                .map_or(now + 3_600_000, |r| r.min(now + 8 * 86_400_000))
                + 60_000;
            q(
                db,
                "UPDATE autopilots SET wake_at = ?, wake_reasons = ? WHERE project_id = ? AND state = 'on'",
                &[
                    n(resets),
                    s(&reasons.iter().map(|r| r.as_str()).collect::<Vec<_>>().join(",")),
                    s(&row.project_id),
                ],
            )?
            .run()
            .await?;
            return Ok(true);
        }
        // One a person just messaged works already (`ap::own_status`).
        let status = row.session_status_now(now);
        // Where its own session's sandbox is, as the fleet has it, while it
        // has one or may resume into one: should the fleet not say, it
        // carries on as before.
        let sandbox = match (row.session_id.as_deref(), status) {
            (Some(id), Some(st)) if st != SessionStatus::Failed => {
                match sandbox_of(env, id).await {
                    Ok(at) => Some(at),
                    Err(e) => {
                        worker::console_error!(
                            "autopilot {}: where its session's sandbox is: {}",
                            row.project_id,
                            e.0.message
                        );
                        None
                    }
                }
            }
            _ => None,
        };
        let view = sandbox.as_ref().map(sandbox_view).unwrap_or_default();
        // Stranded where its runner went away, it works no more, and the
        // wake moves it to a fresh session on a runner that can be reached.
        let stranded = status.is_some_and(|st| ap::stranded(st, view));
        // People asked for a fresh session while its own works: the wake
        // waits for that one's turn to end, which wakes it again at once
        // (`session_moved`; here, should it have ended since it was read),
        // and all it woke for goes to the fresh session. One a message is on
        // its way to waits for the turn as long as the message keeps it at
        // work, and goes on without it then: its status says idle meanwhile.
        if ap::holds(&reasons, status, view) {
            let again = row.message_on_its_way(now).unwrap_or(now);
            q(
                db,
                &format!(
                    "UPDATE autopilots SET wake_reasons = CASE WHEN wake_reasons = '' THEN ?1 \
                     ELSE wake_reasons || ',' || ?1 END, \
                     wake_at = CASE WHEN (SELECT status FROM sessions WHERE id = autopilots.session_id) \
                       IN ({AT_WORK}) THEN wake_at ELSE ?2 END \
                     WHERE project_id = ?3 AND state = 'on'"
                ),
                &[
                    s(&reasons.iter().map(|r| r.as_str()).collect::<Vec<_>>().join(",")),
                    n(again),
                    s(&row.project_id),
                ],
            )?
            .run()
            .await?;
            ring(env).await;
            return Ok(true);
        }
        // Its sessions that wait move to the subscription it runs on now,
        // should it have moved (`move_crew`).
        if let Err(e) = move_crew(env, db, row, &owner, now).await {
            worker::console_error!(
                "autopilot {}: moving its sessions to its owner's Claude connection: {}",
                row.project_id,
                e.0.message
            );
        }
        let news = News::gather(db, row, now).await?;
        let working = status.is_some_and(ap::at_work) && !stranded;
        // At work already: a check-in can wait; news reaches it at its next
        // step.
        let only_time = reasons
            .iter()
            .all(|r| matches!(r, AutopilotWakeReason::CheckIn | AutopilotWakeReason::Asked));
        if working && only_time && news.is_empty() {
            return Ok(true);
        }
        let wake = news.wake(&reasons);
        // Where it goes: its session as it is, or a fresh one, and why
        // (`Failed` for any a message can't reach: none, or one that failed
        // or takes none).
        let fresh = match (row.session_id.as_deref(), status, row.session_created_at) {
            (Some(_), Some(st), Some(started)) => {
                let own = ap::OwnSession {
                    status: st,
                    started_at: started,
                    context_tokens: row.session_context(),
                };
                let asked = reasons.contains(&AutopilotWakeReason::Fresh);
                match ap::fresh(own, row.handoff_at(), asked, now) {
                    None if !(st.accepts_messages() || st.resumes_for_messages()) => {
                        Some(ap::Fresh::Failed)
                    }
                    f => f,
                }
            }
            _ => Some(ap::Fresh::Failed),
        };
        // Where its sandbox is counts too: off a runner that went away, or
        // between its turns off one that drains, and rather than resume
        // without its conversation on another runner, it moves to a fresh
        // session (`ap::moves`).
        let fresh = match (fresh, status) {
            (None, Some(st)) if sandbox.is_some() => ap::moves(st, view),
            (f, _) => f,
        };
        let carries_on = fresh.is_none();
        // Near where it hands off, it hears so, to write down what its next
        // session needs while its cache is warm.
        let near = if carries_on {
            ap::handoff_near(row.session_context(), row.handoff_at())
        } else {
            None
        };
        let text = news.message(&reasons, near, now);
        let session = match (carries_on, row.session_id.as_deref()) {
            (true, Some(id)) => {
                // On another Claude connection than its owner's now (someone
                // took it over, or its owner chose another): unless at work,
                // it moves there, and Claude continues the same conversation.
                if let Some(st) = status
                    && !ap::at_work(st)
                    && row.session_credential_id.as_deref() != Some(owner.credential.id.as_str())
                    && let Ok(way) = fctl_domain::claude::moving(st)
                {
                    // Best effort, as for its crew: the wake goes on, and the
                    // next one moves it.
                    let moved = crate::api::sessions::move_to(
                        env,
                        db,
                        &SessionId(id.to_owned()),
                        way,
                        &owner.credential,
                        &owner.user.to_ref(),
                        false,
                        now,
                    )
                    .await;
                    if let Err(e) = moved {
                        worker::console_error!(
                            "autopilot {}: moving its session to its owner's Claude connection: {}",
                            row.project_id,
                            e.0.message
                        );
                    }
                }
                deliver(env, id, &text, wake.clone(), now).await?;
                id.to_owned()
            }
            _ => {
                let briefing = briefing(db, row, &project, &owner.user).await?;
                // A fresh session that takes over from one that did its
                // work hears why, and where that work is.
                let from = row
                    .session_number
                    .map(|number| format!("{}#{number}", project.slug));
                let over = fresh.zip(from.as_deref()).and_then(|(why, from)| {
                    ap::takes_over_from(why, from, row.handoff_at())
                });
                // Holding on to none of its files yet, it goes through
                // those its plan doesn't name, or too many.
                let names: Vec<String> = files(db, &row.project_id)
                    .await?
                    .into_iter()
                    .map(|f| f.name)
                    .collect();
                let unnamed = ap::unnamed(row.plan.as_deref(), names.iter().map(String::as_str));
                let tidy = ap::tidy_files(names.len(), unnamed.len());
                let first = [Some(briefing + "\n---"), over, tidy, Some(text)]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let (id, _) =
                    start_pilot(env, db, row, &project, &owner, first, wake.clone(), now).await?;
                // The session it leaves stops, rather than keep its sandbox
                // while it waits for a message that won't come.
                if let (Some(old), Some(st)) = (row.session_id.as_deref(), status)
                    && !st.is_terminal()
                {
                    stop_session(env, old).await;
                }
                id.0
            }
        };
        news.mark_seen(db, row, now).await?;
        // A direction changed since it was read says so at the next wake.
        q(
            db,
            "UPDATE autopilots SET woken_at = ?1, check_ins = check_ins + 1, \
             direction_new = CASE WHEN direction_at = ?2 THEN 0 ELSE direction_new END, updated_at = ?1 \
             WHERE project_id = ?3",
            &[n(now), n(row.direction_at), s(&row.project_id)],
        )?
        .run()
        .await?;
        let mut line = woke_line(&reasons, &wake);
        if let Some(why) = fresh.filter(|_| row.session_id.is_some())
            && let Some(said) = ap::fresh_why(why, view)
        {
            // Its runner went away, alone: the fresh session says it all.
            if reasons == [AutopilotWakeReason::Away] {
                line = format!("Woke in a fresh session: {said}");
            } else {
                line.push_str(&format!(", in a fresh session: {said}"));
            }
        }
        log(
            db,
            &row.project_id,
            Entry::new(AutopilotEntryKind::Woke, line).about(Some(&session)),
            now,
        )
        .await;
        Ok(true)
    }
    .await;
    if let Err(e) = &woke
        && let Err(again) = wake_failed(env, db, row, &e.0.message, now).await
    {
        worker::console_error!("autopilot {}: {}", row.project_id, again.0.message);
    }
    woke
}

/// The sessions it started, that wait or rest, which [`move_crew`] moves
/// to the Claude connection it runs on: those paused on a usage limit, about
/// to start, and those that stopped in the last week. Those at work, or
/// waiting for a message, finish their run where they are. `?1`: its home
/// project, `?2`: the connection, `?3`: a week ago.
const CREW_TO_MOVE: &str = "autopilot_id = ?1 AND autopilot_role = 'crew' AND credential_id IS NOT ?2 \
    AND (status IN ('paused', 'queued', 'stopping') OR (status = 'stopped' AND updated_at > ?3))";

/// How many of its sessions one wake moves at most; the next wake moves more.
const CREW_MOVES_PER_WAKE: i64 = 25;

/// Moves the sessions it started that wait or rest ([`CREW_TO_MOVE`]) to
/// its owner's Claude connection, as it runs on that now: someone took it
/// over, or its owner chose another connection. One paused on its old
/// subscription's limit starts again on the new one; the others start on
/// it when they next start.
async fn move_crew(
    env: &Env,
    db: &D1Database,
    row: &AutopilotRow,
    owner: &Owner,
    now: i64,
) -> AppResult<()> {
    #[derive(Deserialize)]
    struct Crew {
        id: String,
        status: String,
    }
    let crew: Vec<Crew> = q(
        db,
        &format!(
            "SELECT id, status FROM sessions WHERE {CREW_TO_MOVE} ORDER BY updated_at DESC LIMIT {CREW_MOVES_PER_WAKE}"
        ),
        &[s(&row.project_id), s(&owner.credential.id), n(now - 7 * 86_400_000)],
    )?
    .all()
    .await?;
    let user = owner.user.to_ref();
    for c in crew {
        let Some(way) =
            SessionStatus::parse(&c.status).and_then(|st| fctl_domain::claude::moving(st).ok())
        else {
            continue;
        };
        let moved = crate::api::sessions::move_to(
            env,
            db,
            &SessionId(c.id.clone()),
            way,
            &owner.credential,
            &user,
            false,
            now,
        )
        .await;
        if let Err(e) = moved {
            worker::console_error!(
                "moving {} to its autopilot's connection: {}",
                c.id,
                e.0.message
            );
        }
    }
    Ok(())
}

/// Wakes the autopilots `user_id` runs, now, whose sessions run on another
/// Claude connection than theirs for its workspace: they took one over, or
/// chose or connected another connection. The wake moves them
/// ([`move_crew`], [`take_up`]). Best effort: a failure is logged.
pub async fn owner_moved(env: &Env, db: &D1Database, user_id: &str, now: i64) {
    let moved: AppResult<()> = async {
        let rows: Vec<AutopilotRow> = q(
            db,
            &format!("{AUTOPILOT_SELECT} WHERE a.owner_id = ? AND a.state = 'on'"),
            &[s(user_id)],
        )?
        .all()
        .await?;
        for row in rows {
            let Some(project) = crate::spec::project_row(db, &row.project_id).await? else {
                continue;
            };
            let Ok(owner) = owner(db, &project, &row).await? else {
                continue;
            };
            // As the wake moves it: not while it works, nor once it failed.
            let own = row.session_id.is_some()
                && row
                    .session_status()
                    .is_some_and(|st| !ap::at_work(st) && fctl_domain::claude::moving(st).is_ok())
                && row.session_credential_id.as_deref() != Some(owner.credential.id.as_str());
            let crew: Option<crate::db::Count> = q(
                db,
                &format!("SELECT COUNT(*) AS n FROM sessions WHERE {CREW_TO_MOVE}"),
                &[
                    s(&row.project_id),
                    s(&owner.credential.id),
                    n(now - 7 * 86_400_000),
                ],
            )?
            .first()
            .await?;
            if own || crew.is_some_and(|c| c.n > 0) {
                nudge(env, db, &row.project_id, AutopilotWakeReason::Moved, now).await?;
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = moved {
        worker::console_error!(
            "waking {user_id}'s autopilots for their new Claude connection: {}",
            e.0.message
        );
    }
}

/// After waking it failed once claimed (`why`): what woke it goes back
/// for a retry, 5, 15 and 60 minutes on, then every hour, as for its
/// session failing ([`ap::retry_in`], [`RETRY_AT`]), each in its log. It
/// never pauses for it: what failed may mend by itself. People hear of it
/// at the fourth failure in a row and every 24 after, while they go on
/// ([`ap::tells`]).
async fn wake_failed(
    env: &Env,
    db: &D1Database,
    row: &AutopilotRow,
    why: &str,
    now: i64,
) -> AppResult<()> {
    let failures = u32::try_from(row.failures + 1).unwrap_or(u32::MAX);
    let after = ap::retry_in(failures);
    q(
        db,
        &format!(
            "UPDATE autopilots SET failures = ?4, wake_reasons = CASE WHEN wake_reasons = '' THEN ?1 \
             WHEN ?1 = '' THEN wake_reasons ELSE wake_reasons || ',' || ?1 END, \
             wake_at = {RETRY_AT} WHERE project_id = ?3 AND state = 'on'"
        ),
        &[
            s(&row.wake_reasons),
            n(now + after),
            s(&row.project_id),
            n(i64::from(failures)),
        ],
    )?
    .run()
    .await?;
    log(
        db,
        &row.project_id,
        Entry::new(
            AutopilotEntryKind::Problem,
            format!(
                "fctl couldn't wake the autopilot: {why} fctl tries again in {} minutes.",
                after / 60_000
            ),
        ),
        now,
    )
    .await;
    // A new autopilot has no session to tell people through yet: they hear
    // a day later, if it goes on.
    if ap::tells(failures) {
        notify_people(
            env,
            db,
            row,
            fctl_domain::notify::Kind::AutopilotFailing,
            &ap::failing(failures, why, true),
            now,
        )
        .await;
    }
    ring(env).await;
    Ok(())
}

/// When an autopilot that is to try again at `?2` wakes: then, rather than
/// at its check-in, which a wake set counting from then, so that one with a
/// short check-in tries no more often than [`ap::retry_in`] says; but at the
/// time it asked for, or for what else waits (people, its sessions), when
/// that is sooner.
const RETRY_AT: &str = "CASE WHEN wake_reasons = '' AND asked_wake_at IS NULL THEN ?2 \
     WHEN wake_at IS NULL OR wake_at > ?2 THEN ?2 ELSE wake_at END";

/// Wakes it at `at` to try again after its own session failed
/// ([`RETRY_AT`]).
async fn retry(env: &Env, db: &D1Database, project_id: &str, at: i64) -> AppResult<()> {
    if retrying(db, project_id, at)?.run().await? > 0 {
        ring(env).await;
    }
    Ok(())
}

/// What [`retry`] writes.
fn retrying(db: &D1Database, project_id: &str, at: i64) -> AppResult<Query> {
    q(
        db,
        &format!(
            "UPDATE autopilots SET wake_at = {RETRY_AT}, \
             wake_reasons = CASE WHEN instr(',' || wake_reasons || ',', ',' || ?3 || ',') > 0 THEN wake_reasons \
               WHEN wake_reasons = '' THEN ?3 ELSE wake_reasons || ',' || ?3 END \
             WHERE project_id = ?1 AND state = 'on'"
        ),
        &[s(project_id), n(at), s(AutopilotWakeReason::Retry.as_str())],
    )
}

/// What [`woke_line`] says of [`AutopilotWakeReason::Fresh`], alone.
const FRESH_ASKED: &str = "someone asked for a fresh session";
/// What [`woke_line`] says of [`AutopilotWakeReason::Woken`], alone.
const WOKEN: &str = "someone woke the autopilot";
/// How [`woke_line`] starts what happened to the autopilot, which among
/// other reasons becomes "being …": "being put on".
const WAS: &str = "the autopilot was ";
/// What [`woke_line`] says of [`AutopilotWakeReason::Away`].
const AWAY: &str = "the runner of the autopilot's session went away";

/// What a wake says in the log: "Woke for the check-in", "Woke: Ada's
/// note, shop#41".
fn woke_line(reasons: &[AutopilotWakeReason], wake: &AutopilotWake) -> String {
    let mut parts: Vec<String> = Vec::new();
    for r in reasons {
        parts.push(match r {
            AutopilotWakeReason::Started => "the autopilot was put on".into(),
            AutopilotWakeReason::Resumed => "the autopilot was resumed".into(),
            AutopilotWakeReason::CheckIn => "the check-in".into(),
            AutopilotWakeReason::Asked => "the time the autopilot asked for".into(),
            AutopilotWakeReason::Woken => WOKEN.into(),
            AutopilotWakeReason::Steered => match wake.notes {
                0 if wake.direction => "a new direction".into(),
                0 => "people steering the autopilot".into(),
                1 => "a new note".into(),
                n => format!("{n} new notes"),
            },
            AutopilotWakeReason::Answered => match wake.answers {
                0 | 1 => "an answer".into(),
                n => format!("{n} answers"),
            },
            AutopilotWakeReason::Crew => match wake.crew.len() {
                0 => "the autopilot's sessions".into(),
                1 => wake.crew.first().map_or_else(
                    || "the autopilot's sessions".into(),
                    |c| format!("session #{}", c.number),
                ),
                n => format!("{n} of the autopilot's sessions"),
            },
            AutopilotWakeReason::Retry => "a retry after the autopilot's session failed".into(),
            AutopilotWakeReason::Moved => {
                "the autopilot was moved to another Claude subscription".into()
            }
            AutopilotWakeReason::Fresh => FRESH_ASKED.into(),
            AutopilotWakeReason::MergeChecks => match wake.merge_checks {
                0 => "merges' checks".into(),
                1 => "a merge's checks".into(),
                n => format!("{n} merges' checks"),
            },
            AutopilotWakeReason::Others => match wake.others.as_slice() {
                [one] => format!("people's session #{}", one.number),
                [] => "people's sessions".into(),
                many => format!("{} of people's sessions", many.len()),
            },
            AutopilotWakeReason::Away => AWAY.into(),
            AutopilotWakeReason::Other => continue,
        });
    }
    match parts.as_slice() {
        [] => "Woke".into(),
        // "Woke as the autopilot was put on", alone; "being put on" among others.
        [one] if one.starts_with(WAS) || one == WOKEN || one == FRESH_ASKED || one == AWAY => {
            format!("Woke as {one}")
        }
        [one] => format!("Woke for {one}"),
        _ => format!(
            "Woke for {}",
            parts
                .iter()
                .map(|p| match p.strip_prefix(WAS) {
                    Some(was) => format!("being {was}"),
                    None if p == WOKEN => "someone waking the autopilot".to_owned(),
                    None if p == FRESH_ASKED => "someone asking for a fresh session".to_owned(),
                    None if p == AWAY =>
                        "the runner of the autopilot's session going away".to_owned(),
                    None => p.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Pauses an autopilot fctl can no longer run, saying why, in its log and
/// the workspace's audit log.
async fn stop_for(db: &D1Database, row: &AutopilotRow, why: &str, now: i64) -> AppResult<()> {
    if pause(db, &row.project_id, Some(why), PausedBy::Fctl, now).await? {
        log(
            db,
            &row.project_id,
            Entry::new(
                AutopilotEntryKind::State,
                format!("fctl paused the autopilot: {why}"),
            ),
            now,
        )
        .await;
        audit(
            db,
            &row.workspace_id,
            "autopilot.paused",
            &row.project_id,
            json!({ "reason": why }),
            now,
        )
        .await;
    }
    Ok(())
}

/// Hands its session a message from fctl: it takes it at its next step, or
/// resumes for it.
async fn deliver(
    env: &Env,
    session_id: &str,
    text: &str,
    wake: AutopilotWake,
    now: i64,
) -> AppResult<()> {
    let delivery_id = fctl_domain::ids::delivery_id(now);
    let stub = crate::internal::session_stub(env, session_id)?;
    let _: crate::internal::Delivered = crate::internal::post(
        &stub,
        "/deliver",
        &crate::internal::Deliver {
            delivery: Delivery {
                id: delivery_id.clone(),
                kind: DeliveryKind::Message {
                    text: text.to_owned(),
                    author: None,
                    author_called: None,
                    attachments: Vec::new(),
                    autopilot: None,
                },
            },
            client_key: None,
            by_autopilot: false,
            event: EventBody::UserMessage(UserMessage {
                slack: None,
                id: delivery_id,
                author: None,
                text: text.to_owned(),
                source: MessageSource::System,
                attachments: Vec::new(),
                follow_up: None,
                review: None,
                ticket: None,
                autopilot: None,
                wake: Some(Box::new(wake)),
            }),
        },
    )
    .await?;
    Ok(())
}

/// Starts an autopilot's own session, briefed, and makes it the one fctl
/// wakes it in.
#[allow(clippy::too_many_arguments)]
async fn start_pilot(
    env: &Env,
    db: &D1Database,
    row: &AutopilotRow,
    project: &ProjectRow,
    owner: &Owner,
    prompt: String,
    wake: AutopilotWake,
    now: i64,
) -> AppResult<(SessionId, u32)> {
    let started = crate::starts::start(
        env,
        db,
        crate::starts::NewSession {
            slack: None,
            slack_message: None,
            project,
            title: format!("{} autopilot", project.name),
            branch: crate::starts::Branch::Titled,
            base_branch: project.default_branch.clone(),
            model: row.model.clone(),
            effort: row.effort.clone(),
            user: &owner.user,
            credential: &owner.credential,
            github_access: project.settings().github_access.unwrap_or_default(),
            prompt,
            author: None,
            source: MessageSource::System,
            ticket_message: None,
            schedule_id: None,
            ticket: None,
            autopilot: Some(crate::starts::AutopilotStart {
                project_id: &row.project_id,
                role: AutopilotRole::Pilot,
                wake: Some(wake),
                author: None,
            }),
            follow: true,
            service_account: None,
            now,
        },
    )
    .await?;
    q(
        db,
        "UPDATE autopilots SET session_id = ?, updated_at = ? WHERE project_id = ?",
        &[s(started.0.as_str()), n(now), s(&row.project_id)],
    )?
    .run()
    .await?;
    audit(
        db,
        &row.workspace_id,
        "session.created",
        started.0.as_str(),
        json!({
            "project": project.slug,
            "number": started.1,
            "autopilot": row.project_id,
            "for": owner.user.id,
        }),
        now,
    )
    .await;
    Ok(started)
}

/// Stops a session of its own that rests and that a fresh one replaced, as
/// its idle timeout would; a failure is logged, as nothing hangs on it.
async fn stop_session(env: &Env, id: &str) {
    let stopped: AppResult<Value> = async {
        let fleet = crate::internal::fleet_stub(env)?;
        crate::internal::post(
            &fleet,
            "/stop",
            &crate::internal::Stop {
                session_id: SessionId(id.to_owned()),
                reason: fctl_proto::runner::StopReason::Idle,
                destroy: false,
            },
        )
        .await
    }
    .await;
    if let Err(e) = stopped {
        worker::console_error!("stopping the autopilot's session {id}: {}", e.0.message);
    }
}

/// Where its own session's sandbox is, as the fleet has it, and whether a
/// resume now would leave it.
async fn sandbox_of(env: &Env, session_id: &str) -> AppResult<crate::internal::SandboxAt> {
    let fleet = crate::internal::fleet_stub(env)?;
    crate::internal::post(
        &fleet,
        "/sandbox",
        &crate::internal::SandboxOf {
            session_id: session_id.to_owned(),
        },
    )
    .await
}

/// [`sandbox_of`]'s answer, as `fctl_domain::autopilot` reads it.
fn sandbox_view(at: &crate::internal::SandboxAt) -> ap::Sandbox<'_> {
    ap::Sandbox {
        runner: at.runner.as_ref().map(|r| r.name.as_str()),
        online: at.runner.as_ref().is_some_and(|r| r.online),
        draining: at.runner.as_ref().is_some_and(|r| r.draining),
        elsewhere: at.elsewhere,
        away: at.runner.as_ref().is_some_and(|r| r.away),
    }
}

/// The briefing its own sessions start with.
async fn briefing(
    db: &D1Database,
    row: &AutopilotRow,
    project: &ProjectRow,
    owner: &UserRow,
) -> AppResult<String> {
    let called = owner.called().unwrap_or_else(|| owner.name.clone());
    let workspace = project.workspace.workspace_name.clone().unwrap_or_default();
    let powers = row.powers();
    let _ = db;
    Ok(ap::briefing(
        ap::Place {
            project: &project.name,
            project_slug: &project.slug,
            workspace: &workspace,
            scope: row.scope(),
            owner: &called,
        },
        ap::Rules {
            powers: &powers,
            crew_max: row.crew_max(),
            check_in_minutes: row.check_in(),
            handoff_at: row.handoff_at(),
        },
        &row.direction,
    ))
}

// ───────────────────────────── news ─────────────────────────────

#[derive(Deserialize)]
struct NoteRow {
    id: String,
    text: String,
    author_name: Option<String>,
    #[serde(deserialize_with = "int")]
    created_at: i64,
    #[serde(deserialize_with = "opt_int", default)]
    seen_at: Option<i64>,
}

#[derive(Clone, Deserialize)]
pub struct AskRow {
    pub id: String,
    pub kind: String,
    pub text: String,
    pub detail: Option<String>,
    pub options: Option<String>,
    pub secret_name: Option<String>,
    pub secret_project_id: Option<String>,
    pub secret_project_slug: Option<String>,
    pub status: String,
    pub answer: Option<String>,
    pub answered_by: Option<String>,
    pub answered_by_name: Option<String>,
    pub answered_by_avatar: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub answered_at: Option<i64>,
    #[serde(deserialize_with = "opt_int", default)]
    pub seen_at: Option<i64>,
    pub session_id: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub session_number: Option<i64>,
    pub session_title: Option<String>,
    /// The project of the session that asked, while it is there.
    #[serde(default)]
    pub session_project_slug: Option<String>,
    /// The session a question is about, as it asked, there or not.
    #[serde(default)]
    pub asked_about: Option<String>,
    /// The session a question is about, while it is there.
    pub about_id: Option<String>,
    pub about_project_id: Option<String>,
    pub about_project_slug: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub about_number: Option<i64>,
    pub about_title: Option<String>,
    /// The files its answer sent to that session, or kept in the session
    /// that asked for a question about none ([`AskRow::kept_in`]), as JSON.
    pub files: Option<String>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
}

pub const ASK_SELECT: &str = "SELECT k.id, k.kind, k.text, k.detail, k.options, k.secret_name, k.secret_project_id, \
    sp.slug AS secret_project_slug, k.status, k.answer, k.answered_by, au.name AS answered_by_name, \
    au.avatar_url AS answered_by_avatar, k.answered_at, k.seen_at, k.session_id, ks.number AS session_number, \
    ks.title AS session_title, ksp.slug AS session_project_slug, k.about_id AS asked_about, xs.id AS about_id, \
    xs.project_id AS about_project_id, xp.slug AS about_project_slug, \
    xs.number AS about_number, xs.title AS about_title, k.files, k.created_at \
    FROM autopilot_asks k \
    LEFT JOIN projects sp ON sp.id = k.secret_project_id \
    LEFT JOIN users au ON au.id = k.answered_by \
    LEFT JOIN sessions ks ON ks.id = k.session_id \
    LEFT JOIN projects ksp ON ksp.id = ks.project_id \
    LEFT JOIN sessions xs ON xs.id = k.about_id \
    LEFT JOIN projects xp ON xp.id = xs.project_id";

impl AskRow {
    /// The session a question is about, while it is there.
    pub fn about(&self) -> Option<fctl_proto::autopilot::AskedSession> {
        match (
            &self.about_id,
            &self.about_project_id,
            &self.about_project_slug,
            self.about_number,
        ) {
            (Some(id), Some(project_id), Some(slug), Some(number)) => {
                Some(fctl_proto::autopilot::AskedSession {
                    id: fctl_proto::SessionId(id.clone()),
                    project_id: fctl_proto::ProjectId(project_id.clone()),
                    project_slug: slug.clone(),
                    number: u32::try_from(number).unwrap_or(0),
                    title: self.about_title.clone().unwrap_or_default(),
                })
            }
            _ => None,
        }
    }

    /// Whether the files of its answer stay in the autopilot's own session
    /// that asked, as for a question about no session, rather than go to
    /// the one it asks about in a message.
    pub fn kept(&self) -> bool {
        self.asked_about.is_none()
    }

    /// Where the files of an answer to a question about no session go:
    /// the autopilot's own session that asked, while it is there, which
    /// keeps them for it to download (`fctl files get`), as
    /// `project#number`. `None` for a question about a session, whose
    /// files go to that one in a message.
    pub fn kept_in(&self) -> Option<String> {
        if !self.kept() {
            return None;
        }
        match (
            &self.session_id,
            &self.session_project_slug,
            self.session_number,
        ) {
            (Some(_), Some(slug), Some(number)) => Some(format!("{slug}#{number}")),
            _ => None,
        }
    }

    /// The files its answer sent to the session it is about, or kept in
    /// the one that asked ([`AskRow::kept_in`]).
    pub fn files(&self) -> Vec<fctl_proto::event::Attachment> {
        self.files
            .as_deref()
            .and_then(|f| serde_json::from_str(f).ok())
            .unwrap_or_default()
    }

    pub fn options(&self) -> Vec<String> {
        self.options
            .as_deref()
            .and_then(|o| serde_json::from_str(o).ok())
            .unwrap_or_default()
    }

    pub fn kind(&self) -> fctl_proto::autopilot::AutopilotAskKind {
        match self.kind.as_str() {
            "question" => fctl_proto::autopilot::AutopilotAskKind::Question,
            "secret" => fctl_proto::autopilot::AutopilotAskKind::Secret,
            _ => fctl_proto::autopilot::AutopilotAskKind::Other,
        }
    }

    pub fn status(&self) -> fctl_proto::autopilot::AutopilotAskStatus {
        fctl_proto::autopilot::AutopilotAskStatus::parse(&self.status)
    }
}

#[derive(Deserialize)]
pub struct CrewRow {
    pub id: String,
    pub project_id: String,
    pub project_slug: String,
    #[serde(deserialize_with = "int")]
    pub number: i64,
    pub title: String,
    pub status: String,
    pub status_reason: Option<String>,
    pub question: Option<String>,
    pub pull_requests: Option<String>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    #[serde(deserialize_with = "opt_int", default)]
    pub last_activity_at: Option<i64>,
    /// When it last changed, and who started it: for people's sessions
    /// ([`OTHERS_SELECT`]) alone.
    #[serde(deserialize_with = "opt_int", default)]
    pub updated_at: Option<i64>,
    #[serde(default)]
    pub creator_name: Option<String>,
    /// What its agent said as its last turn ended, and what people wrote
    /// to it, for its autopilot ([`ap::CrewView`]): for its sessions
    /// ([`CREW_SELECT`]) alone.
    #[serde(default)]
    pub said: Option<String>,
    #[serde(default, deserialize_with = "heard_json")]
    pub heard: Vec<ap::Heard>,
    /// Why its last turn ended without a word, where fctl knows.
    #[serde(default, deserialize_with = "silence_json")]
    pub silence: Option<ap::Silence>,
}

/// People's messages a session's row keeps ([`ap::heard`]), newest first.
fn heard_json<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<ap::Heard>, D::Error> {
    let stored = Option::<String>::deserialize(d)?;
    Ok(ap::heard(stored.as_deref()))
}

/// Why a session's last turn ended without a word, as its row keeps it
/// ([`ap::silence`]).
fn silence_json<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<ap::Silence>, D::Error> {
    let stored = Option::<String>::deserialize(d)?;
    Ok(ap::silence(stored.as_deref()))
}

pub const CREW_SELECT: &str = "SELECT s.id, s.project_id, p.slug AS project_slug, s.number, s.title, s.status, \
    s.status_reason, s.question, s.pull_requests, s.created_at, s.last_activity_at, s.said, s.heard, s.silence \
    FROM sessions s JOIN projects p ON p.id = s.project_id";

/// The sessions people started in an autopilot's places, rather than the
/// autopilot: with [`others_where`], neither its own nor those it started,
/// nor review agents' or archived ones.
const OTHERS_SELECT: &str = "SELECT s.id, s.project_id, p.slug AS project_slug, s.number, s.title, s.status, \
    s.status_reason, s.question, s.pull_requests, s.created_at, s.last_activity_at, s.updated_at, \
    cu.name AS creator_name FROM sessions s JOIN projects p ON p.id = s.project_id \
    LEFT JOIN users cu ON cu.id = s.created_by";

/// That a session (`s`) lists a pull request still open, as the pull
/// requests page counts it: one nobody looked up counts as open.
const PULL_OPEN: &str = "s.id IN (SELECT session_id FROM pull_request_sessions) AND EXISTS (SELECT 1 FROM \
    json_each(COALESCE(s.pull_requests, json_array(json_object('state', s.pr_state)))) j \
    WHERE COALESCE(json_extract(j.value, '$.state'), 'open') IN ('open','draft','queued'))";

/// The sessions people started that an autopilot manages
/// ([`AutopilotPower::Others`]), as its own are read ([`CREW_SELECT`]),
/// with who started each and when each last changed.
const MANAGED_SELECT: &str = "SELECT s.id, s.project_id, p.slug AS project_slug, s.number, s.title, s.status, \
    s.status_reason, s.question, s.pull_requests, s.created_at, s.last_activity_at, s.updated_at, \
    cu.name AS creator_name, s.said, s.heard, s.silence FROM sessions s JOIN projects p ON p.id = s.project_id \
    LEFT JOIN users cu ON cu.id = s.created_by";

/// The autopilot that manages session `s` (an alias of `sessions`, in the
/// project `p`), as SQL that gives its home project's id, or NULL: one
/// that isn't off with [`AutopilotPower::Others`], the session's project's
/// own before its workspace's (whose places leave out archived projects),
/// so that no session has two. Whether `s` is people's to manage at all is
/// [`peoples`]'.
pub fn manager_of(s: &str, p: &str) -> String {
    format!(
        "(SELECT ma.project_id FROM autopilots ma WHERE ma.state != 'off' \
         AND instr(',' || ma.powers || ',', ',others,') > 0 \
         AND ((ma.scope = 'project' AND ma.project_id = {s}.project_id) \
           OR (ma.scope = 'workspace' AND ma.workspace_id = {p}.workspace_id AND {p}.archived_at IS NULL)) \
         ORDER BY ma.scope = 'workspace' LIMIT 1)"
    )
}

/// That session `s` is one people started, which an autopilot may manage:
/// neither an autopilot's own nor one it started, nor a review agent's or
/// one people archived.
pub fn peoples(s: &str) -> String {
    format!(
        "{s}.autopilot_role IS NULL AND {s}.archived = 0 \
         AND NOT EXISTS (SELECT 1 FROM reviews rv WHERE rv.session_id = {s}.id)"
    )
}

/// That session `s` (in project `p`) is one people started that the
/// autopilot whose home is bound at `home` (`?1`) manages.
fn managed_by(s: &str, p: &str, home: &str) -> String {
    format!(
        "{} AND COALESCE({}, '') = {home}",
        peoples(s),
        manager_of(s, p)
    )
}

/// Where the autopilot's places are, for sessions `s` in projects `p`: its
/// project, or its workspace's projects that aren't archived. Pushes what
/// it binds onto `params`, its home first, and returns the condition and
/// where its home is bound (`?1`).
fn place_where(row: &AutopilotRow, params: &mut Vec<crate::db::Val>) -> (String, String) {
    params.push(s(&row.project_id));
    let home = format!("?{}", params.len());
    let place = match row.scope() {
        AutopilotScope::Project => format!("s.project_id = {home}"),
        AutopilotScope::Workspace => {
            params.push(s(&row.workspace_id));
            format!(
                "p.workspace_id = ?{} AND p.archived_at IS NULL",
                params.len()
            )
        }
    };
    (place, home)
}

/// Whether the autopilot manages the sessions people start in its places
/// ([`AutopilotPower::Others`]).
fn manages(row: &AutopilotRow) -> bool {
    row.powers().contains(&AutopilotPower::Others)
}

/// Where [`OTHERS_SELECT`]'s sessions are: in the autopilot's places (its
/// project, or its workspace's projects that aren't archived), people's
/// own, but for those it manages, which it reads as its own
/// ([`managed`]). Pushes what it binds onto `params`.
fn others_where(row: &AutopilotRow, params: &mut Vec<crate::db::Val>) -> String {
    let (place, home) = place_where(row, params);
    let unmanaged = if manages(row) {
        format!(" AND NOT ({})", managed_by("s", "p", &home))
    } else {
        String::new()
    };
    format!(
        "{place} AND s.archived = 0 AND (s.autopilot_role IS NULL OR (s.autopilot_role = 'crew' \
         AND s.autopilot_id != {home})) AND NOT EXISTS (SELECT 1 FROM reviews rv WHERE rv.session_id = s.id){unmanaged}"
    )
}

/// The sessions people started in its places that the autopilot manages
/// ([`AutopilotPower::Others`]), for its brief, as its own are listed:
/// those at work or waiting for a message, those that rest with a pull
/// request open, and those that changed in the last two days, the latest
/// first. None without the power.
pub async fn managed(db: &D1Database, row: &AutopilotRow, now: i64) -> AppResult<Vec<CrewRow>> {
    if !manages(row) {
        return Ok(Vec::new());
    }
    let mut params = Vec::new();
    let (place, home) = place_where(row, &mut params);
    params.push(n(now - 2 * 86_400_000));
    q(
        db,
        &format!(
            "{MANAGED_SELECT} WHERE {place} AND {} AND (s.status IN \
             ('queued','provisioning','preparing','running','idle','paused','stopping') OR s.updated_at > ?{} \
             OR {PULL_OPEN}) ORDER BY COALESCE(s.last_activity_at, s.updated_at) DESC LIMIT 15",
            managed_by("s", "p", &home),
            params.len()
        ),
        &params,
    )?
    .all()
    .await
}

/// The autopilot that manages session `id` (its home project's id), if
/// any: a session people started, in the places of an autopilot with
/// [`AutopilotPower::Others`] ([`manager_of`]).
pub async fn manager(db: &D1Database, id: &str) -> AppResult<Option<String>> {
    #[derive(Deserialize)]
    struct Found {
        manager: Option<String>,
    }
    let found: Option<Found> = q(
        db,
        &format!(
            "SELECT {} AS manager FROM sessions s JOIN projects p ON p.id = s.project_id WHERE s.id = ?1 AND {}",
            manager_of("s", "p"),
            peoples("s")
        ),
        &[s(id)],
    )?
    .first()
    .await?;
    Ok(found.and_then(|f| f.manager))
}

/// Whether session `id` is one a question of autopilot `row` may be about:
/// in its places (its project, or for a workspace's autopilot the
/// workspace's projects), and not a review agent's, which takes no
/// messages.
pub async fn askable(db: &D1Database, row: &AutopilotRow, id: &str) -> AppResult<bool> {
    let (place, at) = match row.scope() {
        AutopilotScope::Project => ("s.project_id = ?2", &row.project_id),
        AutopilotScope::Workspace => (
            "p.workspace_id = ?2 AND p.archived_at IS NULL",
            &row.workspace_id,
        ),
    };
    let found: Option<crate::db::Count> = q(
        db,
        &format!(
            "SELECT COUNT(*) AS n FROM sessions s JOIN projects p ON p.id = s.project_id WHERE s.id = ?1 AND {place} \
             AND NOT EXISTS (SELECT 1 FROM reviews rv WHERE rv.session_id = s.id)"
        ),
        &[s(id), s(at)],
    )?
    .first()
    .await?;
    Ok(found.is_some_and(|c| c.n > 0))
}

/// The sessions people started in its places that work now, or rest with
/// a pull request still open, the latest first: what its brief lists, as
/// it looks after their pull requests too.
pub async fn others(db: &D1Database, row: &AutopilotRow) -> AppResult<Vec<CrewRow>> {
    let mut params = Vec::new();
    let place = others_where(row, &mut params);
    q(
        db,
        &format!(
            "{OTHERS_SELECT} WHERE {place} AND (s.status IN ('queued','provisioning','preparing','running','paused','stopping') \
             OR (s.status IN ('idle','stopped','failed') AND {PULL_OPEN})) \
             ORDER BY COALESCE(s.last_activity_at, s.updated_at) DESC LIMIT 15"
        ),
        &params,
    )?
    .all()
    .await
}

impl CrewRow {
    pub fn status(&self) -> SessionStatus {
        SessionStatus::parse(&self.status).unwrap_or(SessionStatus::Failed)
    }

    pub fn question_text(&self) -> Option<String> {
        self.question
            .as_deref()
            .and_then(|q| serde_json::from_str::<fctl_proto::session::SessionQuestion>(q).ok())
            .map(|q| q.text)
    }

    pub fn pull_requests(&self) -> Vec<fctl_proto::session::PullRequestRef> {
        self.pull_requests
            .as_deref()
            .and_then(|p| serde_json::from_str(p).ok())
            .unwrap_or_default()
    }

    /// When its agent last worked, or else when it last changed.
    pub fn at(&self) -> i64 {
        self.last_activity_at
            .or(self.updated_at)
            .unwrap_or(self.created_at)
    }

    /// Its pull requests still open, with their checks.
    pub fn open_pulls(&self) -> Vec<String> {
        self.pull_requests()
            .iter()
            .filter_map(ap::open_pull)
            .collect()
    }

    pub fn session_ref(&self) -> SessionRef {
        SessionRef {
            id: SessionId(self.id.clone()),
            number: u32::try_from(self.number).unwrap_or(0),
            title: self.title.clone(),
        }
    }

    /// "#41 (open, checks running)", "#40 merged" ([`ap::pull_line`]).
    pub fn pr_lines(&self) -> Vec<String> {
        self.pull_requests().iter().map(ap::pull_line).collect()
    }
}

/// What is new for an autopilot since it last woke.
struct News {
    /// When it last woke.
    since: i64,
    notes: Vec<NoteRow>,
    direction: Option<(String, Option<String>)>,
    answers: Vec<AskRow>,
    crew: Vec<CrewRow>,
    /// Its other sessions that people wrote to since: they come with what
    /// wakes it, and wake it for nothing.
    heard: Vec<CrewRow>,
    /// The sessions people started that it manages
    /// ([`AutopilotPower::Others`]) that moved on since, as `crew` did.
    people: Vec<CrewRow>,
    /// People's sessions that ended a turn since, with a pull request
    /// open, which it doesn't manage: they come with what wakes it, and
    /// wake it for nothing.
    others: Vec<CrewRow>,
    /// Its sessions' merges whose checks on their base branch ended, which
    /// it hasn't heard of, and the ids of their rows
    /// (`crate::merge_checks::untold`).
    merge_checks: Vec<crate::merge_checks::Ended>,
    merge_check_ids: Vec<i64>,
}

impl News {
    async fn gather(db: &D1Database, row: &AutopilotRow, now: i64) -> AppResult<Self> {
        let notes: Vec<NoteRow> = q(
            db,
            "SELECT n.id, n.text, u.name AS author_name, n.created_at, n.seen_at FROM autopilot_notes n \
             LEFT JOIN users u ON u.id = n.author_id WHERE n.project_id = ? AND n.seen_at IS NULL ORDER BY n.created_at",
            &[s(&row.project_id)],
        )?
        .all()
        .await?;
        let answers: Vec<AskRow> = q(
            db,
            &format!(
                "{ASK_SELECT} WHERE k.project_id = ? AND k.status IN ('answered', 'declined') AND k.seen_at IS NULL \
                 ORDER BY k.answered_at"
            ),
            &[s(&row.project_id)],
        )?
        .all()
        .await?;
        // Its sessions that moved on since it last woke: those that wait,
        // ask, stopped or failed now.
        let since = row.woken_at.unwrap_or(row.created_at);
        let crew: Vec<CrewRow> = q(
            db,
            &format!(
                "{CREW_SELECT} WHERE s.autopilot_id = ? AND s.autopilot_role = 'crew' AND s.updated_at > ? \
                 AND s.status IN ('idle', 'stopped', 'failed') ORDER BY s.updated_at DESC LIMIT 10"
            ),
            &[s(&row.project_id), n(since)],
        )?
        .all()
        .await?;
        // Its others that people wrote to since (`ap::hear`), besides those
        // above, which say so themselves.
        let listed: Vec<&str> = crew.iter().map(|c| c.id.as_str()).collect();
        let heard: Vec<CrewRow> = q(
            db,
            &format!(
                "{CREW_SELECT} WHERE s.autopilot_id = ? AND s.autopilot_role = 'crew' \
                 AND json_extract(s.heard, '$[0].at') > ? AND s.id NOT IN (SELECT value FROM json_each(?)) \
                 ORDER BY json_extract(s.heard, '$[0].at') DESC LIMIT 10"
            ),
            &[
                s(&row.project_id),
                n(since),
                s(&serde_json::to_string(&listed)?),
            ],
        )?
        .all()
        .await?;
        // The sessions people started that it manages, that moved on as
        // its own did.
        let people: Vec<CrewRow> = if manages(row) {
            let mut params = Vec::new();
            let (place, home) = place_where(row, &mut params);
            params.push(n(since));
            q(
                db,
                &format!(
                    "{MANAGED_SELECT} WHERE {place} AND {} AND s.updated_at > ?{} \
                     AND s.status IN ('idle', 'stopped', 'failed') ORDER BY s.updated_at DESC LIMIT 10",
                    managed_by("s", "p", &home),
                    params.len()
                ),
                &params,
            )?
            .all()
            .await?
        } else {
            Vec::new()
        };
        let mut params = Vec::new();
        let place = others_where(row, &mut params);
        params.push(n(since));
        let others: Vec<CrewRow> = q(
            db,
            &format!(
                "{OTHERS_SELECT} WHERE {place} AND COALESCE(s.last_activity_at, s.updated_at) > ?{} \
                 AND s.status IN ('idle', 'stopped') AND s.question IS NULL AND {PULL_OPEN} \
                 ORDER BY COALESCE(s.last_activity_at, s.updated_at) DESC LIMIT 10",
                params.len()
            ),
            &params,
        )?
        .all()
        .await?;
        let _ = now;
        let (merge_checks, merge_check_ids) =
            crate::merge_checks::untold(db, &row.project_id).await?;
        Ok(Self {
            since,
            notes,
            direction: row
                .direction_new
                .then(|| (row.direction.clone(), row.direction_by_name.clone())),
            answers,
            crew,
            heard,
            people,
            others,
            merge_checks,
            merge_check_ids,
        })
    }

    fn is_empty(&self) -> bool {
        self.notes.is_empty()
            && self.direction.is_none()
            && self.answers.is_empty()
            && self.crew.is_empty()
            && self.people.is_empty()
            && self.merge_checks.is_empty()
    }

    fn wake(&self, reasons: &[AutopilotWakeReason]) -> AutopilotWake {
        AutopilotWake {
            reasons: reasons.to_vec(),
            notes: u32::try_from(self.notes.len()).unwrap_or(0),
            answers: u32::try_from(self.answers.len()).unwrap_or(0),
            crew: self.crew.iter().map(CrewRow::session_ref).collect(),
            direction: self.direction.is_some(),
            merge_checks: u32::try_from(self.merge_checks.len()).unwrap_or(0),
            others: self.people.iter().map(CrewRow::session_ref).collect(),
        }
    }

    fn message(
        &self,
        reasons: &[AutopilotWakeReason],
        handoff: Option<(u64, u32)>,
        now: i64,
    ) -> String {
        let notes: Vec<ap::NoteView> = self
            .notes
            .iter()
            .map(|n| ap::NoteView {
                text: &n.text,
                author: n.author_name.as_deref().unwrap_or("Someone"),
                at: n.created_at,
                new: n.seen_at.is_none(),
            })
            .collect();
        let options: Vec<Vec<String>> = self.answers.iter().map(AskRow::options).collect();
        let answers: Vec<ap::AskView> = self
            .answers
            .iter()
            .zip(options.iter())
            .map(|(a, options)| ask_view(a, options))
            .collect();
        // Those that moved on, then those people wrote to, with what they
        // wrote since it last woke.
        let rows: Vec<&CrewRow> = self.crew.iter().chain(&self.heard).collect();
        let questions: Vec<Option<String>> = rows.iter().map(|c| c.question_text()).collect();
        let crew: Vec<ap::CrewView> = rows
            .iter()
            .zip(questions.iter())
            .map(|(c, q)| {
                let mut v = crew_view(c);
                v.question = q.as_deref();
                v.heard = ap::heard_since(&c.heard, self.since);
                v
            })
            .collect();
        let people_questions: Vec<Option<String>> =
            self.people.iter().map(CrewRow::question_text).collect();
        let people: Vec<ap::CrewView> = self
            .people
            .iter()
            .zip(people_questions.iter())
            .map(|(c, q)| {
                let mut v = managed_view(c);
                v.question = q.as_deref();
                v.heard = ap::heard_since(&c.heard, self.since);
                v
            })
            .collect();
        let others: Vec<ap::OtherView> = self.others.iter().map(|o| other_view(o, None)).collect();
        let failing: Vec<Vec<String>> = self
            .merge_checks
            .iter()
            .map(crate::merge_checks::Ended::failing)
            .collect();
        let merge_checks: Vec<fctl_domain::merge_checks::View> = self
            .merge_checks
            .iter()
            .zip(failing.iter())
            .filter_map(|(m, failing)| m.view(failing))
            .collect();
        ap::wake_message(&ap::News {
            reasons: reasons.to_vec(),
            notes,
            direction: self
                .direction
                .as_ref()
                .map(|(d, by)| (d.as_str(), by.as_deref())),
            answers,
            crew,
            people,
            others,
            merge_checks,
            handoff,
            now,
        })
    }

    /// It has heard of these now: what it was told, and no more, as people
    /// may have written meanwhile.
    async fn mark_seen(&self, db: &D1Database, row: &AutopilotRow, now: i64) -> AppResult<()> {
        let notes: Vec<String> = self.notes.iter().map(|n| n.id.clone()).collect();
        let answers: Vec<String> = self.answers.iter().map(|a| a.id.clone()).collect();
        mark_seen(db, &row.project_id, &notes, &answers, now).await?;
        crate::merge_checks::told(db, &self.merge_check_ids, now).await
    }
}

/// Marks what people told it seen once it heard of them: the notes
/// `notes`, and the answers to its asks `asks`.
pub async fn mark_seen(
    db: &D1Database,
    project_id: &str,
    notes: &[String],
    asks: &[String],
    now: i64,
) -> AppResult<()> {
    if !notes.is_empty() {
        q(
            db,
            "UPDATE autopilot_notes SET seen_at = ? WHERE project_id = ? AND seen_at IS NULL \
             AND id IN (SELECT value FROM json_each(?))",
            &[n(now), s(project_id), s(&serde_json::to_string(notes)?)],
        )?
        .run()
        .await?;
    }
    if !asks.is_empty() {
        q(
            db,
            "UPDATE autopilot_asks SET seen_at = ? WHERE project_id = ? AND seen_at IS NULL AND status != 'open' \
             AND id IN (SELECT value FROM json_each(?))",
            &[n(now), s(project_id), s(&serde_json::to_string(asks)?)],
        )?
        .run()
        .await?;
    }
    Ok(())
}

pub fn ask_view<'a>(a: &'a AskRow, options: &'a [String]) -> ap::AskView<'a> {
    ap::AskView {
        id: &a.id,
        kind: a.kind(),
        text: &a.text,
        options,
        secret: a.secret_name.as_deref().map(|name| {
            (
                name,
                a.secret_project_slug.as_deref().unwrap_or("its project"),
            )
        }),
        status: a.status(),
        answer: a.answer.as_deref(),
        by: a.answered_by_name.as_deref(),
        at: a.answered_at.unwrap_or(a.created_at),
        new: a.seen_at.is_none(),
        heard: false,
        about: a
            .about()
            .map(|x| format!("{}#{}", x.project_slug, x.number)),
        files: a.files().into_iter().map(|f| f.name).collect(),
        kept: a.kept(),
        kept_in: a.kept_in(),
    }
}

/// One of its sessions, for what fctl tells it, with all that people
/// wrote to it that its row keeps.
pub fn crew_view(c: &CrewRow) -> ap::CrewView<'_> {
    ap::CrewView {
        reference: format!("{}#{}", c.project_slug, c.number),
        title: &c.title,
        by: None,
        status: c.status(),
        status_reason: c.status_reason.as_deref(),
        question: None,
        pull_requests: c.pr_lines(),
        said: c.said.as_deref(),
        silence: c.silence.as_ref(),
        heard: &c.heard,
    }
}

/// One of the sessions people started that it manages, read with
/// [`MANAGED_SELECT`], for what fctl tells it: as one of its own, with who
/// started it.
pub fn managed_view(c: &CrewRow) -> ap::CrewView<'_> {
    ap::CrewView {
        by: Some(c.creator_name.as_deref().unwrap_or("Someone")),
        ..crew_view(c)
    }
}

/// One of people's sessions, for what fctl tells it, with what its agent
/// asks (`question`, from [`CrewRow::question_text`]).
pub fn other_view<'a>(c: &'a CrewRow, question: Option<&'a str>) -> ap::OtherView<'a> {
    ap::OtherView {
        reference: format!("{}#{}", c.project_slug, c.number),
        title: &c.title,
        by: c.creator_name.as_deref().unwrap_or("Someone"),
        status: c.status(),
        question,
        pull_requests: c.open_pulls(),
        at: c.at(),
    }
}

// ───────────────────────────── its sessions ─────────────────────────────

/// What a session that moved means to its autopilot (from SessionObject):
/// its own session's turn ended (it checks in next at its time, or the
/// time it asked for) or failed (fctl tries again, sooner then every hour,
/// and never pauses it for that: [`retry`]); one of
/// those it started ended a turn, asks something, failed or stopped while
/// it waited for its background work (fctl wakes it soon: SessionObject
/// tells it of those alone, `ap::crew_wakes`).
pub async fn session_moved(
    env: &Env,
    autopilot: &str,
    role: AutopilotRole,
    session_id: &str,
    status: SessionStatus,
    reason: Option<&str>,
    now: i64,
) -> AppResult<()> {
    let db = env.d1("DB")?;
    match role {
        AutopilotRole::Crew => {
            if matches!(
                status,
                SessionStatus::Idle
                    | SessionStatus::Failed
                    | SessionStatus::Stopping
                    | SessionStatus::Stopped
            ) {
                nudge(
                    env,
                    &db,
                    autopilot,
                    AutopilotWakeReason::Crew,
                    now + ap::CREW_GATHER_MS,
                )
                .await?;
            }
        }
        AutopilotRole::Pilot => {
            let Some(row) = row(&db, autopilot).await? else {
                return Ok(());
            };
            // An earlier session of its own says nothing any more.
            if row.session_id.as_deref() != Some(session_id) || row.state() != AutopilotState::On {
                return Ok(());
            }
            match status {
                SessionStatus::Idle => {
                    // Its turn ended: its check-in counts from now, unless it
                    // asked for a time, or something waits to wake it; a
                    // fresh session people asked for takes over now.
                    q(
                        &db,
                        "UPDATE autopilots SET failures = 0, wake_at = CASE \
                           WHEN instr(',' || wake_reasons || ',', ',fresh,') > 0 THEN MIN(COALESCE(wake_at, ?2), ?2) \
                           WHEN wake_reasons != '' THEN wake_at \
                           WHEN asked_wake_at IS NOT NULL THEN asked_wake_at \
                           ELSE ?1 END, updated_at = ?2 WHERE project_id = ?3 AND state = 'on'",
                        &[
                            n(ap::next_check_in(now, row.check_in())),
                            n(now),
                            s(autopilot),
                        ],
                    )?
                    .run()
                    .await?;
                    ring(env).await;
                }
                // Stopped mid-turn by a person, or paused on a usage limit:
                // a fresh session people asked for needn't wait for its
                // check-in (one at its owner's limit waits for the reset, as
                // any wake does).
                SessionStatus::Stopped | SessionStatus::Paused
                    if row.reasons().contains(&AutopilotWakeReason::Fresh) =>
                {
                    nudge(env, &db, autopilot, AutopilotWakeReason::Fresh, now).await?;
                }
                SessionStatus::Failed => {
                    let failures = u32::try_from(row.failures + 1).unwrap_or(u32::MAX);
                    q(
                        &db,
                        "UPDATE autopilots SET failures = ?, updated_at = ? WHERE project_id = ?",
                        &[n(i64::from(failures)), n(now), s(autopilot)],
                    )?
                    .run()
                    .await?;
                    let why = reason.unwrap_or("it failed");
                    // However often its sessions failed: what fails them
                    // may mend by itself, and it carries on then.
                    let after = ap::retry_in(failures);
                    log(
                        &db,
                        autopilot,
                        Entry::new(
                            AutopilotEntryKind::Problem,
                            format!(
                                "The autopilot's session failed: {}. fctl tries again in {} minutes.",
                                why.trim().trim_end_matches('.'),
                                after / 60_000
                            ),
                        )
                        .about(Some(session_id)),
                        now,
                    )
                    .await;
                    retry(env, &db, autopilot, now + after).await?;
                    // Its sessions' failures notify nobody, but people hear
                    // that they keep failing, then again each day they do.
                    if ap::tells(failures) {
                        notify_people(
                            env,
                            &db,
                            &row,
                            fctl_domain::notify::Kind::AutopilotFailing,
                            &ap::failing(failures, why, false),
                            now,
                        )
                        .await;
                    }
                }
                _ => {}
            }
        }
        AutopilotRole::Other => {}
    }
    Ok(())
}

/// Its own session `session_id` was cut off: fctl stopped it as its runner
/// stayed away (`do_fleet`'s `expire_offline_runners`), in the middle of
/// its turn or before it took up a message. Nothing else may wake it
/// before its check-in, so it wakes now, and carries on in a fresh
/// session on a runner that can be reached (`ap::moves`).
pub async fn own_cut_off(env: &Env, autopilot: &str, session_id: &str, now: i64) -> AppResult<()> {
    let db = env.d1("DB")?;
    let woke = nudging(
        &db,
        autopilot,
        AutopilotWakeReason::Away,
        now,
        Some(("session_id = ?4", vec![s(session_id)])),
    )?
    .run()
    .await?;
    if woke > 0 {
        ring(env).await;
    }
    Ok(())
}

/// What a session people started that moved means to the autopilot that
/// manages it, if one does ([`manager`]; from SessionObject, which tells
/// it only of what would wake the autopilot for one of its own,
/// `ap::crew_wakes`): it ended a turn, asks something, failed or stopped,
/// and fctl wakes that autopilot soon, as for one of its own sessions.
pub async fn other_moved(
    env: &Env,
    session_id: &str,
    status: SessionStatus,
    now: i64,
) -> AppResult<()> {
    if !matches!(
        status,
        SessionStatus::Idle
            | SessionStatus::Failed
            | SessionStatus::Stopping
            | SessionStatus::Stopped
    ) {
        return Ok(());
    }
    let db = env.d1("DB")?;
    let Some(autopilot) = manager(&db, session_id).await? else {
        return Ok(());
    };
    nudge(
        env,
        &db,
        &autopilot,
        AutopilotWakeReason::Others,
        now + ap::CREW_GATHER_MS,
    )
    .await
}

/// Its sessions (`sessions`, unaliased) that work, or that a message sent
/// them will set working: one that rests says so only once the runner
/// reports, and its last message came after it last changed.
const CREW_WORKING: &str = "(status IN ('queued','provisioning','preparing','running','paused','stopping') \
     OR (status = 'idle' AND messaged_at IS NOT NULL AND messaged_at >= updated_at))";

/// Whether an autopilot may start another session now: fewer than its
/// people allow work at once, and fewer than [`ap::CREW_PER_HOUR`] started
/// in the last hour.
pub async fn crew_room(db: &D1Database, caller: &AutopilotCaller, now: i64) -> AppResult<()> {
    crew_room_for(db, caller, now, true, "start this one then").await
}

/// [`crew_room`], for a session of its own that a resume, or review
/// findings it passes on, set working again (`new` false): only the room
/// at once counts, as it starts nothing new. `then` says what to do once
/// there is room.
async fn crew_room_for(
    db: &D1Database,
    caller: &AutopilotCaller,
    now: i64,
    new: bool,
    then: &str,
) -> AppResult<()> {
    let Some(row) = row(db, &caller.project_id).await? else {
        return Err(forbidden("This autopilot is gone."));
    };
    #[derive(Deserialize)]
    struct Counts {
        #[serde(deserialize_with = "int", default)]
        working: i64,
        #[serde(deserialize_with = "int", default)]
        lately: i64,
    }
    let counts: Option<Counts> = q(
        db,
        &format!(
            "SELECT \
           (SELECT COUNT(*) FROM sessions WHERE autopilot_id = ?1 AND autopilot_role = 'crew' AND {CREW_WORKING}) AS working, \
           (SELECT COUNT(*) FROM sessions WHERE autopilot_id = ?1 AND autopilot_role = 'crew' AND created_at > ?2) AS lately"
        ),
        &[s(&caller.project_id), n(now - 3_600_000)],
    )?
    .first()
    .await?;
    let counts = counts.unwrap_or(Counts {
        working: 0,
        lately: 0,
    });
    if counts.working >= row.crew_max {
        return Err(AppError(ApiError::new(
            fctl_proto::ErrorCode::Conflict,
            format!(
                "{} of this autopilot's sessions work already, as many as its people allow at once (those queued, starting, working, paused on a usage limit or still stopping count, as does one just messaged; one waiting for its background work doesn't until its own turn starts): fctl wakes you when one ends its turn, so {then}, or stop one (fctl stop) to make room.",
                counts.working
            ),
        )));
    }
    if new && counts.lately >= i64::from(ap::CREW_PER_HOUR) {
        return Err(AppError(ApiError::new(
            fctl_proto::ErrorCode::RateLimited,
            format!(
                "This autopilot started {} sessions in the last hour, as many as an autopilot may: start the next later.",
                counts.lately
            ),
        )));
    }
    Ok(())
}

/// A session's task as its agent gets it when an autopilot starts it: the
/// task, then fctl's note of who started it and how to reach them.
pub async fn crew_prompt(
    db: &D1Database,
    caller: &AutopilotCaller,
    task: &str,
    owner_called: &str,
) -> AppResult<String> {
    let project = home_name(db, caller).await?;
    Ok(format!(
        "{}{}",
        task.trim_end(),
        ap::crew_note(
            &project,
            caller.scope,
            owner_called,
            caller.powers.contains(&AutopilotPower::Merge),
        )
    ))
}

/// The name of the autopilot's home project, as its sessions are told who
/// started them ("The autopilot of Spaghetti"): its slug once it is gone.
pub async fn home_name(db: &D1Database, caller: &AutopilotCaller) -> AppResult<String> {
    let name: Option<NameRow> = q(
        db,
        "SELECT name FROM projects WHERE id = ?",
        &[s(&caller.project_id)],
    )?
    .first()
    .await?;
    Ok(name.map_or_else(|| caller.project_slug.clone(), |n| n.name))
}

#[derive(Deserialize)]
struct NameRow {
    name: String,
}

// ───────────────────────────── its held messages ─────────────────────────────

/// A message fctl holds for one of its sessions (`autopilot_held`), with
/// that session as D1 has it now: its fields absent once it is gone.
#[derive(Deserialize)]
pub struct HeldRow {
    pub id: String,
    pub session_id: String,
    pub delivery_id: String,
    pub text: String,
    pub attachments: Option<String>,
    pub author_id: Option<String>,
    pub client_key: Option<String>,
    pub from_session_id: Option<String>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    pub project_slug: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub number: Option<i64>,
    pub title: Option<String>,
    pub status: Option<String>,
    /// It works, or a message sent it sets it working ([`CREW_WORKING`]).
    #[serde(deserialize_with = "int_bool", default)]
    pub working: bool,
}

impl HeldRow {
    pub fn attachments(&self) -> Vec<Attachment> {
        self.attachments
            .as_deref()
            .and_then(|a| serde_json::from_str(a).ok())
            .unwrap_or_default()
    }

    fn status(&self) -> Option<SessionStatus> {
        self.status.as_deref().and_then(SessionStatus::parse)
    }

    /// The session it goes to, as people name it: `shop#41`.
    pub fn reference(&self) -> String {
        format!(
            "{}#{}",
            self.project_slug.as_deref().unwrap_or_default(),
            self.number.unwrap_or_default()
        )
    }

    /// It as the API shows it, with `ahead` held messages before it.
    pub fn view(&self, ahead: usize) -> HeldMessage {
        HeldMessage {
            id: self.id.clone(),
            session: SessionRef {
                id: SessionId(self.session_id.clone()),
                number: self.number.and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
                title: self.title.clone().unwrap_or_default(),
            },
            project_slug: self.project_slug.clone().unwrap_or_default(),
            text: self.text.clone(),
            files: self.attachments().into_iter().map(|a| a.name).collect(),
            ahead: u32::try_from(ahead).unwrap_or(u32::MAX),
            created_at: self.created_at,
        }
    }
}

/// The messages fctl holds for an autopilot's sessions, in the order they
/// go out: the order it sent them.
pub async fn held(db: &D1Database, project_id: &str) -> AppResult<Vec<HeldRow>> {
    q(
        db,
        &format!(
            "SELECT h.id, h.session_id, h.delivery_id, h.text, h.attachments, h.author_id, h.client_key, \
             h.from_session_id, h.created_at, p.slug AS project_slug, s.number, s.title, s.status, \
             COALESCE((SELECT {CREW_WORKING} FROM sessions WHERE id = h.session_id), 0) AS working \
             FROM autopilot_held h LEFT JOIN sessions s ON s.id = h.session_id \
             LEFT JOIN projects p ON p.id = s.project_id \
             WHERE h.project_id = ? ORDER BY h.created_at, h.id LIMIT {}",
            ap::MAX_HELD * 2
        ),
        &[s(project_id)],
    )?
    .all()
    .await
}

/// How many of its sessions work now, or are set working by a message
/// sent them ([`CREW_WORKING`]).
async fn crew_working(db: &D1Database, project_id: &str) -> AppResult<i64> {
    let c: Option<crate::db::Count> = q(
        db,
        &format!(
            "SELECT COUNT(*) AS n FROM sessions WHERE autopilot_id = ? AND autopilot_role = 'crew' \
             AND {CREW_WORKING}"
        ),
        &[s(project_id)],
    )?
    .first()
    .await?;
    Ok(c.map_or(0, |c| c.n))
}

/// The message fctl holds already for `session_id` under `key`, with how
/// many go before it: a retry of the same request, which finds it rather
/// than hold it twice. The sender chooses the key (`fctl send --key`), so
/// the same key to another session is a message of its own.
fn held_already<'a>(
    queue: &'a [HeldRow],
    session_id: &str,
    key: Option<&str>,
) -> Option<(usize, &'a HeldRow)> {
    let key = key?;
    queue
        .iter()
        .enumerate()
        .find(|(_, h)| h.session_id == session_id && h.client_key.as_deref() == Some(key))
}

/// An autopilot's message to session `session_id` of its own (`fctl
/// send`), checked, with its files claimed: `None` when it goes now as any
/// message does. Otherwise fctl holds it for room under the autopilot's
/// limit ([`ap::waits_for_room`]): the answer says so, with how many go
/// before it, unless it went out at once, after those held for its session
/// ([`release`]). A retry of a request it holds (`client_key`) finds it.
pub async fn hold(
    ctx: &Ctx,
    caller: &AutopilotCaller,
    session_id: &str,
    text: &str,
    attachments: &[Attachment],
    client_key: Option<&str>,
) -> AppResult<Option<SendMessageResponse>> {
    let db = &ctx.db;
    let queue = held(db, &caller.project_id).await?;
    if let Some((ahead, h)) = held_already(&queue, session_id, client_key) {
        return Ok(Some(SendMessageResponse {
            delivery_id: DeliveryId(h.delivery_id.clone()),
            held: Some(h.view(ahead)),
            woke_autopilot: false,
            not_woken: None,
        }));
    }
    let Some(row) = row(db, &caller.project_id).await? else {
        return Ok(None);
    };
    if waits(db, &row, &queue, session_id).await? != Some(true) {
        return Ok(None);
    }
    if queue.len() >= ap::MAX_HELD {
        // Its files were claimed for the session: they wait for another
        // message, or go a day later.
        unsend_files(&ctx.env, db, session_id, attachments).await;
        return Err(AppError(ApiError::new(
            fctl_proto::ErrorCode::Conflict,
            format!(
                "fctl holds {} of this autopilot's messages for room already, as many as it holds: they go out as its sessions end their turns, stop or fail. Take back those it no longer needs (fctl autopilot held --take-back <id>), or send this one later.",
                queue.len()
            ),
        )));
    }
    let id = fctl_domain::ids::new_id("aph", ctx.now);
    let delivery_id = fctl_domain::ids::delivery_id(ctx.now);
    let files = if attachments.is_empty() {
        None
    } else {
        Some(serde_json::to_string(attachments)?)
    };
    q(
        db,
        "INSERT INTO autopilot_held (id, project_id, session_id, delivery_id, text, attachments, author_id, \
         client_key, from_session_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            s(&id),
            s(&caller.project_id),
            s(session_id),
            s(delivery_id.as_str()),
            s(text),
            os(files.as_deref()),
            os(ctx.auth.as_ref().map(|a| a.user.id.as_str())),
            os(client_key),
            s(&caller.session_id),
            n(ctx.now),
        ],
    )?
    .run()
    .await?;
    // Those held before it may go now, and it with them: one held for a
    // session that works, say, which a move of that session's should have
    // sent.
    match release(&ctx.env, db, &caller.project_id, ctx.now).await {
        Ok(sent) if sent.contains(&id) => {
            return Ok(Some(SendMessageResponse {
                delivery_id,
                held: None,
                woke_autopilot: false,
                not_woken: None,
            }));
        }
        Ok(_) => {}
        Err(e) => worker::console_error!(
            "autopilot {}: sending its held messages: {}",
            caller.project_id,
            e.0.message
        ),
    }
    let queue = held(db, &caller.project_id).await?;
    let held = queue
        .iter()
        .enumerate()
        .find(|(_, h)| h.id == id)
        .map(|(ahead, h)| h.view(ahead));
    Ok(Some(SendMessageResponse {
        delivery_id,
        held,
        woke_autopilot: false,
        not_woken: None,
    }))
}

/// Whether a message of the autopilot `row`'s to its session `session_id`
/// waits for room now, behind those it holds already (`queue`, as [`held`]
/// has them) ([`ap::waits_for_room`]); `None` when that isn't one of its
/// sessions, which `gate` lets it message no more than people's.
async fn waits(
    db: &D1Database,
    row: &AutopilotRow,
    queue: &[HeldRow],
    session_id: &str,
) -> AppResult<Option<bool>> {
    #[derive(Deserialize)]
    struct Target {
        #[serde(deserialize_with = "int_bool")]
        working: bool,
    }
    let target: Option<Target> = q(
        db,
        &format!(
            "SELECT {CREW_WORKING} AS working FROM sessions WHERE id = ? AND autopilot_id = ? \
             AND autopilot_role = 'crew'"
        ),
        &[s(session_id), s(&row.project_id)],
    )?
    .first()
    .await?;
    let Some(target) = target else {
        return Ok(None);
    };
    let room = crew_working(db, &row.project_id).await? < row.crew_max;
    let held_for_it = queue.iter().any(|h| h.session_id == session_id);
    Ok(Some(ap::waits_for_room(
        target.working,
        room,
        !queue.is_empty(),
        held_for_it,
    )))
}

/// What becomes now of each message fctl holds for the autopilot `row`'s
/// sessions (`queue`, as [`held`] has them) ([`ap::releases`]).
async fn fates(
    db: &D1Database,
    row: &AutopilotRow,
    queue: &[HeldRow],
) -> AppResult<Vec<ap::Release>> {
    let working = crew_working(db, &row.project_id).await?;
    let room = u32::try_from((row.crew_max - working).max(0)).unwrap_or(0);
    let weighed: Vec<ap::HeldFor> = queue
        .iter()
        .map(|h| ap::HeldFor {
            session: &h.session_id,
            status: h.status(),
            working: h.working,
        })
        .collect();
    Ok(ap::releases(&weighed, room))
}

/// Sends the messages fctl holds for an autopilot's sessions that may go
/// now ([`ap::releases`]), in the order it sent them, while it is on: to
/// its sessions that work, and while fewer work than its people allow, to
/// those that rest. Those that never can go (their session failed or is
/// gone) it drops, saying so in its log. One whose sending failed waits
/// for the next try, and those held for its session after it with it.
/// Returns the ids of those it sent. SessionObject calls it as one of its
/// sessions ends its turn, stops, fails or starts working again; its wakes
/// and its messages call it too.
pub async fn release(
    env: &Env,
    db: &D1Database,
    project_id: &str,
    now: i64,
) -> AppResult<Vec<String>> {
    let queue = held(db, project_id).await?;
    if queue.is_empty() {
        return Ok(Vec::new());
    }
    let Some(row) = row(db, project_id)
        .await?
        .filter(|r| r.state() == AutopilotState::On)
    else {
        return Ok(Vec::new());
    };
    let mut sent = Vec::new();
    // Sessions a message failed to reach in this pass: those held for them
    // after it wait for the next, so that they arrive in order.
    let mut stuck: Vec<&str> = Vec::new();
    for (h, fate) in queue.iter().zip(fates(db, &row, &queue).await?) {
        let failed = match fate {
            ap::Release::Wait => None,
            ap::Release::Send if stuck.contains(&h.session_id.as_str()) => None,
            ap::Release::Drop => drop_held(env, db, &row, h, now).await.err(),
            ap::Release::Send => match send_held(env, db, &row, h, now).await {
                Ok(Claim::Ours) => {
                    sent.push(h.id.clone());
                    None
                }
                // Taken back: those after it to its session go on.
                Ok(Claim::Gone) => None,
                // Another pass sends it: those after it to its session wait
                // for that.
                Ok(Claim::Theirs) => {
                    stuck.push(&h.session_id);
                    None
                }
                // It failed meanwhile, as D1 didn't say yet.
                Err(e) if e.0.code == fctl_proto::ErrorCode::Conflict => {
                    drop_held(env, db, &row, h, now).await.err()
                }
                Err(e) => {
                    stuck.push(&h.session_id);
                    Some(e)
                }
            },
        };
        // The others go on: the next pass tries this one again.
        if let Some(e) = failed {
            worker::console_error!(
                "autopilot {project_id}: its held message {}: {}",
                h.id,
                e.0.message
            );
        }
    }
    Ok(sent)
}

/// Sends a held message once this pass claimed it ([`claim`]: otherwise
/// it was taken back, or another pass sends it, which it says), as the
/// delivery the API answered with, from the autopilot as the person it
/// acted as (or its owner now, once their account is gone), with the
/// idempotency key of the request that sent it, or one of its own: a pass
/// that took over a dead one's claim delivers it once. Then it is no longer
/// held, and its log says it went; should sending fail, it waits for the
/// next pass.
async fn send_held(
    env: &Env,
    db: &D1Database,
    row: &AutopilotRow,
    h: &HeldRow,
    now: i64,
) -> AppResult<Claim> {
    let claim = claim(db, &h.id, now).await?;
    if claim != Claim::Ours {
        return Ok(claim);
    }
    let sent = deliver_held(env, db, row, h).await;
    if let Err(e) = sent {
        // The next pass tries again.
        q(
            db,
            "UPDATE autopilot_held SET sending_at = NULL WHERE id = ?",
            &[s(&h.id)],
        )?
        .run()
        .await?;
        return Err(e);
    }
    q(db, "DELETE FROM autopilot_held WHERE id = ?", &[s(&h.id)])?
        .run()
        .await?;
    held_logged(
        env,
        db,
        row,
        h,
        ap::HELD_SENT_LINE,
        Some(&h.session_id),
        now,
    )
    .await;
    Ok(Claim::Ours)
}

/// Whose a held message is to send ([`claim`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Claim {
    /// This pass's.
    Ours,
    /// Nobody's: it was taken back, or went.
    Gone,
    /// Another pass's, which sends it now.
    Theirs,
}

/// How long a pass's claim on a held message holds ([`claim`]): one older
/// is a pass that died before it sent it or let it go.
const SENDING_FOR_MS: i64 = 60_000;

/// Claims held message `id` for this pass to send at `now`, unless it is
/// gone or another pass has. Once claimed, it can't be taken back
/// ([`unhold`]).
async fn claim(db: &D1Database, id: &str, now: i64) -> AppResult<Claim> {
    let claimed = q(
        db,
        "UPDATE autopilot_held SET sending_at = ?1 WHERE id = ?2 \
         AND (sending_at IS NULL OR sending_at < ?3)",
        &[n(now), s(id), n(now - SENDING_FOR_MS)],
    )?
    .run()
    .await?;
    if claimed > 0 {
        return Ok(Claim::Ours);
    }
    let left: Option<crate::db::Count> = q(
        db,
        "SELECT COUNT(*) AS n FROM autopilot_held WHERE id = ?",
        &[s(id)],
    )?
    .first()
    .await?;
    Ok(if left.is_some_and(|c| c.n > 0) {
        Claim::Theirs
    } else {
        Claim::Gone
    })
}

/// Delivers a held message ([`send_held`]).
async fn deliver_held(
    env: &Env,
    db: &D1Database,
    row: &AutopilotRow,
    h: &HeldRow,
) -> AppResult<()> {
    let mut author: Option<UserRow> = None;
    for id in [h.author_id.as_deref(), row.owner_id.as_deref()]
        .into_iter()
        .flatten()
    {
        author = q(
            db,
            &format!("SELECT {} FROM users u WHERE u.id = ?", user_columns("u")),
            &[s(id)],
        )?
        .first()
        .await?;
        if author.is_some() {
            break;
        }
    }
    let Some(author) = author else {
        return Err(crate::error::internal(
            "the account it was sent as is gone, and so is its owner's",
        ));
    };
    let project_slug = slug_of(db, &row.project_id).await.unwrap_or_default();
    let key = h
        .client_key
        .clone()
        .unwrap_or_else(|| format!("{}:{}", author.id, h.id));
    crate::api::sessions::deliver_as(
        env,
        &h.session_id,
        DeliveryId(h.delivery_id.clone()),
        h.text.clone(),
        &author,
        MessageSource::Api,
        Some(key),
        h.attachments(),
        Some(fctl_proto::autopilot::AutopilotAuthor {
            project_id: ProjectId(row.project_id.clone()),
            project_slug,
        }),
    )
    .await?;
    Ok(())
}

/// Drops a held message that never can go, saying so in its log.
async fn drop_held(
    env: &Env,
    db: &D1Database,
    row: &AutopilotRow,
    h: &HeldRow,
    now: i64,
) -> AppResult<()> {
    q(db, "DELETE FROM autopilot_held WHERE id = ?", &[s(&h.id)])?
        .run()
        .await?;
    let gone = h.status.is_none();
    if !gone {
        unsend_files(env, db, &h.session_id, &h.attachments()).await;
    }
    let session = (!gone).then_some(h.session_id.as_str());
    held_logged(env, db, row, h, ap::held_dropped_line(gone), session, now).await;
    Ok(())
}

/// Hands the files of a held message that won't go back as unsent
/// uploads, which are deleted a day later: they were claimed for its
/// session as it was held, and would otherwise stay listed among the
/// session's files though its agent never got them. A failure is logged.
async fn unsend_files(env: &Env, db: &D1Database, session_id: &str, files: &[Attachment]) {
    if files.is_empty() {
        return;
    }
    #[derive(Deserialize)]
    struct Found {
        project_id: String,
    }
    let found: AppResult<Option<Found>> = async {
        q(
            db,
            "SELECT project_id FROM sessions WHERE id = ?",
            &[s(session_id)],
        )?
        .first()
        .await
    }
    .await;
    let ids: Vec<fctl_proto::AttachmentId> = files.iter().map(|f| f.id.clone()).collect();
    let done = match found {
        // A session that is gone took its files with it.
        Ok(None) => Ok(()),
        Ok(Some(f)) => {
            crate::internal::unclaim_files(env, &f.project_id, &SessionId(session_id.into()), &ids)
                .await
        }
        Err(e) => Err(e),
    };
    if let Err(e) = done {
        worker::console_error!(
            "handing back the files of a message held for {session_id}: {}",
            e.0.message
        );
    }
}

/// The files of the messages fctl holds for session `session_id` now: its
/// agent hasn't got them yet.
pub async fn held_files(db: &D1Database, session_id: &str) -> AppResult<Vec<String>> {
    #[derive(Deserialize)]
    struct Held {
        attachments: Option<String>,
    }
    let rows: Vec<Held> = q(
        db,
        "SELECT attachments FROM autopilot_held WHERE session_id = ? AND attachments IS NOT NULL",
        &[s(session_id)],
    )?
    .all()
    .await?;
    Ok(rows
        .iter()
        .filter_map(|r| r.attachments.as_deref())
        .filter_map(|a| serde_json::from_str::<Vec<Attachment>>(a).ok())
        .flatten()
        .map(|a| a.id.0)
        .collect())
}

/// Drops every message fctl holds for the autopilot of `project_id`, as it
/// goes off, handing their files back.
pub async fn drop_all_held(env: &Env, db: &D1Database, project_id: &str) -> AppResult<()> {
    let dropped = held(db, project_id).await?;
    q(
        db,
        "DELETE FROM autopilot_held WHERE project_id = ?",
        &[s(project_id)],
    )?
    .run()
    .await?;
    for h in &dropped {
        unsend_files(env, db, &h.session_id, &h.attachments()).await;
    }
    Ok(())
}

/// Says in its log, and in its own session's transcript, what became of a
/// held message.
async fn held_logged(
    env: &Env,
    db: &D1Database,
    row: &AutopilotRow,
    h: &HeldRow,
    text: &str,
    session: Option<&str>,
    now: i64,
) {
    if let Some(pilot) = row.session_id.as_deref() {
        transcript(
            env,
            db,
            pilot,
            AutopilotEntryKind::Steered,
            text,
            session,
            None,
        )
        .await;
    }
    let mut entry = Entry::new(AutopilotEntryKind::Steered, text).about(session);
    entry.from = h.from_session_id.as_deref();
    log(db, &row.project_id, entry, now).await;
}

/// Takes back a message fctl holds for one of its sessions, `by` the person
/// who does (`None`: the autopilot): `false` when none is held by that id.
pub async fn take_back(
    env: &Env,
    db: &D1Database,
    row: &AutopilotRow,
    id: &str,
    by: Option<&str>,
    now: i64,
) -> AppResult<Unheld> {
    let Some(h) = held(db, &row.project_id)
        .await?
        .into_iter()
        .find(|h| h.id == id)
    else {
        return Ok(Unheld::Gone);
    };
    let unheld = unhold(db, &row.project_id, id, now).await?;
    if unheld != Unheld::Taken {
        return Ok(unheld);
    }
    unsend_files(env, db, &h.session_id, &h.attachments()).await;
    let session = h.status.is_some().then_some(h.session_id.as_str());
    match by {
        Some(person) => {
            let text = format!("{} {}", ap::WHO, ap::HELD_TAKEN_BACK_LINE.to_lowercase());
            log(
                db,
                &row.project_id,
                Entry::new(AutopilotEntryKind::Steered, text)
                    .about(session)
                    .by(person),
                now,
            )
            .await;
        }
        None => held_logged(env, db, row, &h, ap::HELD_TAKEN_BACK_LINE, session, now).await,
    }
    Ok(Unheld::Taken)
}

/// What became of taking a held message back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unheld {
    Taken,
    /// None is held by that id: it went, or was taken back already.
    Gone,
    /// A pass claimed it, and sends it now ([`claim`]).
    Going,
}

/// Takes the autopilot of `project_id`'s held message `id` back at `now`,
/// unless a pass claimed it to send it.
async fn unhold(db: &D1Database, project_id: &str, id: &str, now: i64) -> AppResult<Unheld> {
    let gone = q(
        db,
        "DELETE FROM autopilot_held WHERE id = ?1 AND project_id = ?2 \
         AND (sending_at IS NULL OR sending_at < ?3)",
        &[s(id), s(project_id), n(now - SENDING_FOR_MS)],
    )?
    .run()
    .await?;
    if gone > 0 {
        return Ok(Unheld::Taken);
    }
    let left: Option<crate::db::Count> = q(
        db,
        "SELECT COUNT(*) AS n FROM autopilot_held WHERE id = ? AND project_id = ?",
        &[s(id), s(project_id)],
    )?
    .first()
    .await?;
    Ok(if left.is_some_and(|c| c.n > 0) {
        Unheld::Going
    } else {
        Unheld::Gone
    })
}

// ───────────────────────────── requests from its sandbox ─────────────────────────────

/// The autopilot whose own session `session_id` is now.
pub async fn by_pilot(db: &D1Database, session_id: &str) -> AppResult<Option<AutopilotRow>> {
    q(
        db,
        &format!("{AUTOPILOT_SELECT} WHERE a.session_id = ?"),
        &[s(session_id)],
    )?
    .first()
    .await
}

/// Whether `session_id`, a session of the autopilot of `autopilot_id`'s
/// own, is an earlier one: the autopilot works in another now, or in none
/// yet after people put it on again.
pub async fn superseded(db: &D1Database, autopilot_id: &str, session_id: &str) -> AppResult<bool> {
    let row: Option<Value> = q(
        db,
        "SELECT 1 AS earlier FROM autopilots WHERE project_id = ? AND session_id IS NOT ?",
        &[s(autopilot_id), s(session_id)],
    )?
    .first()
    .await?;
    Ok(row.is_some())
}

/// An autopilot's request from its own session, checked, and who it acts
/// as for it.
struct Relayed {
    row: AutopilotRow,
    /// Upper case.
    method: String,
    worker_method: worker::Method,
    /// Its owner, held to what the autopilot may do.
    authed: Authed,
    /// The path without its query.
    route_path: String,
    /// What follows `/api/v1/` in it.
    segs: Vec<String>,
}

/// Checks a request from the autopilot whose own session `session_id` is
/// now: it is on, the method and path are the API's, and its owner may
/// still run it.
async fn relayed(ctx: &Ctx, session_id: &str, method: &str, path: &str) -> AppResult<Relayed> {
    let refuse = |m: &str| Err(forbidden(m));
    let Some(row) = by_pilot(&ctx.db, session_id).await? else {
        return refuse(
            "Only an autopilot's own session reaches the API from its sandbox: this one isn't, or isn't its current one any more.",
        );
    };
    match row.state() {
        AutopilotState::On => {}
        AutopilotState::Paused => {
            // It may still say what it did, and when to wake: once resumed.
            return refuse("This autopilot is paused: it acts again once someone resumes it.");
        }
        AutopilotState::Off => return refuse("This project is no longer on autopilot."),
    }
    let method = method.to_ascii_uppercase();
    let worker_method = match method.as_str() {
        "GET" => worker::Method::Get,
        "POST" => worker::Method::Post,
        "PUT" => worker::Method::Put,
        "PATCH" => worker::Method::Patch,
        "DELETE" => worker::Method::Delete,
        _ => {
            return Err(AppError(ApiError::bad_request(
                "Use GET, POST, PUT, PATCH or DELETE",
            )));
        }
    };
    if !ap::relayable_path(path) {
        return Err(AppError(ApiError::bad_request(
            "The path is one of the API's, like /api/v1/projects/my-app",
        )));
    }
    let Some(project) = crate::spec::project_row(&ctx.db, &row.project_id).await? else {
        return Err(not_found("Project"));
    };
    let owner = match owner(&ctx.db, &project, &row).await? {
        Ok(o) => o,
        Err(why) => return refuse(&why),
    };
    let scope = row.scope();
    let caller = AutopilotCaller {
        project_id: row.project_id.clone(),
        project_slug: project.slug.clone(),
        workspace_id: row.workspace_id.clone(),
        scope,
        powers: row.powers(),
        session_id: session_id.to_owned(),
    };
    let places = match scope {
        AutopilotScope::Project => Places {
            workspaces: Vec::new(),
            projects: vec![row.project_id.clone()],
        },
        AutopilotScope::Workspace => Places {
            workspaces: vec![row.workspace_id.clone()],
            projects: Vec::new(),
        },
    };
    let settings = crate::instance::settings(&ctx.db).await?;
    let authed = Authed {
        user: owner.user.clone(),
        token_id: format!("autopilot:{}", row.project_id),
        kind: TokenKind::Pat,
        via_cookie: false,
        signed_in_at: row.created_at,
        verified_at: None,
        // Nobody signed in: its owner's sign-in rules check people's
        // tokens, and an autopilot is none.
        signed_in_with: fctl_domain::sign_in::SignedIn::default(),
        two_factor_setup_required: false,
        settings,
        limits: Some(Limits {
            access: TokenAccess::Full,
            places: Some(places),
            github_access: None,
            most: Some(ap::ROLE_CAP),
        }),
        autopilot: Some(caller),
        admin_token: false,
        service_account: None,
    };
    let (route_path, _) = path.split_once('?').unwrap_or((path, ""));
    let segs = route_path
        .trim_end_matches('/')
        .split('/')
        .skip(3)
        .map(str::to_owned)
        .collect();
    Ok(Relayed {
        row,
        method,
        worker_method,
        authed,
        route_path: route_path.to_owned(),
        segs,
    })
}

/// `AgentCall::Api`: a request to the API from an autopilot's own session,
/// answered as its owner within what the autopilot may do, and logged when
/// it changed something.
pub async fn relay(
    ctx: &mut Ctx,
    session_id: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> AppResult<AgentAnswer> {
    let Relayed {
        row,
        method,
        worker_method,
        authed,
        route_path,
        segs,
    } = relayed(ctx, session_id, method, path).await?;
    let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
    if ap::carries_files(&method, &segs) {
        return Err(AppError(ApiError::bad_request(
            "Files go through the relay as they are (`AgentCall::ApiBytes`), not in JSON.",
        )));
    }
    // A project it creates without naming a workspace goes into its own,
    // rather than the owner's only one.
    let mut body = body;
    if method == "POST"
        && route_path.trim_end_matches('/') == "/api/v1/projects"
        && let Some(Value::Object(fields)) = body.as_mut()
        && fields.get("workspace").is_none_or(Value::is_null)
    {
        fields.insert(
            "workspace".to_owned(),
            Value::String(row.workspace_id.clone()),
        );
    }
    let raw = match &body {
        Some(b) => Some(serde_json::to_string(b)?),
        None => None,
    };
    let headers = worker::Headers::new();
    headers.set("Content-Type", "application/json")?;
    headers.set("Accept", "application/json")?;
    let mut init = worker::RequestInit::new();
    init.with_method(worker_method).with_headers(headers);
    if let Some(raw) = &raw {
        init.with_body(Some(wasm_bindgen::JsValue::from_str(raw)));
    }
    let mut req = worker::Request::new_with_init(&ctx.cfg.url(path), &init)?;
    let saved = ctx.auth.replace(authed);
    let answered = crate::route_autopilot(ctx, &mut req, &route_path, body.as_ref()).await;
    ctx.auth = saved;
    let (status, answer) = match answered {
        Ok(mut response) => {
            let status = response.status_code();
            let text = response.text().await.unwrap_or_default();
            let value = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
            (status, value)
        }
        Err(e) => (
            e.0.code.http_status(),
            serde_json::to_value(&e.0).unwrap_or(Value::Null),
        ),
    };
    let empty = Value::Null;
    let sent = body.as_ref().unwrap_or(&empty);
    // Only what changed something gets a line, and the lookups for it.
    if (200..300).contains(&status)
        && ap::describe(&method, &segs, sent, &answer, None, None).is_some()
    {
        let about = about(&ctx.db, &segs, &answer).await;
        // Another project it changed, by its slug, which the line names.
        let elsewhere = match about.project.as_deref() {
            Some(other) if other != row.project_id => slug_of(&ctx.db, other).await,
            _ => None,
        };
        if let Some((kind, text)) = ap::describe(
            &method,
            &segs,
            sent,
            &answer,
            elsewhere.as_deref(),
            about.schedule.as_deref(),
        ) {
            // Its own transcript shows what it did, the session it started
            // or steered with it.
            transcript(
                &ctx.env,
                &ctx.db,
                session_id,
                kind,
                &text,
                about.session.as_deref(),
                about.project.as_deref(),
            )
            .await;
            let mut entry = Entry::new(kind, text);
            entry.session = about.session.as_deref();
            entry.other_project = about.project.as_deref();
            entry.from = Some(session_id);
            log(&ctx.db, &row.project_id, entry, ctx.now).await;
        }
    }
    Ok(AgentAnswer::Api {
        status,
        body: answer,
    })
}

/// `AgentCall::ApiBytes`, from the host of an autopilot's own session
/// (`POST /api/v1/runner/sessions/{id}/relay`): a request whose body or
/// answer is a file ([`ap::carries_files`]), answered as its owner as
/// [`relay`] answers, with `outer`'s body as the request's. The file
/// passes through as a stream, never into the Worker's memory, and the
/// answer is the request's, its status in [`RELAYED_STATUS_HEADER`].
/// Uploads and downloads change nothing worth a line in its log: the
/// message or session that sends a file gets one.
pub async fn relay_file(
    ctx: &mut Ctx,
    session_id: &str,
    method: &str,
    path: &str,
    outer: &worker::Request,
) -> AppResult<worker::Response> {
    let Relayed {
        method,
        worker_method,
        authed,
        route_path,
        segs,
        ..
    } = relayed(ctx, session_id, method, path).await?;
    let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
    if !ap::carries_files(&method, &segs) {
        return Err(AppError(ApiError::bad_request(
            "Only files go through the relay as they are: other requests go in JSON (`AgentCall::Api`).",
        )));
    }
    let headers = worker::Headers::new();
    headers.set("Accept", "*/*")?;
    let mut init = worker::RequestInit::new();
    if method == "POST" {
        let content_type = crate::http::header(outer, "Content-Type")
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        headers.set("Content-Type", &content_type)?;
        // The upload refuses a file too large by its length, before it reads.
        if let Some(length) = crate::http::header(outer, "Content-Length") {
            let _ = headers.set("Content-Length", &length);
        }
        if let Some(body) = outer.inner().body() {
            init.with_body(Some(body.into()));
        }
    }
    init.with_method(worker_method).with_headers(headers);
    let mut req = worker::Request::new_with_init(&ctx.cfg.url(path), &init)?;
    let saved = ctx.auth.replace(authed);
    // On the heap: `dispatch`'s future is large, and the Worker's stack small.
    let answered = Box::pin(crate::route_autopilot(ctx, &mut req, &route_path, None)).await;
    ctx.auth = saved;
    let response = match answered {
        Ok(r) => r,
        Err(e) => crate::http::error_response(&e.0),
    };
    let status = response.status_code();
    let content_type = response.headers().get("Content-Type")?;
    let h = worker::Headers::new();
    h.set(RELAYED_STATUS_HEADER, &status.to_string())?;
    if let Some(t) = content_type {
        h.set("Content-Type", &t)?;
    }
    h.set("Cache-Control", "no-store")?;
    let (_, body) = response.into_parts();
    Ok(worker::ResponseBuilder::new()
        .with_status(200)
        .with_headers(h)
        .body(body))
}

/// Adds what the autopilot did to its own session's transcript, as an
/// `autopilot_action` notice with the session it concerns, which the apps
/// show as that session, live. A failure is logged: nothing hangs on it.
async fn transcript(
    env: &Env,
    db: &D1Database,
    pilot: &str,
    kind: AutopilotEntryKind,
    text: &str,
    session: Option<&str>,
    project: Option<&str>,
) {
    #[derive(Deserialize)]
    struct Found {
        id: String,
        #[serde(deserialize_with = "int")]
        number: i64,
        title: String,
        slug: String,
        schedule_id: Option<String>,
        schedule_name: Option<String>,
    }
    let posted: AppResult<Value> = async {
        let found: Option<Found> = match session {
            Some(id) => q(
                db,
                "SELECT s.id, s.number, s.title, p.slug, s.schedule_id, sc.name AS schedule_name \
                     FROM sessions s JOIN projects p ON p.id = s.project_id \
                     LEFT JOIN schedules sc ON sc.id = s.schedule_id WHERE s.id = ?",
                &[s(id)],
            )?
            .first()
            .await?,
            None => None,
        };
        #[derive(Deserialize)]
        struct Slug {
            slug: String,
        }
        let project_slug = match (&found, project) {
            (Some(f), _) => Some(f.slug.clone()),
            (None, Some(p)) => q(db, "SELECT slug FROM projects WHERE id = ?", &[s(p)])?
                .first::<Slug>()
                .await?
                .map(|s| s.slug),
            (None, None) => None,
        };
        let mut notice = fctl_proto::event::Notice::new(
            fctl_proto::event::NoticeLevel::Info,
            "autopilot_action",
            match &found {
                Some(f) => format!("{text} {}#{}: {}", f.slug, f.number, f.title),
                None => text.to_owned(),
            },
        );
        // A schedule it ran goes with the session it started, which the
        // apps link to.
        let schedule = match (&found, kind) {
            (Some(f), AutopilotEntryKind::Schedule) => {
                f.schedule_id.clone().map(|id| SessionSchedule {
                    id: ScheduleId(id),
                    name: f.schedule_name.clone(),
                })
            }
            _ => None,
        };
        notice.autopilot = Some(fctl_proto::autopilot::AutopilotNotice {
            kind,
            schedule,
            session: found.map(|f| SessionRef {
                id: SessionId(f.id),
                number: u32::try_from(f.number).unwrap_or(0),
                title: f.title,
            }),
            project_slug,
        });
        let stub = crate::internal::session_stub(env, pilot)?;
        crate::internal::post(&stub, "/notice", &notice).await
    }
    .await;
    if let Err(e) = posted {
        worker::console_error!("an autopilot's notice: {}", e.0.message);
    }
}

/// What a request the autopilot made concerns, for its log.
#[derive(Default)]
struct About {
    /// The session it started or steered, or that the schedule it ran
    /// started.
    session: Option<String>,
    /// The project it changed.
    project: Option<String>,
    /// The name of the schedule it ran.
    schedule: Option<String>,
}

/// What a request the autopilot made concerns, from its path and answer.
async fn about(db: &D1Database, segs: &[&str], answer: &Value) -> About {
    let str_at = |pointer: &str| {
        answer
            .pointer(pointer)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    match segs {
        ["projects", _, "sessions"] => About {
            session: str_at("/id"),
            project: str_at("/project_id"),
            schedule: None,
        },
        ["sessions", id, ..] => {
            #[derive(Deserialize)]
            struct S {
                project_id: String,
            }
            let project = q(db, "SELECT project_id FROM sessions WHERE id = ?", &[s(id)]).ok();
            let project = match project {
                Some(query) => query
                    .first::<S>()
                    .await
                    .ok()
                    .flatten()
                    .map(|s| s.project_id),
                None => None,
            };
            About {
                session: Some((*id).to_owned()),
                project,
                schedule: None,
            }
        }
        ["projects"] => About {
            project: str_at("/id"),
            ..About::default()
        },
        // A review it asked for goes with its session.
        ["projects", key, "reviews"] => About {
            session: str_at("/session_id"),
            project: project_of(db, key).await,
            schedule: None,
        },
        ["projects", key, ..] => About {
            project: project_of(db, key).await,
            ..About::default()
        },
        ["schedules", id, rest @ ..] => {
            #[derive(Deserialize)]
            struct S {
                project_id: String,
                name: String,
            }
            let found = match q(
                db,
                "SELECT project_id, name FROM schedules WHERE id = ?",
                &[s(id)],
            )
            .ok()
            {
                Some(query) => query.first::<S>().await.ok().flatten(),
                None => None,
            };
            // A run's answer is the run, with the session it started.
            let ran = rest == ["runs"];
            About {
                session: if ran { str_at("/session/id") } else { None },
                schedule: found.as_ref().filter(|_| ran).map(|f| f.name.clone()),
                project: found
                    .map(|f| f.project_id)
                    .or_else(|| str_at("/project_id")),
            }
        }
        _ => About::default(),
    }
}

/// The id of the project `key` (an id or a slug), if there is one.
async fn project_of(db: &D1Database, key: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Found {
        id: String,
    }
    let query = q(
        db,
        "SELECT id FROM projects WHERE id = ?1 OR slug = ?1",
        &[s(key)],
    )
    .ok()?;
    query.first::<Found>().await.ok().flatten().map(|f| f.id)
}

/// A project's slug, by its id.
async fn slug_of(db: &D1Database, id: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Found {
        slug: String,
    }
    let query = q(db, "SELECT slug FROM projects WHERE id = ?", &[s(id)]).ok()?;
    query.first::<Found>().await.ok().flatten().map(|f| f.slug)
}

/// What a request from an autopilot still needs checked, once
/// `fctl_domain::autopilot::allows` lets it try: that the session it
/// steers is one it started, that it reaches only its own autopilot, and
/// that a project it creates is in its workspace.
pub async fn gate(ctx: &Ctx, method: &str, segs: &[&str], body: Option<&Value>) -> AppResult<()> {
    let Some(caller) = ctx.autopilot() else {
        return Err(forbidden("Only an autopilot's own session asks this way."));
    };
    let gate = ap::allows(
        ap::Caller {
            scope: caller.scope,
            powers: &caller.powers,
        },
        method,
        segs,
    )
    .map_err(AppError)?;
    let steers = matches!(gate, Gate::Steer(_));
    match gate {
        Gate::Open => Ok(()),
        Gate::Home => {
            let key = segs.get(1).copied().unwrap_or_default();
            if key == caller.project_id || key == caller.project_slug {
                Ok(())
            } else {
                Err(forbidden(
                    "An autopilot reaches its own autopilot only: its home project's.",
                ))
            }
        }
        Gate::Crew(session) | Gate::Steer(session) => {
            #[derive(Deserialize)]
            struct Found {
                #[serde(deserialize_with = "int_bool")]
                working: bool,
            }
            let found: Option<Found> = q(
                &ctx.db,
                &format!(
                    "SELECT {CREW_WORKING} AS working FROM sessions WHERE id = ? AND autopilot_id = ? \
                     AND autopilot_role = 'crew'"
                ),
                &[s(&session), s(&caller.project_id)],
            )?
            .first()
            .await?;
            let Some(found) = found else {
                // One people started that it manages: it messages and
                // resumes it, which don't count toward its limit, as it
                // runs on their subscription; never more.
                let manages = caller.powers.contains(&AutopilotPower::Others);
                let managed = match manages {
                    true => managed_status(&ctx.db, &session, &caller.project_id).await?,
                    false => None,
                };
                let action = segs.get(2).copied().unwrap_or_default();
                return match (managed, steers) {
                    (Some((status, reason)), true) => {
                        ap::steers_theirs(action, status, reason.as_deref()).map_err(AppError)
                    }
                    (Some(_), false) => Err(forbidden(
                        "An autopilot messages and resumes the sessions people start that it manages, but never interrupts, stops or changes one: their people do.",
                    )),
                    (None, _) if manages => Err(forbidden(
                        "An autopilot steers the sessions it started, and those people start in its places that it manages: this one is another autopilot's, a review agent's, or archived. Read it with fctl show or fctl logs.",
                    )),
                    (None, _) => Err(forbidden(
                        "An autopilot steers only the sessions it started: people steer theirs, unless they let it manage those too (on its Autopilot tab). Read this one with fctl show or fctl logs.",
                    )),
                };
            };
            // A resume sets one that stopped working again, as review
            // findings it passes on set one that rests working: only with
            // room for it, as many at once as its people allow. A message
            // waits for room instead (`hold`).
            let then = match (method, segs.get(2).copied()) {
                ("POST", Some("resume")) => Some(
                    "resume this one then (a message to one that rests waits for room by itself)",
                ),
                ("POST", Some("reviews")) => Some(
                    "pass on its findings then (a message to one that rests waits for room by itself, and lets the next reviews' findings through, but not those held back)",
                ),
                _ => None,
            };
            if let Some(then) = then
                && !found.working
            {
                crew_room_for(&ctx.db, caller, ctx.now, false, then).await?;
            }
            Ok(())
        }
        Gate::NewProject => {
            let asked = body
                .and_then(|b| b.get("workspace"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            #[derive(Deserialize)]
            struct Found {
                id: String,
            }
            let found: Option<Found> = q(
                &ctx.db,
                "SELECT id FROM workspaces WHERE id = ?1 OR slug = ?1",
                &[s(asked)],
            )?
            .first()
            .await?;
            if found.is_some_and(|f| f.id == caller.workspace_id) {
                Ok(())
            } else {
                Err(forbidden(
                    "A workspace's autopilot creates projects in its own workspace only: say which with --workspace.",
                ))
            }
        }
    }
}

/// How session `id` stands (its status and why), when it is one people
/// started that the autopilot of `autopilot` manages ([`manager_of`]).
async fn managed_status(
    db: &D1Database,
    id: &str,
    autopilot: &str,
) -> AppResult<Option<(SessionStatus, Option<String>)>> {
    #[derive(Deserialize)]
    struct Found {
        status: String,
        status_reason: Option<String>,
    }
    let found: Option<Found> = q(
        db,
        &format!(
            "SELECT s.status, s.status_reason FROM sessions s JOIN projects p ON p.id = s.project_id \
             WHERE s.id = ?2 AND {}",
            managed_by("s", "p", "?1")
        ),
        &[s(autopilot), s(id)],
    )?
    .first()
    .await?;
    Ok(found.map(|f| {
        (
            SessionStatus::parse(&f.status).unwrap_or(SessionStatus::Failed),
            f.status_reason,
        )
    }))
}

// ───────────────────────────── its projects' memory ─────────────────────────────

/// A project's memory that its autopilot hears of in its brief.
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct CrowdedMemory {
    pub slug: String,
    #[serde(deserialize_with = "int")]
    pub notes: i64,
    #[serde(deserialize_with = "int", default)]
    pub stale: i64,
    #[serde(deserialize_with = "int", default)]
    pub deletable: i64,
}

/// The memories of the autopilot's projects (its own, or its workspace's
/// that aren't archived) that are crowded (`memory::crowded`), by slug,
/// with how many of their notes are stale and how many of those it may
/// delete at `now`.
pub async fn crowded_memories(
    db: &D1Database,
    row: &AutopilotRow,
    now: i64,
) -> AppResult<Vec<CrowdedMemory>> {
    use fctl_domain::memory;
    let (place, key) = match row.scope() {
        AutopilotScope::Project => ("m.project_id = ?3", &row.project_id),
        AutopilotScope::Workspace => (
            "p.workspace_id = ?3 AND p.archived_at IS NULL",
            &row.workspace_id,
        ),
    };
    q(
        db,
        &format!(
            "SELECT p.slug, COUNT(*) AS notes, \
             SUM(CASE WHEN m.stale_at IS NOT NULL THEN 1 ELSE 0 END) AS stale, \
             SUM(CASE WHEN m.stale_at IS NOT NULL AND m.stale_at <= ?1 THEN 1 ELSE 0 END) AS deletable \
             FROM memories m JOIN projects p ON p.id = m.project_id WHERE {place} \
             GROUP BY m.project_id HAVING COUNT(*) >= ?2 ORDER BY p.slug"
        ),
        &[
            n(memory::stale_deleted_until(now, true)),
            n(i64::from(memory::CROWDED)),
            s(key),
        ],
    )?
    .all()
    .await
}

// ───────────────────────────── for its session's spec ─────────────────────────────

/// What the spec of an autopilot's own session says of it (`autopilot`:
/// the session's `autopilot_id`, its home project), so that its sandbox's
/// `fctl` reaches the API: while it is on or paused, and only its current
/// session's requests get answers (`relay`).
pub async fn spec(db: &D1Database, autopilot: &str) -> AppResult<Option<AutopilotSpec>> {
    // By the session's own column: FleetObject may build its spec before
    // the autopilot records it as its session.
    let Some(row) = row(db, autopilot)
        .await?
        .filter(|r| r.state() != AutopilotState::Off)
    else {
        return Ok(None);
    };
    #[derive(Deserialize)]
    struct Slug {
        slug: String,
    }
    let slug: Option<Slug> = q(
        db,
        "SELECT slug FROM projects WHERE id = ?",
        &[s(&row.project_id)],
    )?
    .first()
    .await?;
    Ok(Some(AutopilotSpec {
        project_id: ProjectId(row.project_id.clone()),
        project_slug: slug.map(|s| s.slug).unwrap_or_default(),
        scope: row.scope(),
    }))
}

/// Notifies the people who follow the autopilot's own session that it
/// asks them something (`crate::notify`).
pub async fn notify_ask(env: &Env, db: &D1Database, row: &AutopilotRow, text: &str, now: i64) {
    notify_people(
        env,
        db,
        row,
        fctl_domain::notify::Kind::Autopilot,
        text,
        now,
    )
    .await;
}

/// Tells the people who follow the autopilot's own session what of it
/// waits for them, `kind` with `text`, in a notification that opens its tab:
/// what it asks, or that its own sessions keep failing. Its sessions keep
/// the rest to themselves (`fctl_domain::notify::Audience`). Nobody hears
/// of one that has had no session of its own yet.
async fn notify_people(
    env: &Env,
    db: &D1Database,
    row: &AutopilotRow,
    kind: fctl_domain::notify::Kind,
    text: &str,
    now: i64,
) {
    let Some(session) = row.session_id.clone() else {
        return;
    };
    let reference = match crate::spec::session_row(db, &session).await {
        Ok(Some(r)) => format!("{}#{}", r.project_slug, r.number),
        _ => return,
    };
    let title = match crate::spec::project_row(db, &row.project_id).await {
        Ok(Some(p)) => format!("{}'s autopilot", p.name),
        _ => "Autopilot".to_owned(),
    };
    let slug = reference.split('#').next().unwrap_or_default().to_owned();
    let event = fctl_domain::notify::Event {
        session_id: SessionId(session),
        reference,
        title,
        kind,
        detail: Some(text.to_owned()),
        at: now,
        url: Some(format!("/p/{slug}?tab=autopilot")),
    };
    if let Err(e) = crate::notify::session_changed(env, event, Vec::new()).await {
        worker::console_error!("notifying of an autopilot: {}", e.0.message);
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::api::sessions::connect;
    use crate::db::Count;
    use crate::error::internal;
    use crate::testing;
    use wasm_bindgen_test::wasm_bindgen_test;

    const NOW: i64 = 1_790_000_000_000;
    const HOUR: i64 = 3_600_000;
    const DAY: i64 = 24 * HOUR;

    /// Web's autopilot, on Ada's Claude connection `crd_old`, which last
    /// woke an hour ago; and Ada's other connection, `crd_new`.
    async fn autopilot(db: &D1Database) -> AppResult<AutopilotRow> {
        for sql in [
            "INSERT INTO users (id, email, name, created_at, updated_at) VALUES ('usr_ada', 'ada@example.com', 'Ada', 0, 0)",
            "INSERT INTO workspaces (id, slug, name, created_at, updated_at, autopilots) VALUES ('wsp_acme', 'acme', 'Acme', 0, 0, 1)",
            "INSERT INTO workspace_members (workspace_id, user_id, email, role, created_at) \
             VALUES ('wsp_acme', 'usr_ada', 'ada@example.com', 'owner', 0)",
            "INSERT INTO projects (id, slug, name, repo_owner, repo_name, created_by, created_at, updated_at, workspace_id) \
             VALUES ('prj_web', 'web', 'Web', 'acme', 'web', 'usr_ada', 0, 0, 'wsp_acme')",
            "INSERT INTO claude_credentials (id, user_id, kind, secret_enc, created_at, updated_at) \
             VALUES ('crd_old', 'usr_ada', 'oauth', 'sealed', 0, 0)",
            "INSERT INTO claude_credentials (id, user_id, kind, secret_enc, created_at, updated_at) \
             VALUES ('crd_new', 'usr_ada', 'oauth', 'sealed', 0, 0)",
        ] {
            q(db, sql, &[])?.run().await?;
        }
        q(
            db,
            "INSERT INTO autopilots (project_id, workspace_id, owner_id, direction, direction_at, woken_at, created_at, updated_at) \
             VALUES ('prj_web', 'wsp_acme', 'usr_ada', 'Keep the shop running.', 0, ?1, 0, ?1)",
            &[n(NOW - HOUR)],
        )?
        .run()
        .await?;
        row(db, "prj_web")
            .await?
            .ok_or_else(|| internal("no autopilot"))
    }

    /// Its session `number`, on `crd_old`, that last changed at `at`.
    async fn crew(db: &D1Database, number: i64, status: &str, at: i64) -> AppResult<String> {
        let id = format!("ses_{number}");
        q(
            db,
            "INSERT INTO sessions (id, project_id, number, title, prompt, status, created_by, credential_id, \
             claude_session_id, created_at, updated_at, ended_at, autopilot_id, autopilot_role) \
             VALUES (?1, 'prj_web', ?2, 'Fix the cart', 'Fix the cart', ?3, 'usr_ada', 'crd_old', ?1, ?4, ?4, ?4, \
             'prj_web', 'crew')",
            &[s(&id), n(number), s(status), n(at)],
        )?
        .run()
        .await?;
        Ok(id)
    }

    /// How many of its sessions a wake would move to `credential` now.
    async fn to_move(db: &D1Database, credential: &str) -> AppResult<i64> {
        let c: Option<Count> = q(
            db,
            &format!("SELECT COUNT(*) AS n FROM sessions WHERE {CREW_TO_MOVE}"),
            &[s("prj_web"), s(credential), n(NOW - 7 * DAY)],
        )?
        .first()
        .await?;
        Ok(c.map_or(0, |c| c.n))
    }

    /// A retry after its own session failed takes the place of its
    /// check-in, however short, but not of what else waits to wake it
    /// sooner, nor of a sooner time it asked for.
    #[wasm_bindgen_test]
    async fn a_retry_takes_the_place_of_its_check_in() -> AppResult<()> {
        const MINUTE: i64 = 60_000;
        let db = testing::database();
        autopilot(&db).await?;
        async fn retried(
            db: &D1Database,
            wake_at: i64,
            reasons: &str,
            asked: Option<i64>,
        ) -> AppResult<(Option<i64>, String)> {
            q(
                db,
                "UPDATE autopilots SET wake_at = ?1, wake_reasons = ?2, asked_wake_at = ?3 WHERE project_id = 'prj_web'",
                &[n(wake_at), s(reasons), crate::db::on(asked)],
            )?
            .run()
            .await?;
            retrying(db, "prj_web", NOW + HOUR)?.run().await?;
            let r = row(db, "prj_web")
                .await?
                .ok_or_else(|| internal("no autopilot"))?;
            Ok((r.wake_at, r.wake_reasons))
        }
        // As a wake left it, with its 15-minute check-in next: the retry,
        // in an hour, takes its place.
        assert_eq!(
            retried(&db, NOW + 15 * MINUTE, "", None).await?,
            (Some(NOW + HOUR), "retry".to_owned())
        );
        // A note waits to wake it in a minute: it does.
        assert_eq!(
            retried(&db, NOW + MINUTE, "steered", None).await?,
            (Some(NOW + MINUTE), "steered,retry".to_owned())
        );
        // It asked to wake in half an hour: it does, and in two hours: the
        // retry comes first.
        assert_eq!(
            retried(&db, NOW + 30 * MINUTE, "", Some(NOW + 30 * MINUTE)).await?,
            (Some(NOW + 30 * MINUTE), "retry".to_owned())
        );
        assert_eq!(
            retried(&db, NOW + 2 * HOUR, "", Some(NOW + 2 * HOUR)).await?,
            (Some(NOW + HOUR), "retry".to_owned())
        );
        Ok(())
    }

    /// A session of its own is an earlier one once it works in another,
    /// or in none yet after people put it on again; another autopilot's
    /// sessions say nothing of it.
    #[wasm_bindgen_test]
    async fn an_earlier_session_of_its_own_is_superseded() -> AppResult<()> {
        async fn works_in(db: &D1Database, id: Option<&str>) -> AppResult<usize> {
            q(
                db,
                "UPDATE autopilots SET session_id = ? WHERE project_id = 'prj_web'",
                &[os(id)],
            )?
            .run()
            .await
        }
        let db = testing::database();
        autopilot(&db).await?;
        works_in(&db, Some("ses_2")).await?;
        assert!(superseded(&db, "prj_web", "ses_1").await?);
        assert!(!superseded(&db, "prj_web", "ses_2").await?);
        works_in(&db, None).await?;
        assert!(superseded(&db, "prj_web", "ses_2").await?);
        assert!(!superseded(&db, "prj_shop", "ses_1").await?);
        Ok(())
    }

    /// Its own session a person just messaged, as it waited, is at work to
    /// a wake, which then reaches it rather than a fresh session, however
    /// long its shift: a message that resumed the autopilot goes first.
    #[wasm_bindgen_test]
    async fn a_wake_finds_its_session_about_to_take_a_message_up() -> AppResult<()> {
        let db = testing::database();
        autopilot(&db).await?;
        q(
            &db,
            "INSERT INTO sessions (id, project_id, number, title, prompt, status, created_by, credential_id, \
             claude_session_id, created_at, updated_at, autopilot_id, autopilot_role) \
             VALUES ('ses_1', 'prj_web', 1, 'Autopilot', 'You are…', 'idle', 'usr_ada', 'crd_old', 'ses_1', ?1, ?2, \
             'prj_web', 'pilot')",
            &[n(NOW - 20 * HOUR), n(NOW - 2 * HOUR)],
        )?
        .run()
        .await?;
        q(
            &db,
            "UPDATE autopilots SET session_id = 'ses_1' WHERE project_id = 'prj_web'",
            &[],
        )?
        .run()
        .await?;
        let own = |r: &AutopilotRow| ap::OwnSession {
            status: r.session_status_now(NOW).unwrap_or(SessionStatus::Failed),
            started_at: r.session_created_at.unwrap_or(0),
            context_tokens: None,
        };
        // Resting past its shift: a wake hands off.
        let r = row_of(&db).await?;
        assert_eq!(r.session_status_now(NOW), Some(SessionStatus::Idle));
        assert_eq!(ap::fresh(own(&r), None, false, NOW), Some(ap::Fresh::Shift));
        // A person's message, as SessionDO writes it through: the wake
        // carries on in it.
        q(
            &db,
            "UPDATE sessions SET messaged_at = ?1, updated_at = ?1 WHERE id = 'ses_1'",
            &[n(NOW - 1_000)],
        )?
        .run()
        .await?;
        let r = row_of(&db).await?;
        assert_eq!(r.session_status(), Some(SessionStatus::Idle));
        assert_eq!(r.session_status_now(NOW), Some(SessionStatus::Running));
        assert_eq!(ap::fresh(own(&r), None, false, NOW), None);
        // A wake for a fresh session waits for its turn until then, rather
        // than try again at once while its status says idle.
        assert_eq!(
            r.message_on_its_way(NOW),
            Some(NOW - 1_000 + ap::MESSAGE_ON_ITS_WAY_MS)
        );
        assert!(ap::holds(
            &[AutopilotWakeReason::Fresh],
            r.session_status_now(NOW),
            ap::Sandbox::default()
        ));
        Ok(())
    }

    /// Who paused it, as people read it: itself, fctl or a person, whose
    /// pause stays theirs once their account is gone.
    #[wasm_bindgen_test]
    async fn it_says_who_paused_it() -> AppResult<()> {
        let db = testing::database();
        autopilot(&db).await?;
        let on_again = |db: &D1Database| {
            q(
                db,
                "UPDATE autopilots SET state = 'on' WHERE project_id = 'prj_web'",
                &[],
            )
        };
        assert!(
            pause(
                &db,
                "prj_web",
                Some("Waiting for the Stripe keys."),
                PausedBy::Itself,
                NOW
            )
            .await?
        );
        let r = row_of(&db).await?;
        assert_eq!(r.pauser(), Some(Pauser::Itself));
        assert_eq!(r.paused_by, None);
        // Paused already: nothing changes.
        assert!(!pause(&db, "prj_web", None, PausedBy::Fctl, NOW).await?);
        assert_eq!(row_of(&db).await?.pauser(), Some(Pauser::Itself));
        on_again(&db)?.run().await?;
        assert!(
            pause(
                &db,
                "prj_web",
                Some("The project is archived."),
                PausedBy::Fctl,
                NOW
            )
            .await?
        );
        assert_eq!(row_of(&db).await?.pauser(), Some(Pauser::Fctl));
        on_again(&db)?.run().await?;
        assert!(pause(&db, "prj_web", None, PausedBy::Person("usr_ada"), NOW).await?);
        let r = row_of(&db).await?;
        assert_eq!(r.pauser(), Some(Pauser::Person));
        assert_eq!(r.paused_by.as_deref(), Some("usr_ada"));
        q(
            &db,
            "UPDATE autopilots SET paused_by = NULL WHERE project_id = 'prj_web'",
            &[],
        )?
        .run()
        .await?;
        assert_eq!(row_of(&db).await?.pauser(), Some(Pauser::Person));
        Ok(())
    }

    /// Adds `count` notes to a project's memory, stale since `stale_at`
    /// when it says so.
    async fn notes(
        db: &D1Database,
        project: &str,
        prefix: &str,
        count: i64,
        stale_at: Option<i64>,
    ) -> AppResult<()> {
        q(
            db,
            "WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < ?1) \
             INSERT INTO memories (id, project_id, text, created_at, stale_at) \
             SELECT ?2 || i, ?3, 'A note', 0, ?4 FROM c",
            &[n(count), s(prefix), s(project), crate::db::on(stale_at)],
        )?
        .run()
        .await?;
        Ok(())
    }

    /// Its brief tells of its projects' memories once they hold 900 notes,
    /// with how many are stale and how many of those it may delete: those
    /// stale for over a day. A workspace's autopilot hears of the
    /// workspace's projects but those archived, and of no other workspace's.
    #[wasm_bindgen_test]
    async fn its_brief_counts_the_memories_that_crowd() -> AppResult<()> {
        let db = testing::database();
        let row = autopilot(&db).await?;
        notes(&db, "prj_web", "mem_now_", 850, None).await?;
        notes(&db, "prj_web", "mem_old_", 30, Some(NOW - 2 * DAY)).await?;
        notes(&db, "prj_web", "mem_new_", 19, Some(NOW - HOUR)).await?;
        assert_eq!(crowded_memories(&db, &row, NOW).await?, []);
        notes(&db, "prj_web", "mem_more_", 1, None).await?;
        let web = CrowdedMemory {
            slug: "web".into(),
            notes: 900,
            stale: 49,
            deletable: 30,
        };
        assert_eq!(crowded_memories(&db, &row, NOW).await?, [web]);

        for sql in [
            "INSERT INTO workspaces (id, slug, name, created_at, updated_at) VALUES ('wsp_else', 'else', 'Else', 0, 0)",
            "INSERT INTO projects (id, slug, name, repo_owner, repo_name, created_by, created_at, updated_at, workspace_id) \
             VALUES ('prj_api', 'api', 'API', 'else', 'api', 'usr_ada', 0, 0, 'wsp_else')",
            "INSERT INTO projects (id, slug, name, repo_owner, repo_name, created_by, created_at, updated_at, workspace_id) \
             VALUES ('prj_docs', 'docs', 'Docs', 'acme', 'docs', 'usr_ada', 0, 0, 'wsp_acme')",
            "INSERT INTO projects (id, slug, name, repo_owner, repo_name, created_by, created_at, updated_at, workspace_id, archived_at) \
             VALUES ('prj_old', 'old', 'Old', 'acme', 'old', 'usr_ada', 0, 0, 'wsp_acme', 1)",
            "UPDATE autopilots SET scope = 'workspace' WHERE project_id = 'prj_web'",
        ] {
            q(&db, sql, &[])?.run().await?;
        }
        for project in ["prj_api", "prj_docs", "prj_old"] {
            notes(
                &db,
                project,
                &format!("mem_{project}_"),
                1_000,
                Some(NOW - 3 * DAY),
            )
            .await?;
        }
        let wide = row_of(&db).await?;
        let slugs: Vec<String> = crowded_memories(&db, &wide, NOW)
            .await?
            .into_iter()
            .map(|m| format!("{} {} {} {}", m.slug, m.notes, m.stale, m.deletable))
            .collect();
        assert_eq!(slugs, ["docs 1000 1000 1000", "web 900 49 30"]);
        Ok(())
    }

    /// A question may be about a session in its places, but not one of
    /// another workspace's projects, nor a review agent's; it reads back
    /// with that session, and the files its answer sent there.
    #[wasm_bindgen_test]
    async fn an_ask_is_about_a_session_in_its_places() -> AppResult<()> {
        let db = testing::database();
        let row = autopilot(&db).await?;
        let mine = crew(&db, 41, "idle", NOW).await?;
        let reviewing = crew(&db, 42, "idle", NOW).await?;
        for sql in [
            "INSERT INTO reviews (session_id, project_id, repo, repo_key, number, head_sha, url, created_at) \
             VALUES ('ses_42', 'prj_web', 'acme/web', 'acme/web', 7, 'abc', 'https://github.com/acme/web/pull/7', 0)",
            "INSERT INTO workspaces (id, slug, name, created_at, updated_at) VALUES ('wsp_else', 'else', 'Else', 0, 0)",
            "INSERT INTO projects (id, slug, name, repo_owner, repo_name, created_by, created_at, updated_at, workspace_id) \
             VALUES ('prj_api', 'api', 'API', 'else', 'api', 'usr_ada', 0, 0, 'wsp_else')",
            "INSERT INTO projects (id, slug, name, repo_owner, repo_name, created_by, created_at, updated_at, workspace_id) \
             VALUES ('prj_docs', 'docs', 'Docs', 'acme', 'docs', 'usr_ada', 0, 0, 'wsp_acme')",
            "INSERT INTO sessions (id, project_id, number, title, prompt, status, created_by, claude_session_id, created_at, updated_at) \
             VALUES ('ses_api', 'prj_api', 1, 'Rate limits', 'Rate limits', 'idle', 'usr_ada', 'c1', 0, 0)",
            "INSERT INTO sessions (id, project_id, number, title, prompt, status, created_by, claude_session_id, created_at, updated_at) \
             VALUES ('ses_docs', 'prj_docs', 3, 'Pricing page', 'Pricing page', 'idle', 'usr_ada', 'c2', 0, 0)",
        ] {
            q(&db, sql, &[])?.run().await?;
        }
        assert!(askable(&db, &row, &mine).await?);
        assert!(!askable(&db, &row, &reviewing).await?);
        assert!(!askable(&db, &row, "ses_api").await?);
        assert!(!askable(&db, &row, "ses_none").await?);
        // A project's autopilot keeps to its project; a workspace's reaches
        // the workspace's others.
        assert!(!askable(&db, &row, "ses_docs").await?);
        q(
            &db,
            "UPDATE autopilots SET scope = 'workspace' WHERE project_id = 'prj_web'",
            &[],
        )?
        .run()
        .await?;
        let wide = row_of(&db).await?;
        assert!(askable(&db, &wide, "ses_docs").await?);
        assert!(!askable(&db, &wide, "ses_api").await?);

        q(
            &db,
            "INSERT INTO autopilot_asks (id, project_id, kind, text, status, answered_by, answered_at, about_id, files, \
             created_at) VALUES ('apa_1', 'prj_web', 'question', 'Could you send web#41 the models?', 'answered', \
             'usr_ada', ?2, ?1, ?3, ?2)",
            &[
                s(&mine),
                n(NOW),
                s(r#"[{"id":"att_1","name":"hotdog.3mf","media_type":"model/3mf","size":5}]"#),
            ],
        )?
        .run()
        .await?;
        let ask: Option<AskRow> = q(&db, &format!("{ASK_SELECT} WHERE k.id = 'apa_1'"), &[])?
            .first()
            .await?;
        let ask = ask.ok_or_else(|| internal("no ask"))?;
        let about = ask.about().ok_or_else(|| internal("about no session"))?;
        assert_eq!(
            (
                about.project_slug.as_str(),
                about.number,
                about.title.as_str()
            ),
            ("web", 41, "Fix the cart")
        );
        let options = ask.options();
        let view = ask_view(&ask, &options);
        assert_eq!(view.about.as_deref(), Some("web#41"));
        assert_eq!(view.files, ["hotdog.3mf"]);
        assert_eq!(view.answer, None);
        // Its files went to that session: none are kept in the one that asked.
        assert_eq!(view.kept_in, None);
        Ok(())
    }

    /// The files of an answer to a question about no session are kept in
    /// its own session that asked, which it hears of; a question whose
    /// session is gone keeps none there.
    #[wasm_bindgen_test]
    async fn an_answer_about_no_session_keeps_its_files_where_it_was_asked() -> AppResult<()> {
        let db = testing::database();
        autopilot(&db).await?;
        let own = crew(&db, 40, "idle", NOW).await?;
        let files =
            r#"[{"id":"att_1","name":"receipt-logo.svg","media_type":"image/svg+xml","size":5}]"#;
        for (id, asked_in, about) in [
            ("apa_1", own.as_str(), None),
            ("apa_2", own.as_str(), Some("ses_gone")),
            ("apa_3", "ses_deleted", None),
        ] {
            q(
                &db,
                "INSERT INTO autopilot_asks (id, project_id, kind, text, status, answered_by, answered_at, session_id, \
                 about_id, files, created_at) VALUES (?1, 'prj_web', 'question', 'Which logo goes on the receipts?', \
                 'answered', 'usr_ada', ?2, ?3, ?4, ?5, ?2)",
                &[s(id), n(NOW), s(asked_in), os(about), s(files)],
            )?
            .run()
            .await?;
        }
        async fn read(db: &D1Database, id: &str) -> AppResult<AskRow> {
            let ask: Option<AskRow> = q(db, &format!("{ASK_SELECT} WHERE k.id = ?"), &[s(id)])?
                .first()
                .await?;
            ask.ok_or_else(|| internal("no ask"))
        }
        let ask = read(&db, "apa_1").await?;
        assert_eq!(ask.about().map(|a| a.number), None);
        assert!(ask.kept());
        assert_eq!(ask.kept_in().as_deref(), Some("web#40"));
        let options = ask.options();
        let view = ask_view(&ask, &options);
        assert_eq!(view.kept_in.as_deref(), Some("web#40"));
        assert_eq!(view.files, ["receipt-logo.svg"]);
        // About a session that is gone: its files went there, not here.
        let gone = read(&db, "apa_2").await?;
        assert_eq!(gone.about().map(|a| a.number), None);
        assert!(!gone.kept());
        assert_eq!(gone.kept_in(), None);
        // Kept in a session that asked and is gone since: kept, nowhere now.
        let deleted = read(&db, "apa_3").await?;
        assert!(deleted.kept());
        assert_eq!(deleted.kept_in(), None);
        let options = deleted.options();
        let view = ask_view(&deleted, &options);
        assert!(view.kept);
        assert_eq!(view.kept_in, None);
        Ok(())
    }

    /// A message it holds for its session `session`, sent at `at`.
    async fn held_for(db: &D1Database, id: &str, session: &str, at: i64) -> AppResult<()> {
        q(
            db,
            "INSERT INTO autopilot_held (id, project_id, session_id, delivery_id, text, author_id, created_at) \
             VALUES (?1, 'prj_web', ?2, 'dlv_' || ?1, 'Go on', 'usr_ada', ?3)",
            &[s(id), s(session), n(at)],
        )?
        .run()
        .await?;
        Ok(())
    }

    /// At its limit, a message to one of its sessions that rests waits,
    /// and one to a session that works goes; those held go in turn as its
    /// sessions make room, and those for one that failed are dropped.
    #[wasm_bindgen_test]
    async fn messages_wait_for_room_and_go_in_turn() -> AppResult<()> {
        use ap::Release::{Drop, Send, Wait};
        let db = testing::database();
        autopilot(&db).await?;
        q(
            &db,
            "UPDATE autopilots SET crew_max = 2 WHERE project_id = 'prj_web'",
            &[],
        )?
        .run()
        .await?;
        let row = row_of(&db).await?;
        // At work: one running, and one that ended its turn but was just
        // messaged.
        let running = crew(&db, 1, "running", NOW).await?;
        let messaged = crew(&db, 2, "idle", NOW - HOUR).await?;
        q(
            &db,
            "UPDATE sessions SET messaged_at = ?1 WHERE id = ?2",
            &[n(NOW - HOUR), s(&messaged)],
        )?
        .run()
        .await?;
        let idle = crew(&db, 3, "idle", NOW - HOUR).await?;
        let stopped = crew(&db, 4, "stopped", NOW - HOUR).await?;
        let failed = crew(&db, 5, "failed", NOW - HOUR).await?;
        assert_eq!(crew_working(&db, "prj_web").await?, 2);
        assert_eq!(waits(&db, &row, &[], &running).await?, Some(false));
        assert_eq!(waits(&db, &row, &[], &messaged).await?, Some(false));
        assert_eq!(waits(&db, &row, &[], &idle).await?, Some(true));
        assert_eq!(waits(&db, &row, &[], &stopped).await?, Some(true));
        assert_eq!(waits(&db, &row, &[], "ses_none").await?, None);

        held_for(&db, "aph_1", &idle, NOW - 3).await?;
        held_for(&db, "aph_2", &stopped, NOW - 2).await?;
        held_for(&db, "aph_3", &running, NOW - 1).await?;
        held_for(&db, "aph_4", &failed, NOW).await?;
        let queue = held(&db, "prj_web").await?;
        let ids: Vec<&str> = queue.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, ["aph_1", "aph_2", "aph_3", "aph_4"]);
        let working: Vec<bool> = queue.iter().map(|h| h.working).collect();
        assert_eq!(working, [false, false, true, false]);
        let first = queue.first().ok_or_else(|| internal("none held"))?;
        assert_eq!(first.reference(), "web#3");
        let view = first.view(0);
        assert_eq!((view.session.number, view.ahead), (3, 0));
        // At its limit, only the session at work takes its own.
        assert_eq!(fates(&db, &row, &queue).await?, [Wait, Wait, Send, Drop]);
        // A message to another that works still goes; to one that rests,
        // it waits behind those held.
        assert_eq!(waits(&db, &row, &queue, &messaged).await?, Some(false));
        assert_eq!(waits(&db, &row, &queue, &idle).await?, Some(true));

        // One ends its turn: the oldest goes, and the rest wait.
        q(
            &db,
            "UPDATE sessions SET status = 'idle', updated_at = ?1 WHERE id = ?2",
            &[n(NOW + 1), s(&running)],
        )?
        .run()
        .await?;
        let queue = held(&db, "prj_web").await?;
        assert_eq!(fates(&db, &row, &queue).await?, [Send, Wait, Wait, Drop]);
        // A session gone takes its messages with it.
        q(&db, "DELETE FROM sessions WHERE id = ?", &[s(&stopped)])?
            .run()
            .await?;
        let left: Vec<String> = held(&db, "prj_web")
            .await?
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(left, ["aph_1", "aph_3", "aph_4"]);
        Ok(())
    }

    /// A message sent again with its key finds the one held, for the same
    /// session only.
    #[wasm_bindgen_test]
    async fn a_message_sent_again_finds_the_one_held() -> AppResult<()> {
        let db = testing::database();
        autopilot(&db).await?;
        let idle = crew(&db, 3, "idle", NOW - HOUR).await?;
        let other = crew(&db, 4, "idle", NOW - HOUR).await?;
        held_for(&db, "aph_1", &idle, NOW - 2).await?;
        held_for(&db, "aph_2", &idle, NOW - 1).await?;
        q(
            &db,
            "UPDATE autopilot_held SET client_key = 'usr_ada:deploy-1' WHERE id = 'aph_2'",
            &[],
        )?
        .run()
        .await?;
        let queue = held(&db, "prj_web").await?;
        let found = |session: &str, key| {
            held_already(&queue, session, key).map(|(ahead, h)| (ahead, h.id.clone()))
        };
        assert_eq!(
            found(&idle, Some("usr_ada:deploy-1")),
            Some((1, "aph_2".to_owned()))
        );
        assert_eq!(found(&other, Some("usr_ada:deploy-1")), None);
        assert_eq!(found(&idle, Some("usr_ada:deploy-2")), None);
        assert_eq!(found(&idle, None), None);
        Ok(())
    }

    /// A message a pass claimed to send can't be taken back, nor claimed
    /// by another, until the claim is stale; one taken back can't be sent.
    #[wasm_bindgen_test]
    async fn a_message_going_out_cant_be_taken_back() -> AppResult<()> {
        let db = testing::database();
        autopilot(&db).await?;
        let idle = crew(&db, 3, "idle", NOW - HOUR).await?;
        held_for(&db, "aph_1", &idle, NOW - 2).await?;
        held_for(&db, "aph_2", &idle, NOW - 1).await?;
        assert_eq!(claim(&db, "aph_1", NOW).await?, Claim::Ours);
        assert_eq!(claim(&db, "aph_1", NOW + 1).await?, Claim::Theirs);
        assert_eq!(
            unhold(&db, "prj_web", "aph_1", NOW + 1).await?,
            Unheld::Going
        );
        // Taken back, it's gone for good.
        assert_eq!(unhold(&db, "prj_web", "aph_2", NOW).await?, Unheld::Taken);
        assert_eq!(unhold(&db, "prj_web", "aph_2", NOW).await?, Unheld::Gone);
        assert_eq!(claim(&db, "aph_2", NOW).await?, Claim::Gone);
        // Another autopilot's id isn't this one's to take back.
        assert_eq!(unhold(&db, "prj_api", "aph_1", NOW).await?, Unheld::Gone);
        // A pass that died leaves its claim to the next, a minute on.
        let later = NOW + SENDING_FOR_MS + 1;
        assert_eq!(claim(&db, "aph_1", later).await?, Claim::Ours);
        Ok(())
    }

    async fn row_of(db: &D1Database) -> AppResult<AutopilotRow> {
        row(db, "prj_web")
            .await?
            .ok_or_else(|| internal("no autopilot"))
    }

    /// A session people started, `number` in `project`, by Bo, that last
    /// changed at `at`.
    async fn peoples_session(
        db: &D1Database,
        project: &str,
        number: i64,
        status: &str,
        at: i64,
    ) -> AppResult<String> {
        let id = format!("ses_{project}_{number}");
        q(
            db,
            "INSERT INTO sessions (id, project_id, number, title, prompt, status, created_by, claude_session_id, \
             created_at, updated_at, said) VALUES (?1, ?2, ?3, 'Wishlists', 'Wishlists', ?4, 'usr_bo', ?1, ?5, ?5, \
             'Opened #67.')",
            &[s(&id), s(project), n(number), s(status), n(at)],
        )?
        .run()
        .await?;
        Ok(id)
    }

    /// The sessions people start in its places are its to manage once
    /// people give it the power, and only then: not its own sessions or
    /// another autopilot's, a review agent's or archived ones. A project's
    /// own autopilot manages its sessions before its workspace's does, as
    /// long as it isn't off and manages them.
    #[wasm_bindgen_test]
    async fn manages_peoples_sessions_once_people_let_it() -> AppResult<()> {
        let db = testing::database();
        autopilot(&db).await?;
        q(
            &db,
            "INSERT INTO users (id, email, name, created_at, updated_at) VALUES ('usr_bo', 'bo@example.com', 'Bo', 0, 0)",
            &[],
        )?
        .run()
        .await?;
        let bos = peoples_session(&db, "prj_web", 38, "idle", NOW).await?;
        let mine = crew(&db, 41, "idle", NOW).await?;
        assert_eq!(manager(&db, &bos).await?, None);
        q(
            &db,
            "UPDATE autopilots SET powers = 'merge,others' WHERE project_id = 'prj_web'",
            &[],
        )?
        .run()
        .await?;
        assert_eq!(manager(&db, &bos).await?.as_deref(), Some("prj_web"));
        assert_eq!(
            managed_status(&db, &bos, "prj_web").await?,
            Some((SessionStatus::Idle, None))
        );
        assert_eq!(managed_status(&db, &bos, "prj_shop").await?, None);
        // Its own sessions are its own already.
        assert_eq!(manager(&db, &mine).await?, None);
        assert_eq!(managed_status(&db, &mine, "prj_web").await?, None);
        // Neither a review agent's nor one people archived.
        let reviewing = peoples_session(&db, "prj_web", 39, "idle", NOW).await?;
        let archived = peoples_session(&db, "prj_web", 40, "idle", NOW).await?;
        for sql in [
            "INSERT INTO reviews (session_id, project_id, repo, repo_key, number, head_sha, url, created_at) \
             VALUES ('ses_prj_web_39', 'prj_web', 'acme/web', 'acme/web', 7, 'abc', 'https://github.com/acme/web/pull/7', 0)",
            "UPDATE sessions SET archived = 1 WHERE id = 'ses_prj_web_40'",
        ] {
            q(&db, sql, &[])?.run().await?;
        }
        assert_eq!(manager(&db, &reviewing).await?, None);
        assert_eq!(manager(&db, &archived).await?, None);

        // Its brief lists those it manages as its own, and no more among
        // people's others.
        let row = row_of(&db).await?;
        let listed: Vec<String> = managed(&db, &row, NOW)
            .await?
            .iter()
            .map(|c| format!("{} {}", c.id, c.creator_name.as_deref().unwrap_or("?")))
            .collect();
        assert_eq!(listed, [format!("{bos} Bo")]);
        let by: Vec<Option<String>> = managed(&db, &row, NOW)
            .await?
            .iter()
            .map(|c| managed_view(c).by.map(str::to_owned))
            .collect();
        assert_eq!(by, [Some("Bo".to_owned())]);
        let working = |id: &str, status: &str| {
            q(
                &db,
                "UPDATE sessions SET status = ?1 WHERE id = ?2",
                &[s(status), s(id)],
            )
        };
        working(&bos, "running")?.run().await?;
        assert!(others(&db, &row).await?.is_empty());
        q(
            &db,
            "UPDATE autopilots SET powers = 'merge' WHERE project_id = 'prj_web'",
            &[],
        )?
        .run()
        .await?;
        let unmanaging = row_of(&db).await?;
        assert_eq!(others(&db, &unmanaging).await?.len(), 1);
        assert!(managed(&db, &unmanaging, NOW).await?.is_empty());
        q(
            &db,
            "UPDATE autopilots SET powers = 'merge,others' WHERE project_id = 'prj_web'",
            &[],
        )?
        .run()
        .await?;
        working(&bos, "idle")?.run().await?;
        // Its wake hears of those that moved on since it last woke, with
        // what they said.
        let news = News::gather(&db, &row, NOW).await?;
        let people: Vec<(&str, Option<&str>)> = news
            .people
            .iter()
            .map(|c| (c.id.as_str(), c.said.as_deref()))
            .collect();
        assert_eq!(people, [(bos.as_str(), Some("Opened #67."))]);
        assert!(!news.is_empty());
        let wake = news.wake(&[AutopilotWakeReason::Others]);
        assert_eq!(wake.others.len(), 1);
        assert_eq!(
            woke_line(&[AutopilotWakeReason::Others], &wake),
            "Woke for people's session #38"
        );

        // A workspace's autopilot manages the workspace's sessions, but for
        // those of a project whose own autopilot manages them.
        for sql in [
            "INSERT INTO projects (id, slug, name, repo_owner, repo_name, created_by, created_at, updated_at, workspace_id) \
             VALUES ('prj_ops', 'ops', 'Ops', 'acme', 'ops', 'usr_ada', 0, 0, 'wsp_acme')",
            "INSERT INTO projects (id, slug, name, repo_owner, repo_name, created_by, created_at, updated_at, workspace_id) \
             VALUES ('prj_old', 'old', 'Old', 'acme', 'old', 'usr_ada', 0, 0, 'wsp_acme')",
            "INSERT INTO autopilots (project_id, workspace_id, scope, owner_id, direction, direction_at, powers, created_at, updated_at) \
             VALUES ('prj_ops', 'wsp_acme', 'workspace', 'usr_ada', 'Keep it all healthy.', 0, 'others', 0, 0)",
        ] {
            q(&db, sql, &[])?.run().await?;
        }
        let ops = peoples_session(&db, "prj_ops", 1, "idle", NOW).await?;
        let old = peoples_session(&db, "prj_old", 1, "idle", NOW).await?;
        assert_eq!(manager(&db, &ops).await?.as_deref(), Some("prj_ops"));
        assert_eq!(manager(&db, &old).await?.as_deref(), Some("prj_ops"));
        assert_eq!(manager(&db, &bos).await?.as_deref(), Some("prj_web"));
        let wide = super::row(&db, "prj_ops")
            .await?
            .ok_or_else(|| internal("no autopilot"))?;
        let listed: Vec<String> = managed(&db, &wide, NOW)
            .await?
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(listed.len(), 2);
        assert!(!listed.contains(&bos));
        // Web's own, its own and one people started there, are another
        // autopilot's to steer: the workspace's hears of them as before.
        working(&bos, "running")?.run().await?;
        working(&mine, "running")?.run().await?;
        working(&ops, "running")?.run().await?;
        let theirs: Vec<String> = others(&db, &wide)
            .await?
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(theirs.len(), 2);
        assert!(theirs.contains(&bos) && theirs.contains(&mine));
        // Web's own that doesn't manage them, or is off, leaves them to it.
        for (sql, expected) in [
            (
                "UPDATE autopilots SET powers = 'merge' WHERE project_id = 'prj_web'",
                "prj_ops",
            ),
            (
                "UPDATE autopilots SET powers = 'others', state = 'off' WHERE project_id = 'prj_web'",
                "prj_ops",
            ),
            (
                "UPDATE autopilots SET state = 'paused' WHERE project_id = 'prj_web'",
                "prj_web",
            ),
        ] {
            q(&db, sql, &[])?.run().await?;
            assert_eq!(
                manager(&db, &bos).await?.as_deref(),
                Some(expected),
                "{sql}"
            );
        }
        // Nor does it reach an archived project's.
        q(
            &db,
            "UPDATE projects SET archived_at = 1 WHERE id = 'prj_old'",
            &[],
        )?
        .run()
        .await?;
        assert_eq!(manager(&db, &old).await?, None);
        Ok(())
    }

    /// Its owner chose another connection, and its wakes move the sessions
    /// it started that rest to that one: that is no news of them. Its next
    /// wake lists the one whose turn ended since it last woke, rather than
    /// ten of those moved.
    #[wasm_bindgen_test]
    async fn sessions_moved_to_another_subscription_are_no_news() -> AppResult<()> {
        let db = testing::database();
        let row = autopilot(&db).await?;
        let mut stopped = Vec::new();
        for number in 1..=12 {
            stopped.push(crew(&db, number, "stopped", NOW - 3 * DAY).await?);
        }
        crew(&db, 13, "idle", NOW - 5 * 60_000).await?;
        assert_eq!(to_move(&db, "crd_new").await?, 12);
        for id in &stopped {
            connect(&db, id, "crd_new").await?;
        }
        assert_eq!(to_move(&db, "crd_new").await?, 0);
        let news = News::gather(&db, &row, NOW).await?;
        let listed: Vec<i64> = news.crew.iter().map(|c| c.number).collect();
        assert_eq!(listed, [13]);
        Ok(())
    }

    /// Its files: a new one, the same one written again (its size counted
    /// once, when it was made kept), and one past its room refused, with
    /// what holds the room; once removed, gone.
    #[wasm_bindgen_test]
    async fn files_keep_within_their_room() -> AppResult<()> {
        let db = testing::database();
        autopilot(&db).await?;
        let web = "prj_web";
        assert_eq!(
            put_file(&db, web, "watch.sh", "echo 1", Some("ses_1"), NOW).await?,
            Put::New
        );
        assert_eq!(
            put_file(&db, web, "watch.sh", "echo 22", Some("ses_2"), NOW + 1).await?,
            Put::Replaced
        );
        let one = file(&db, web, "watch.sh")
            .await?
            .ok_or_else(|| internal("no file"))?;
        assert_eq!(one.content.as_deref(), Some("echo 22"));
        assert_eq!(
            (one.size, one.created_at, one.updated_at),
            (7, NOW, NOW + 1)
        );
        // 15 of the largest, and the 159,993 bytes left of 4 MB.
        let big = "x".repeat(256_000);
        for i in 0..15 {
            put_file(&db, web, &format!("big-{i:02}.txt"), &big, None, NOW).await?;
        }
        let rest = "y".repeat(159_993);
        assert_eq!(
            put_file(&db, web, "rest.txt", &rest, None, NOW).await?,
            Put::New
        );
        let full = put_file(&db, web, "more.txt", "z", None, NOW).await;
        assert_eq!(
            full.err().map(|e| e.0.message),
            Some("Its files hold at most 4 MB in all, and the others hold 4 MB already: remove those it no longer needs first (`fctl autopilot files rm <name>`)".to_owned())
        );
        // In place of one, only the others count.
        assert_eq!(
            put_file(&db, web, "watch.sh", "echo 33", None, NOW).await?,
            Put::Replaced
        );
        assert!(
            put_file(&db, web, "watch.sh", "echo 333", None, NOW)
                .await
                .is_err()
        );
        let listed = files(&db, web).await?;
        assert_eq!(listed.len(), 17);
        assert_eq!(listed.first().map(|f| f.name.as_str()), Some("big-00.txt"));
        assert!(listed.iter().all(|f| f.content.is_none()));
        let all: i64 = listed.iter().map(|f| f.size).sum();
        assert_eq!(all, 4_000_000);
        assert!(remove_file(&db, web, "rest.txt").await?);
        assert!(!remove_file(&db, web, "rest.txt").await?);
        assert!(file(&db, web, "rest.txt").await?.is_none());
        Ok(())
    }

    /// Two writes at once that each fit alone, but not together: the room
    /// is checked as each writes, so one of them is refused.
    #[wasm_bindgen_test]
    async fn files_racing_for_the_last_room_dont_both_fit() -> AppResult<()> {
        let db = testing::database();
        autopilot(&db).await?;
        let web = "prj_web";
        let big = "x".repeat(256_000);
        for i in 0..15 {
            put_file(&db, web, &format!("big-{i:02}.txt"), &big, None, NOW).await?;
        }
        let half = "h".repeat(100_000);
        let (a, b) = futures::join!(
            put_file(&db, web, "a.txt", &half, None, NOW),
            put_file(&db, web, "b.txt", &half, None, NOW)
        );
        assert_eq!(u8::from(a.is_ok()) + u8::from(b.is_ok()), 1);
        let all: i64 = files(&db, web).await?.iter().map(|f| f.size).sum();
        assert_eq!(all, 3_940_000);
        // And at most so many files, whatever their size.
        let db = testing::database();
        autopilot(&db).await?;
        for i in 0..ap::MAX_FILES {
            put_file(&db, web, &format!("n-{i:03}"), "1", None, NOW).await?;
        }
        let many = put_file(&db, web, "one-more", "1", None, NOW).await;
        assert!(
            many.err()
                .is_some_and(|e| e.0.message.starts_with("It keeps at most 100 files"))
        );
        Ok(())
    }
}
