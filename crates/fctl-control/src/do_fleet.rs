//! FleetObject: one Durable Object per instance.
//!
//! It holds every host's control connection, assigns queued sessions to hosts
//! with free capacity, answers credential requests (serializing OAuth
//! refreshes), runs Claude sign-in jobs on hosts, and fans out live updates to
//! dashboard feeds.

use crate::crypto;
use crate::ctx::now_ms;
use crate::internal::{
    self, Activity, ClaudeUsage, ControlState, DiskNews, Drain, DrainStop, DrainStopped,
    FeedIdentity, LiveRunners, LoginCode, LoginStart, NotifySession, RunnerChanged, RunnerIdent,
    RunnerRemoved, Schedule, Stop, WorkspacesChanged,
};
use crate::spec;
use fctl_domain::image::HostImages;
use fctl_domain::reconcile::{self, Known, Unassigned};
use fctl_domain::schedule::{Home, Slot, TokenWait, Tried, Unready, Wait};
use fctl_proto::api::{ClaudeLoginJob, ClaudeLoginState, FeedServer, Placement};
use fctl_proto::event::{Notice, NoticeLevel};
use fctl_proto::microvm::FEATURE_MICROVMS;
use fctl_proto::runner::{
    ClaudeLoginUpdate, CredentialKind, DriverInfo, FEATURE_DRIVERS, FEATURE_REVIEWS,
    FEATURE_SNAPSHOTS, FEATURE_TRIAGE, FleetToHost, HostHello, HostSessionReport, HostToFleet,
    RunnerClaudeToken, SandboxLimits, StopReason,
};
use fctl_proto::session::{GithubAccess, RunnerRef, SessionStatus};
use fctl_proto::{ApiError, ErrorCode, LoginJobId, RunnerId, SessionId};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashSet;
use worker::{
    DurableObject, Env, Request, Response, Result, SqlStorage, SqlStorageValue, State, WebSocket,
    WebSocketIncomingMessage, WebSocketPair, durable_object,
};

const TAG_FEED: &str = "feed";
/// How often an open feed's access is checked again, on its pings: once
/// its person signed out, was disabled, or lost a workspace, project or
/// instance role, it shows what they see now within this long.
const FEED_CHECK_MS: i64 = 60_000;
/// A feed whose access wasn't checked for this long (it stopped pinging,
/// which the app does every 25 seconds) closes at the next message to it,
/// and reconnects through the Worker, which checks it.
const FEED_STALE_MS: i64 = 5 * 60_000;
/// Close codes for feeds: their token no longer signs anyone in, and their
/// access wasn't checked for a while.
const CLOSE_NO_ACCESS: u16 = 4403;
const CLOSE_RECHECK: u16 = 4000;

/// The answer to a host's credential request.
struct Credentials {
    claude: Option<fctl_proto::runner::ClaudeCredential>,
    github: Option<fctl_proto::runner::GithubCredential>,
    github_read: Option<fctl_proto::runner::GithubCredential>,
}
/// Starting a session may be attempted this many times before it fails.
const MAX_ATTEMPTS: i64 = 5;
/// A runner that stays away this long loses its sessions.
const RUNNER_GRACE_MS: i64 = 10 * 60 * 1000;
/// A runner whose control connection carried nothing for this long, four
/// of its heartbeats, is offline, whatever its socket says: a laptop gone
/// to sleep, or a network that dropped without closing the connection,
/// can leave the socket open for a long time.
const SILENT_MS: i64 = fctl_domain::autopilot::RUNNER_SILENT_MS;
/// The close code of a runner's connection FleetObject gave up on for its
/// silence: its host connects again once it can.
const CLOSE_SILENT: u16 = 4008;
/// How long a resumed session waits for the runner that has its sandbox,
/// while that runner is busy, before it starts on another one in a new
/// sandbox (without its conversation).
const HOME_WAIT_MS: i64 = 10 * 60 * 1000;
/// How long a session that a runner couldn't start stays out of dispatch
/// while FleetDO looks for another runner that could run it: should the
/// look never end (the object restarted), dispatch takes it then.
const LOOKING_MS: i64 = 60_000;
/// Which runner has a session's sandbox is forgotten after this long without
/// a run: hosts remove stopped sandboxes long before (`keep_stopped_hours`).
const HOME_KEEP_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const TICK_MS: i64 = 30_000;

/// `ALTER TABLE … ADD COLUMN` only when the column is missing.
fn add_column(sql: &SqlStorage, table: &str, column: &str, ty: &str) {
    #[derive(Deserialize)]
    struct Col {
        name: String,
    }
    let cols: Vec<Col> = sql
        .exec(&format!("PRAGMA table_info({table})"), None)
        .and_then(|c| c.to_array::<Col>())
        .unwrap_or_default();
    if !cols.is_empty()
        && !cols.iter().any(|c| c.name == column)
        && let Err(e) = sql.exec(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {ty}"),
            None,
        )
    {
        worker::console_error!("migration {table}.{column}: {e}");
    }
}

fn runner_tag(id: &str) -> String {
    format!("runner:{id}")
}

/// The tag of a person's feed sockets.
fn feed_user_tag(user_id: &str) -> String {
    format!("feed:{user_id}")
}

/// What of runners a feed's person sees.
fn feed_view(ident: &FeedIdentity) -> crate::model::RunnerView<'_> {
    crate::model::RunnerView {
        user_id: Some(&ident.user_id),
        workspaces: (!ident.admin).then_some(ident.workspaces.as_slice()),
        admin_of: (!ident.admin).then_some(ident.admin_of.as_slice()),
    }
}

async fn user_row(
    db: &worker::D1Database,
    id: &str,
) -> crate::error::AppResult<Option<crate::model::UserRow>> {
    crate::db::q(
        db,
        &format!(
            "SELECT {} FROM users u WHERE u.id = ?",
            crate::model::user_columns("u")
        ),
        &[crate::db::s(id)],
    )?
    .first()
    .await
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RunnerSocket {
    id: String,
    name: String,
    since: i64,
    /// While it waits for an admin of its workspace to approve it, as its
    /// welcome says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<fctl_proto::runner::PendingApproval>,
    /// The SHA-256 of the runner token it connected with, which its
    /// heartbeats check again (`RunnerIdent::token_hash`). Absent from
    /// connections an older Worker accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token_hash: Option<String>,
    /// FleetObject closed it, as nothing came through it for a while
    /// ([`SILENT_MS`]): what still comes through it as it closes changes
    /// nothing, and its host says hello again on a new one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    silent: bool,
}

#[derive(Deserialize)]
struct QueueRow {
    session_id: String,
    attempts: f64,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    enqueued_at: f64,
    /// Its last runner declined it, or handed it back, because its driver
    /// isn't ready: unlike after other declines, a resume goes back there.
    #[serde(default)]
    driver_declined: Option<f64>,
    /// Building its spec failed this many times in a row, in a way that may
    /// pass. Unlike declines, these leave it its runner.
    #[serde(default)]
    spec_failures: Option<f64>,
    /// Why it waits, in a word (`Wait::kind`), as demand counts it.
    #[serde(default)]
    wait: Option<String>,
    /// The runners that couldn't start it (JSON, [`tried_from`]).
    #[serde(default)]
    tried: Option<String>,
}

/// The runners that couldn't start a session, as the queue and its runs
/// keep them (JSON).
fn tried_from(json: Option<&str>) -> Vec<Tried> {
    json.and_then(|j| serde_json::from_str(j).ok())
        .unwrap_or_default()
}

/// `tried` as the queue and its runs keep it: none for none.
fn tried_value(tried: &[Tried]) -> SqlStorageValue {
    SqlStorageValue::from(
        (!tried.is_empty())
            .then(|| serde_json::to_string(tried).ok())
            .flatten(),
    )
}

impl QueueRow {
    /// Whether its last runner declined it for its driver.
    fn declined_for_driver(&self) -> bool {
        self.driver_declined.is_some_and(|d| d > 0.0)
    }

    /// [`declined_for_driver`](Self::declined_for_driver) for the row that
    /// queues it again, which keeps it.
    fn driver_declined(&self) -> SqlStorageValue {
        iv(i64::from(self.declined_for_driver()))
    }

    /// The runners that couldn't start it, which it doesn't go to again.
    fn tried(&self) -> Vec<Tried> {
        tried_from(self.tried.as_deref())
    }
}

#[derive(Deserialize)]
struct AssignRow {
    session_id: String,
    runner_id: String,
    accepted: f64,
}

#[derive(Deserialize)]
struct LiveRow {
    id: String,
    name: String,
    hello: Option<String>,
    connected: f64,
    last_seen: Option<f64>,
    #[serde(default)]
    memory_available_mb: Option<f64>,
    #[serde(default)]
    disk_available_mb: Option<f64>,
    #[serde(default)]
    draining_since: Option<f64>,
    #[serde(default)]
    drained_by: Option<String>,
    /// Its enrollment token removes it once it has been offline this long.
    #[serde(default)]
    remove_after_ms: Option<f64>,
    /// The sessions its last heartbeat reported (JSON).
    #[serde(default)]
    sessions: Option<String>,
    /// Its microVM settings have it take sessions before other runners.
    #[serde(default)]
    microvms_first: Option<f64>,
}

impl LiveRow {
    /// Whether FleetObject has its control connection now, and heard from
    /// it lately: one that went silent is offline ([`SILENT_MS`]).
    fn online(&self, fleet: &FleetObject) -> bool {
        self.connected > 0.0 && !self.silent(now_ms()) && fleet.runner_socket(&self.id).is_some()
    }

    /// Nothing came from it for [`SILENT_MS`] as of `now`.
    fn silent(&self, now: i64) -> bool {
        self.last_seen.is_some_and(|t| now - t as i64 >= SILENT_MS)
    }

    /// How long before `now` it was last heard from.
    fn heard_ago(&self, now: i64) -> i64 {
        now - self.last_seen.map_or(now, |t| t as i64)
    }
}

/// A runner's disk, as FleetObject has it.
#[derive(Default)]
struct DiskState {
    /// Free MiB, as its last heartbeat said.
    free_mb: Option<u64>,
    /// What its host keeps free (MiB), as its hello said.
    min_free_mb: Option<u64>,
    told: fctl_domain::disk::Told,
}

/// The runner among `candidates` that takes a session that wants `want`,
/// with its project's `labels`, going back to `home` (and waiting for it,
/// while busy, when `wait`): its id and name, or why none can now.
fn pick_from(
    candidates: &[&Candidate],
    want: &spec::SessionWants,
    labels: &[String],
    home: Option<&str>,
    wait: bool,
) -> std::result::Result<(String, String), Wait> {
    let slots: Vec<Slot<'_>> = candidates.iter().map(|c| c.slot(want)).collect();
    let home = home
        .and_then(|id| candidates.iter().find(|c| c.id == id))
        .map(|c| Home {
            id: &c.id,
            name: &c.name,
            wait,
        });
    let chosen =
        fctl_domain::schedule::pick(&slots, labels, want.size, &want.image, home, want.review)?;
    let name = candidates
        .iter()
        .find(|c| c.id == chosen.id)
        .map(|c| c.name.clone())
        .unwrap_or_default();
    Ok((chosen.id.to_owned(), name))
}

/// The runner of `candidates` a session that wants `want` starts on, or
/// why it waits: `home` has its sandbox, which it waits for while `wait`.
///
/// With a snapshot to restore, a resume doesn't wait for a busy runner
/// that has its sandbox: it starts as it was where a host restores
/// snapshots and can take it now, the runner with its sandbox first, which
/// has more (`crate::snapshots`). While those are busy, it waits for them
/// as long as it would for its sandbox's runner (`wait`), rather than start
/// elsewhere without its conversation; then, and where none could take it,
/// it waits, or starts, as any other.
fn pick_runner(
    candidates: &[Candidate],
    want: &spec::SessionWants,
    labels: &[String],
    home: Option<&str>,
    wait: bool,
) -> std::result::Result<(String, String), Wait> {
    if want.snapshot {
        // One in a bucket of its runner's own, a runner whose host reads it
        // there: with that bucket, under the same prefix.
        let location = want.snapshot_location.as_deref();
        let restoring: Vec<&Candidate> = candidates
            .iter()
            .filter(|c| {
                home == Some(c.id.as_str())
                    || (c.snapshots
                        && location
                            .is_none_or(|l| c.snapshot_bucket.as_ref().is_some_and(|b| b.holds(l))))
            })
            .collect();
        match pick_from(&restoring, want, labels, home, false) {
            Ok(picked) => return Ok(picked),
            Err(Wait::Busy) if wait => return Err(Wait::Busy),
            Err(_) => {}
        }
    }
    let all: Vec<&Candidate> = candidates.iter().collect();
    pick_from(&all, want, labels, home, wait)
}

/// Of `candidates`, those that didn't fail to start the session (`tried`).
fn untried(candidates: Vec<Candidate>, tried: &[Tried]) -> Vec<Candidate> {
    candidates
        .into_iter()
        .filter(|c| !tried.iter().any(|t| t.runner_id == c.id))
        .collect()
}

/// Whether the labels a session needs now (`labels`) are its project's
/// until it has waited long enough, after which any runner takes it.
fn labels_fall_back(want: &spec::SessionWants, labels: &[String]) -> bool {
    want.fallback_minutes.is_some() && !labels.is_empty()
}

/// A connected runner, as scheduling sees it.
struct Candidate {
    id: String,
    name: String,
    capacity: u32,
    active: u32,
    labels: Vec<String>,
    sandbox: Option<SandboxLimits>,
    draining: bool,
    /// Its free disk is below what its host keeps.
    low_disk: bool,
    image: Option<String>,
    allowed_images: Option<Vec<String>>,
    allowed_builds: Option<Vec<String>>,
    /// Its host runs review agents' sessions.
    reviews: bool,
    /// The driver its host uses and why it can't start sandboxes now, as
    /// its host last said; `None` while it can, and from hosts that don't
    /// keep saying ([`FEATURE_DRIVERS`]), whose word may be old.
    unready: Option<(String, String)>,
    /// The Claude token its host keeps for its owner, as it last said:
    /// `None` from hosts too old to keep one.
    claude_token: Option<RunnerClaudeToken>,
    /// The workspaces whose sessions it runs.
    serves: Serves,
    /// Its pool packs sessions onto the busiest runner with room.
    packed: bool,
    /// Its host restores session snapshots ([`FEATURE_SNAPSHOTS`]), and the
    /// bucket it keeps them in, under its prefix, if it has one of its own.
    snapshots: bool,
    snapshot_bucket: Option<fctl_domain::snapshots::Bucket>,
    /// Its microVM settings have it take sessions before other runners.
    first: bool,
}

/// Whose sessions a runner runs, and the pool it is in, as D1 had it at
/// the last dispatch.
#[derive(Clone, Debug, Default)]
struct Serves {
    /// Who registered it.
    owner: Option<String>,
    /// The workspaces it runs sessions of, each with whether it runs only
    /// its owner's there.
    workspaces: Vec<(String, bool)>,
    /// The pool it enrolled in: its labels, which the runner carries, and
    /// whether it packs sessions.
    pool_labels: Vec<String>,
    packed: bool,
}

impl Serves {
    /// Whether it takes a session that wants `want`: one of its workspace
    /// that runs as someone it runs sessions for there. Whether its host
    /// keeps the token of a session whose person keeps theirs on their
    /// runners is for [`Candidate::slot`].
    fn takes(&self, want: &spec::SessionWants) -> bool {
        self.workspaces.iter().any(|(w, personal)| {
            *w == want.workspace_id
                && fctl_domain::schedule::runs_for(
                    self.owner.as_deref(),
                    *personal,
                    want.person.as_deref(),
                    fctl_domain::schedule::only_theirs(want.own_runners, want.on_runners),
                )
        })
    }

    /// Whether it runs any sessions of `workspace_id`.
    fn runs(&self, workspace_id: &str) -> bool {
        self.workspaces.iter().any(|(w, _)| w == workspace_id)
    }
}

impl Candidate {
    /// Whether its host keeps its owner's Claude token.
    fn keeps_token(&self) -> bool {
        self.claude_token.is_some_and(|t| t.kept())
    }

    /// As the scheduler sees it, for a session that wants `want`: one whose
    /// person keeps their Claude token on their runners goes only to those
    /// that keep it.
    fn slot(&self, want: &spec::SessionWants) -> Slot<'_> {
        Slot {
            id: &self.id,
            name: &self.name,
            online: true,
            enabled: true,
            serves: self.serves.takes(want) && (!want.on_runners || self.keeps_token()),
            capacity: self.capacity,
            active: self.active,
            labels: &self.labels,
            sandbox: self.sandbox,
            draining: self.draining,
            low_disk: self.low_disk,
            images: HostImages {
                own: self.image.as_deref(),
                allowed: self.allowed_images.as_deref(),
                builds: self.allowed_builds.as_deref(),
            },
            reviews: self.reviews,
            unready: self
                .unready
                .as_ref()
                .map(|(driver, why)| Unready { driver, why }),
            packed: self.packed,
            first: self.first,
        }
    }
}

#[derive(Deserialize)]
struct LoginRow {
    runner_id: Option<String>,
    user_id: String,
    /// The runners that may run it, in the order to try them (JSON), and
    /// whom it is for (JSON `UserRef`): it goes on to the next of them
    /// when its runner's driver turns out not to be ready. Absent from
    /// sign-ins started before they were kept.
    #[serde(default)]
    runners: Option<String>,
    #[serde(default)]
    user: Option<String>,
    /// The runners it went to whose driver turned out not to be ready
    /// (JSON), and why the first of them couldn't run it, which it fails
    /// with when no other can.
    #[serde(default)]
    tried: Option<String>,
    #[serde(default)]
    first_error: Option<String>,
}

fn sv(s: &str) -> SqlStorageValue {
    SqlStorageValue::from(s)
}

/// What a runner of a pool announced in its hello, as its pool keeps it
/// (`enrollment_tokens.shape`).
fn pool_shape(hello: &HostHello, now: i64) -> fctl_proto::api::PoolShape {
    fctl_proto::api::PoolShape {
        capacity: hello.capacity,
        cpus: hello.cpus,
        memory_mb: hello.memory_mb,
        sandbox: hello.sandbox,
        image: hello.image.clone(),
        allowed_images: hello.allowed_images.clone(),
        allowed_builds: hello.allowed_builds.clone(),
        driver: hello.driver.clone(),
        version: hello.version.clone(),
        labels: hello.labels.clone(),
        reviews: hello.features.iter().any(|f| f == FEATURE_REVIEWS),
        keeps_token: hello.claude_token.is_some_and(|t| t.kept()),
        seen_at: now,
    }
}

fn iv(n: i64) -> SqlStorageValue {
    SqlStorageValue::from(n)
}

#[durable_object]
pub struct FleetObject {
    state: State,
    env: Env,
    sql: SqlStorage,
    /// Credentials being refreshed right now (serializes OAuth refreshes).
    refreshing: RefCell<HashSet<String>>,
    dispatching: RefCell<bool>,
    /// runner id → the workspaces it serves, read from D1 before each
    /// dispatch.
    runner_workspaces: RefCell<std::collections::HashMap<String, Serves>>,
    /// The workspaces where runners that enrolled wait for approval, read
    /// with them: a session that no runner takes says so.
    waiting_workspaces: RefCell<HashSet<String>>,
    /// The pools with labels, read with them: a session whose project asks
    /// for labels names the pool that has them as it waits.
    named_pools: RefCell<Vec<crate::pools::NamedPool>>,
    /// session id → when it last asked for credentials
    /// (`fctl_domain::throttle`).
    credential_asks: RefCell<std::collections::HashMap<String, std::collections::VecDeque<i64>>>,
}

impl DurableObject for FleetObject {
    fn new(state: State, env: Env) -> Self {
        let sql = state.storage().sql();
        for stmt in [
            "CREATE TABLE IF NOT EXISTS queue (session_id TEXT PRIMARY KEY, enqueued_at INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, not_before INTEGER NOT NULL DEFAULT 0)",
            "CREATE TABLE IF NOT EXISTS assignments (session_id TEXT PRIMARY KEY, runner_id TEXT NOT NULL, assigned_at INTEGER NOT NULL, accepted INTEGER NOT NULL DEFAULT 0, run_id TEXT)",
            "CREATE TABLE IF NOT EXISTS runners (id TEXT PRIMARY KEY, name TEXT NOT NULL, hello TEXT, connected INTEGER NOT NULL DEFAULT 0, last_seen INTEGER, sessions TEXT)",
            "CREATE TABLE IF NOT EXISTS logins (job_id TEXT PRIMARY KEY, runner_id TEXT, user_id TEXT NOT NULL, created_at INTEGER NOT NULL)",
            // The runner that last took each session: it keeps the session's
            // sandbox, so a resume goes back to it.
            "CREATE TABLE IF NOT EXISTS sandboxes (session_id TEXT PRIMARY KEY, runner_id TEXT NOT NULL, since INTEGER NOT NULL)",
            // Sessions stopped because their runner stayed away: they carry
            // on if it comes back with them.
            "CREATE TABLE IF NOT EXISTS stopped_away (session_id TEXT PRIMARY KEY, runner_id TEXT NOT NULL, since INTEGER NOT NULL)",
            // Sessions people moved off a runner (`move_session`): they
            // start on any other, until they have.
            "CREATE TABLE IF NOT EXISTS moved_off (session_id TEXT PRIMARY KEY, runner_id TEXT NOT NULL, since INTEGER NOT NULL)",
            // When the alarm last ticked, and since when it has ticked
            // without a gap: the time a runner that may be removed counts
            // as offline (`fctl_domain::enrollment::watching_since`).
            "CREATE TABLE IF NOT EXISTS watch (key TEXT PRIMARY KEY, at INTEGER NOT NULL)",
        ] {
            if let Err(e) = sql.exec(stmt, None) {
                worker::console_error!("fleet schema: {e}");
            }
        }
        // Columns added after the first release. A failing statement throws past
        // Rust (workers-rs does not catch every SQL error), so check first.
        add_column(&sql, "assignments", "run_id", "TEXT");
        // Set once FleetDO asked its runner to stop the session: a decline
        // that crosses that ask doesn't queue it again.
        add_column(&sql, "assignments", "stopping", "INTEGER");
        // The session's attempts when it was assigned, which a decline adds
        // to, and the runner that had its sandbox then, which a runner that
        // hands it back for its driver gives the home back to.
        add_column(&sql, "assignments", "attempts", "INTEGER");
        add_column(&sql, "assignments", "home_before", "TEXT");
        // Why a queued session waits, as it last said.
        add_column(&sql, "queue", "reason", "TEXT");
        // Set when its runner declined it for its driver (`driver_declined`).
        add_column(&sql, "queue", "driver_declined", "INTEGER");
        // How many times in a row building its spec failed (`spec_failures`).
        add_column(&sql, "queue", "spec_failures", "INTEGER");
        // Why it waits, in a word (`Wait::kind`), which demand counts.
        add_column(&sql, "queue", "wait", "TEXT");
        // The runners that couldn't start it since it was queued, and why
        // (JSON `Vec<schedule::Tried>`), which it doesn't go to again: the
        // queue's, and the run's, for a decline to add to.
        add_column(&sql, "queue", "tried", "TEXT");
        add_column(&sql, "assignments", "tried", "TEXT");
        // Its session heard that its runner has been away a minute
        // (`ControlState::runner_away`): when.
        add_column(&sql, "assignments", "away_told", "INTEGER");
        // When FleetDO first asked its runner to stop the session: one whose
        // runner hasn't stopped it a minute later is let go (`stop_overdue`).
        add_column(&sql, "assignments", "stopping_at", "INTEGER");
        add_column(&sql, "runners", "memory_available_mb", "INTEGER");
        add_column(&sql, "runners", "disk_available_mb", "INTEGER");
        // Set while the runner drains: since when, and the admin who drained
        // it (JSON), or none when its host did.
        add_column(&sql, "runners", "draining_since", "INTEGER");
        add_column(&sql, "runners", "drained_by", "TEXT");
        // Set for a runner whose enrollment token removes it once offline
        // this long (milliseconds), as it said when it connected.
        add_column(&sql, "runners", "remove_after_ms", "INTEGER");
        // What its sessions were told about its disk (JSON,
        // `fctl_domain::disk::Told`).
        add_column(&sql, "runners", "disk_told", "TEXT");
        // What its host said last of its microVMs, with every one (JSON,
        // `MicrovmReport`), and whether its settings have it go first.
        add_column(&sql, "runners", "microvms", "TEXT");
        add_column(&sql, "runners", "microvms_first", "INTEGER");
        // What a sign-in needs to go on to another runner (`LoginRow`).
        add_column(&sql, "logins", "runners", "TEXT");
        add_column(&sql, "logins", "user", "TEXT");
        add_column(&sql, "logins", "tried", "TEXT");
        add_column(&sql, "logins", "first_error", "TEXT");
        Self {
            state,
            env,
            sql,
            refreshing: RefCell::new(HashSet::new()),
            dispatching: RefCell::new(false),
            runner_workspaces: RefCell::new(std::collections::HashMap::new()),
            waiting_workspaces: RefCell::new(HashSet::new()),
            named_pools: RefCell::new(Vec::new()),
            credential_asks: RefCell::new(std::collections::HashMap::new()),
        }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let path = req.path();
        let method = req.method();
        let result: std::result::Result<serde_json::Value, ApiError> = match (method, path.as_str())
        {
            (worker::Method::Get, "/runner") => return self.accept_runner(&req),
            (worker::Method::Get, "/feed") => return self.accept_feed(&req).await,
            (worker::Method::Get, "/runners") => Ok(serde_json::json!(self.live_runners())),
            (worker::Method::Post, "/schedule") => match req.json::<Schedule>().await {
                Ok(b) => self.schedule(b).await,
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/stop") => match req.json::<Stop>().await {
                Ok(b) => self.stop(b).await,
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/move") => match req.json::<internal::Move>().await {
                Ok(b) => self
                    .move_session(&b.session_id)
                    .await
                    .map(|m| serde_json::json!(m)),
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/workspaces-changed") => {
                match req.json::<WorkspacesChanged>().await {
                    Ok(b) => {
                        self.workspaces_changed(&b.user_ids).await;
                        Ok(serde_json::json!({ "ok": true }))
                    }
                    Err(e) => Err(ApiError::bad_request(e.to_string())),
                }
            }
            (worker::Method::Post, "/runner-changed") => match req.json::<RunnerChanged>().await {
                Ok(b) => {
                    if b.approved {
                        self.approved(&b.runner_id);
                        // It has a say in its pool now: what it announced
                        // as it connected counts once it goes offline.
                        if let Some(hello) = self.hello_of(&b.runner_id)
                            && let Ok(db) = self.env.d1("DB")
                            && let Err(e) = crate::pools::keep_shape(
                                &db,
                                &b.runner_id,
                                &pool_shape(&hello, now_ms()),
                            )
                            .await
                        {
                            worker::console_error!(
                                "keeping the shape of {}'s pool: {}",
                                b.runner_id,
                                e.0.message
                            );
                        }
                    }
                    self.stop_unserved(&b.runner_id).await;
                    self.feed_runner(&b.runner_id).await;
                    self.dispatch().await;
                    Ok(serde_json::json!({ "ok": true }))
                }
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/runner-microvms") => {
                match req.json::<internal::RunnerMicrovms>().await {
                    Ok(b) => {
                        self.microvms_changed(&b.runner_id, b.settings, None).await;
                        self.feed_runner(&b.runner_id).await;
                        self.dispatch().await;
                        Ok(serde_json::json!({ "ok": true }))
                    }
                    Err(e) => Err(ApiError::bad_request(e.to_string())),
                }
            }
            (worker::Method::Post, "/microvms-report") => {
                match req.json::<internal::MicrovmsReportOf>().await {
                    Ok(b) => Ok(serde_json::json!(self.microvms_report(&b.runner_id))),
                    Err(e) => Err(ApiError::bad_request(e.to_string())),
                }
            }
            (worker::Method::Post, "/sweep") => {
                let forgot = self.sweep().await;
                Ok(serde_json::json!({ "removed": forgot }))
            }
            (worker::Method::Post, "/runner-removed") => match req.json::<RunnerRemoved>().await {
                Ok(b) => {
                    self.removed(&b.runner_id, &b.reason).await;
                    Ok(serde_json::json!({ "ok": true }))
                }
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/notify-session") => match req.json::<NotifySession>().await {
                Ok(b) => {
                    self.feed_session(&b.session);
                    Ok(serde_json::json!({ "ok": true }))
                }
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/activity") => match req.json::<Activity>().await {
                Ok(b) => {
                    self.feed_activity(b);
                    Ok(serde_json::json!({ "ok": true }))
                }
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/usage") => match req.json::<ClaudeUsage>().await {
                Ok(b) => {
                    self.feed_usage(b);
                    Ok(serde_json::json!({ "ok": true }))
                }
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/homes") => match req.json::<internal::Homes>().await {
                Ok(b) => self.homes(&b.runner_id).map(|h| serde_json::json!(h)),
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/demand") => match req.json::<internal::DemandOf>().await {
                Ok(b) => self.demand(b).await.map(|d| serde_json::json!(d)),
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/demand-all") => {
                self.demand_all().await.map(|d| serde_json::json!(d))
            }
            (worker::Method::Post, "/pool-changed") => {
                match req.json::<internal::PoolChanged>().await {
                    Ok(b) => {
                        self.pool_changed(&b.token_id).await;
                        Ok(serde_json::json!({ "ok": true }))
                    }
                    Err(e) => Err(ApiError::bad_request(e.to_string())),
                }
            }
            (worker::Method::Post, "/sandbox") => match req.json::<internal::SandboxOf>().await {
                Ok(b) => self
                    .sandbox_at(&b.session_id)
                    .await
                    .map(|a| serde_json::json!(a)),
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/drain") => match req.json::<Drain>().await {
                Ok(b) => self.drain(b).await,
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/runner-disabled") => {
                match req.json::<serde_json::Value>().await {
                    Ok(b) => {
                        let id = b
                            .get("runner_id")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        for ws in self.state.get_websockets_with_tag(&runner_tag(&id)) {
                            let _ = ws.close(Some(4003), Some("runner disabled or token rotated"));
                        }
                        let _ = self.sql.exec(
                            "UPDATE runners SET connected = 0 WHERE id = ?",
                            Some(vec![sv(&id)]),
                        );
                        // Its sessions' uplinks too: they connect again with
                        // a token that works, or not at all.
                        for a in self.assigned_to_runner(&id) {
                            self.close_uplink(&a.session_id, &id).await;
                        }
                        Ok(serde_json::json!({ "ok": true }))
                    }
                    Err(e) => Err(ApiError::bad_request(e.to_string())),
                }
            }
            (worker::Method::Post, "/login/start") => match req.json::<LoginStart>().await {
                Ok(b) => self.login_start(b),
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            (worker::Method::Post, "/login/code") => match req.json::<LoginCode>().await {
                Ok(b) => self.login_code(b),
                Err(e) => Err(ApiError::bad_request(e.to_string())),
            },
            _ => Err(ApiError::not_found("Fleet endpoint")),
        };
        match result {
            Ok(v) => internal::do_json(&v),
            Err(e) => internal::do_error(&e),
        }
    }

    async fn websocket_message(
        &self,
        ws: WebSocket,
        message: WebSocketIncomingMessage,
    ) -> Result<()> {
        let WebSocketIncomingMessage::String(text) = message else {
            return Ok(());
        };
        if self.state.get_tags(&ws).iter().any(|t| t == TAG_FEED) {
            if text.contains("\"ping\"") {
                let _ = ws.send_with_str(r#"{"type":"pong"}"#);
                if let Ok(Some(ident)) = ws.deserialize_attachment::<FeedIdentity>() {
                    let now = now_ms();
                    if now - ident.checked_at.unwrap_or_default() >= FEED_CHECK_MS {
                        self.recheck_feed(&ws, ident, now).await;
                    }
                }
            }
        } else if let Ok(Some(rs)) = ws.deserialize_attachment::<RunnerSocket>() {
            if rs.silent {
                return Ok(());
            }
            match serde_json::from_str::<HostToFleet>(&text) {
                Ok(msg) => self.on_runner(&ws, &rs, msg).await,
                Err(e) => worker::console_error!("bad runner message: {e}"),
            }
        }
        Ok(())
    }

    async fn websocket_close(
        &self,
        ws: WebSocket,
        _code: usize,
        _reason: String,
        _clean: bool,
    ) -> Result<()> {
        self.on_close(&ws).await;
        Ok(())
    }

    async fn websocket_error(&self, ws: WebSocket, _error: worker::Error) -> Result<()> {
        self.on_close(&ws).await;
        Ok(())
    }

    async fn alarm(&self) -> Result<Response> {
        let now = now_ms();
        self.drop_silent(now).await;
        self.remove_gone_runners(now).await;
        self.expire_offline_runners(now).await;
        self.let_go_of_moves(now).await;
        self.dispatch().await;
        // Keep ticking while there is something to wait for.
        if self.has_pending_work() {
            let _ = self.state.storage().set_alarm(TICK_MS).await;
        }
        Response::ok("ok")
    }
}

impl FleetObject {
    async fn on_close(&self, ws: &WebSocket) {
        // One closed for its silence is offline already, since it was
        // last heard from (`drop_silent`).
        if let Ok(Some(rs)) = ws.deserialize_attachment::<RunnerSocket>()
            && !rs.silent
        {
            let still = self
                .state
                .get_websockets_with_tag(&runner_tag(&rs.id))
                .into_iter()
                .any(|w| &w != ws);
            if !still {
                let now = now_ms();
                let _ = self.sql.exec(
                    "UPDATE runners SET connected = 0, last_seen = ? WHERE id = ?",
                    Some(vec![iv(now), sv(&rs.id)]),
                );
                self.feed_runner(&rs.id).await;
                self.ensure_alarm().await;
            }
        }
    }

    // ───────────────────────────── connections ─────────────────────────────

    fn accept_runner(&self, req: &Request) -> Result<Response> {
        let Some(ident) = crate::http::header(req, internal::HDR_RUNNER)
            .and_then(|h| serde_json::from_str::<RunnerIdent>(&h).ok())
        else {
            return internal::do_error(&ApiError::new(
                ErrorCode::Unauthorized,
                "No runner identity",
            ));
        };
        for old in self.state.get_websockets_with_tag(&runner_tag(&ident.id)) {
            let _ = old.close(Some(4000), Some("replaced by a newer connection"));
        }
        let pair = WebSocketPair::new()?;
        let tag = runner_tag(&ident.id);
        self.state
            .accept_websocket_with_tags(&pair.server, &[tag.as_str()]);
        pair.server.serialize_attachment(&RunnerSocket {
            id: ident.id.clone(),
            name: ident.name.clone(),
            since: now_ms(),
            pending: ident.pending.clone(),
            token_hash: ident.token_hash.clone(),
            silent: false,
        })?;
        let _ = self.sql.exec(
            "INSERT INTO runners (id, name, connected, last_seen, remove_after_ms) VALUES (?, ?, 1, ?, ?) \
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, connected = 1, last_seen = excluded.last_seen, \
             remove_after_ms = excluded.remove_after_ms",
            Some(vec![
                sv(&ident.id),
                sv(&ident.name),
                iv(now_ms()),
                SqlStorageValue::from(ident.remove_after_ms),
            ]),
        );
        Response::from_websocket(pair.client)
    }

    async fn accept_feed(&self, req: &Request) -> Result<Response> {
        let Some(ident) = crate::http::header(req, internal::HDR_VIEWER)
            .and_then(|h| serde_json::from_str::<FeedIdentity>(&h).ok())
        else {
            return internal::do_error(&ApiError::new(
                ErrorCode::Unauthorized,
                "No viewer identity",
            ));
        };
        let pair = WebSocketPair::new()?;
        let user_tag = feed_user_tag(&ident.user_id);
        self.state
            .accept_websocket_with_tags(&pair.server, &[TAG_FEED, user_tag.as_str()]);
        pair.server.serialize_attachment(&ident)?;
        let runners = self.runners_for(&ident).await.unwrap_or_default();
        let hello = FeedServer::Hello {
            runners,
            server_time: now_ms(),
        };
        if let Ok(text) = serde_json::to_string(&hello) {
            pair.server.send_with_str(&text)?;
        }
        Response::from_websocket(pair.client)
    }

    fn runner_socket(&self, runner_id: &str) -> Option<WebSocket> {
        self.state
            .get_websockets_with_tag(&runner_tag(runner_id))
            .into_iter()
            .last()
    }

    fn send_runner(&self, runner_id: &str, msg: &FleetToHost) -> bool {
        match (self.runner_socket(runner_id), serde_json::to_string(msg)) {
            (Some(ws), Ok(text)) => ws.send_with_str(&text).is_ok(),
            _ => false,
        }
    }

    fn live_rows(&self) -> Vec<LiveRow> {
        self.sql
            .exec(
                "SELECT id, name, hello, connected, last_seen, memory_available_mb, disk_available_mb, draining_since, drained_by, remove_after_ms, sessions, microvms_first FROM runners",
                None,
            )
            .and_then(|c| c.to_array::<LiveRow>())
            .unwrap_or_default()
    }

    fn live_runners(&self) -> LiveRunners {
        let mut out = LiveRunners::default();
        for r in self.live_rows() {
            if r.online(self) {
                out.online.push(r.id.clone());
                out.free.insert(
                    r.id.clone(),
                    internal::Free {
                        memory_mb: r.memory_available_mb.map(|m| m as u64),
                        disk_mb: r.disk_available_mb.map(|d| d as u64),
                    },
                );
            }
            if let Some(since) = r.draining_since {
                out.drains.insert(
                    r.id.clone(),
                    fctl_proto::api::RunnerDrain {
                        since: since as i64,
                        by: r
                            .drained_by
                            .as_deref()
                            .and_then(|b| serde_json::from_str(b).ok()),
                    },
                );
            }
            if let Some(t) = r.last_seen {
                out.last_seen.insert(r.id, t as i64);
            }
        }
        out
    }

    async fn runner_rows(&self) -> std::result::Result<Vec<crate::model::RunnerRow>, ApiError> {
        let db = self
            .env
            .d1("DB")
            .map_err(|e| ApiError::internal(e.to_string()))?;
        crate::db::q(
            &db,
            &format!("{} ORDER BY r.created_at", crate::model::RUNNER_SELECT),
            &[],
        )
        .map_err(|e| e.0)?
        .all()
        .await
        .map_err(|e| e.0)
    }

    /// The runners a feed's person sees: those of their workspaces and
    /// their own, or all of them for instance admins.
    async fn runners_for(
        &self,
        ident: &FeedIdentity,
    ) -> std::result::Result<Vec<fctl_proto::api::Runner>, ApiError> {
        let rows = self.runner_rows().await?;
        let live = self.live_runners();
        let view = feed_view(ident);
        Ok(rows
            .iter()
            .filter(|r| r.visible_to(&view))
            .map(|r| r.to_runner(&live, &view))
            .collect())
    }

    async fn ensure_alarm(&self) {
        if let Ok(None) = self.state.storage().get_alarm().await {
            let _ = self.state.storage().set_alarm(TICK_MS).await;
        }
    }

    fn has_pending_work(&self) -> bool {
        #[derive(Deserialize)]
        struct C {
            n: f64,
        }
        let count = |sql: &str| {
            self.sql
                .exec(sql, None)
                .and_then(|c| c.to_array::<C>())
                .ok()
                .and_then(|r| r.first().map(|c| c.n))
                .unwrap_or(0.0)
        };
        count("SELECT COUNT(*) AS n FROM queue") > 0.0
            // Sessions on runners that are offline, or that may go silent.
            || count("SELECT COUNT(*) AS n FROM assignments") > 0.0
            // A runner that goes once offline long enough, while it is.
            || self
                .live_rows()
                .iter()
                .any(|r| r.remove_after_ms.is_some() && !r.online(self))
    }

    /// Since when the alarm has ticked without a gap, as of a tick now
    /// (`fctl_domain::enrollment::watching_since`), which it records.
    fn watching_since(&self, now: i64) -> i64 {
        #[derive(Deserialize)]
        struct At {
            at: f64,
        }
        let get = |key: &str| {
            self.sql
                .exec("SELECT at FROM watch WHERE key = ?", Some(vec![sv(key)]))
                .and_then(|c| c.to_array::<At>())
                .ok()
                .and_then(|r| r.first().map(|a| a.at as i64))
        };
        let since = fctl_domain::enrollment::watching_since(get("tick"), get("since"), now);
        for (key, at) in [("tick", now), ("since", since)] {
            let _ = self.sql.exec(
                "INSERT INTO watch (key, at) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET at = excluded.at",
                Some(vec![sv(key), iv(at)]),
            );
        }
        since
    }

    /// Removes the runners whose enrollment token removes them once they
    /// have been offline long enough, and that have been, while FleetObject
    /// watched: a deploy or an outage of the control plane doesn't count,
    /// so their hosts get the whole window to connect again. D1 decides, as
    /// the runner goes there; the hourly job removes those it never saw.
    async fn remove_gone_runners(&self, now: i64) {
        let watching = self.watching_since(now);
        let due: Vec<LiveRow> = self
            .live_rows()
            .into_iter()
            .filter(|r| {
                !r.online(self)
                    && r.remove_after_ms.is_some_and(|after| {
                        fctl_domain::enrollment::removal_due(
                            after as i64,
                            r.last_seen.map(|t| t as i64),
                            watching,
                            now,
                        )
                    })
            })
            .collect();
        if due.is_empty() {
            return;
        }
        let Ok(db) = self.env.d1("DB") else { return };
        #[derive(Deserialize)]
        struct Gone {
            name: String,
            workspace_id: Option<String>,
            #[serde(deserialize_with = "crate::db::int")]
            minutes: i64,
        }
        for r in due {
            // Its host may have connected again while the runners before it
            // went: not while it is connected, and only while D1 hasn't
            // heard from it since either, so that a hello that gets in
            // first keeps it.
            let Some(fresh) = self.live_rows().into_iter().find(|x| x.id == r.id) else {
                continue;
            };
            if fresh.online(self) {
                continue;
            }
            let seen = fresh.last_seen.map_or(0, |t| t as i64);
            let gone: Vec<Gone> = match crate::db::q(
                &db,
                "DELETE FROM runners WHERE id = ?1 AND remove_offline_after_minutes IS NOT NULL \
                 AND COALESCE(last_seen_at, 0) <= ?2 \
                 RETURNING name, workspace_id, remove_offline_after_minutes AS minutes",
                &[crate::db::s(&r.id), crate::db::n(seen)],
            ) {
                Ok(q) => match q.all().await {
                    Ok(g) => g,
                    Err(e) => {
                        worker::console_error!("removing runner {}: {}", r.id, e.0.message);
                        continue;
                    }
                },
                Err(_) => continue,
            };
            let Some(g) = gone.into_iter().next() else {
                self.not_removed(&db, &r.id).await;
                continue;
            };
            let offline = fctl_domain::enrollment::minutes(u32::try_from(g.minutes).unwrap_or(1));
            self.removed(
                &r.id,
                &format!(
                    "Its runner {} was offline for {offline}, and was removed.",
                    g.name
                ),
            )
            .await;
            let data = serde_json::json!({ "name": g.name, "by": "fctl", "offline": true });
            if let Err(e) = crate::housekeeping::audit_runner(
                &db,
                now,
                "workspace.runner_removed",
                &r.id,
                g.workspace_id.as_deref(),
                data,
            )
            .await
            {
                worker::console_error!("auditing runner {}: {}", r.id, e.0.message);
            }
            worker::console_log!("{} was offline for {offline}: removed it", g.name);
        }
    }

    /// A runner `remove_gone_runners` found due kept its row, and why: it is
    /// gone already (someone removed it, and FleetObject may not have heard),
    /// when everything of it here goes too; it no longer goes when offline,
    /// when nothing here waits for it any more; or D1 heard from it since,
    /// when it is back.
    async fn not_removed(&self, db: &worker::D1Database, runner_id: &str) {
        #[derive(Deserialize)]
        struct Row {
            #[serde(deserialize_with = "crate::db::opt_int", default)]
            minutes: Option<i64>,
        }
        let row: Vec<Row> = match crate::db::q(
            db,
            "SELECT remove_offline_after_minutes AS minutes FROM runners WHERE id = ?",
            &[crate::db::s(runner_id)],
        ) {
            Ok(q) => match q.all().await {
                Ok(r) => r,
                Err(_) => return,
            },
            Err(_) => return,
        };
        match row.first() {
            None => self.removed(runner_id, "Its runner was removed.").await,
            Some(Row { minutes: None }) => {
                let _ = self.sql.exec(
                    "UPDATE runners SET remove_after_ms = NULL WHERE id = ?",
                    Some(vec![sv(runner_id)]),
                );
            }
            Some(_) => {}
        }
    }

    /// Removes everything FleetObject has of the runners among `ids` whose
    /// row D1 no longer has: they were removed, and FleetObject wasn't told
    /// (`api::runners::removed` failed). D1 not answering removes nothing.
    /// Returns how many went.
    async fn forget_removed(&self, ids: &[String]) -> usize {
        #[derive(Deserialize)]
        struct Id {
            id: String,
        }
        let Ok(db) = self.env.d1("DB") else { return 0 };
        let Ok(json) = serde_json::to_string(ids) else {
            return 0;
        };
        let existing: Vec<Id> = match crate::db::q(
            &db,
            "SELECT id FROM runners WHERE id IN (SELECT value FROM json_each(?))",
            &[crate::db::s(&json)],
        ) {
            Ok(q) => match q.all().await {
                Ok(rows) => rows,
                Err(e) => {
                    worker::console_error!("checking which runners are gone: {}", e.0.message);
                    return 0;
                }
            },
            Err(_) => return 0,
        };
        let mut forgot = 0;
        for id in ids {
            if existing.iter().all(|e| &e.id != id) {
                self.removed(id, "Its runner was removed.").await;
                forgot += 1;
            }
        }
        forgot
    }

    /// The hourly sweep: forgets the runners FleetObject has while they are
    /// offline whose row D1 no longer has. Connected ones it lets go at
    /// their next heartbeat (`in_d1`).
    async fn sweep(&self) -> usize {
        let offline: Vec<String> = self
            .live_rows()
            .into_iter()
            .filter(|r| !r.online(self))
            .map(|r| r.id)
            .collect();
        if offline.is_empty() {
            return 0;
        }
        self.forget_removed(&offline).await
    }

    /// Whether D1 still has runner `id`; `None` when it didn't answer.
    async fn runner_in_d1(&self, id: &str) -> Option<bool> {
        let db = self.env.d1("DB").ok()?;
        let found: Option<crate::db::Count> = crate::db::q(
            &db,
            "SELECT COUNT(*) AS n FROM runners WHERE id = ?",
            &[crate::db::s(id)],
        )
        .ok()?
        .first()
        .await
        .ok()?;
        Some(found.is_some_and(|c| c.n > 0))
    }

    /// Writes what a runner's connection says to its row in D1, and says
    /// whether the row is there: `Some(false)` once the runner was removed,
    /// so that a connection that got in as it went (its token checked just
    /// before its row was deleted), or that FleetObject wasn't told of,
    /// doesn't stay. `None` when D1 doesn't answer, which proves nothing.
    async fn in_d1(&self, sql: &str, params: &[crate::db::Val]) -> Option<bool> {
        let db = self.env.d1("DB").ok()?;
        let changed = crate::db::q(&db, sql, params).ok()?.run().await;
        match changed {
            Ok(n) => Some(n > 0),
            Err(e) => {
                worker::console_error!("noting a runner's connection in D1: {}", e.0.message);
                None
            }
        }
    }

    /// Whether the session waits in the queue (a message or a resume queued
    /// it again while its last run was still assigned).
    fn queued(&self, session_id: &str) -> bool {
        self.sql
            .exec(
                "SELECT session_id, attempts FROM queue WHERE session_id = ?",
                Some(vec![sv(session_id)]),
            )
            .and_then(|c| c.to_array::<QueueRow>())
            .map(|r| !r.is_empty())
            .unwrap_or(false)
    }

    // ───────────────────────────── runner messages ─────────────────────────────

    async fn on_runner(&self, ws: &WebSocket, rs: &RunnerSocket, msg: HostToFleet) {
        let now = now_ms();
        let _ = self.sql.exec(
            "UPDATE runners SET last_seen = ?, connected = 1 WHERE id = ?",
            Some(vec![iv(now), sv(&rs.id)]),
        );
        // Each runner's heartbeats notice the others that went silent.
        self.drop_silent(now).await;
        match msg {
            HostToFleet::Hello(hello) => self.on_hello(ws, rs, *hello, now).await,
            HostToFleet::Heartbeat(hb) => {
                let disk = self.disk_state(&rs.id);
                let sessions = serde_json::to_string(&hb.sessions).unwrap_or_else(|_| "[]".into());
                let mib =
                    |v: Option<u64>| SqlStorageValue::from(v.and_then(|v| i64::try_from(v).ok()));
                let _ = self.sql.exec(
                    "UPDATE runners SET sessions = ?, memory_available_mb = ?, disk_available_mb = ? WHERE id = ?",
                    Some(vec![
                        sv(&sessions),
                        mib(hb.memory_available_mb),
                        mib(hb.disk_available_mb),
                        sv(&rs.id),
                    ]),
                );
                // Persist liveness in D1 now and then (every heartbeat is fine: one write per 15 s),
                // while the runner is enabled, with the token it connected with.
                let kept = match rs.token_hash.as_deref() {
                    Some(hash) => {
                        self.in_d1(
                            "UPDATE runners SET last_seen_at = ? WHERE id = ? AND enabled = 1 AND token_hash = ?",
                            &[crate::db::n(now), crate::db::s(&rs.id), crate::db::s(hash)],
                        )
                        .await
                    }
                    None => {
                        self.in_d1(
                            "UPDATE runners SET last_seen_at = ? WHERE id = ? AND enabled = 1",
                            &[crate::db::n(now), crate::db::s(&rs.id)],
                        )
                        .await
                    }
                };
                if kept == Some(false) {
                    if self.runner_in_d1(&rs.id).await == Some(false) {
                        self.removed(&rs.id, "Its runner was removed.").await;
                    } else {
                        // Disabled, or given a new token, since it
                        // connected, also when the call that says so
                        // (`/runner-disabled`) didn't come: this connection
                        // gets nothing more. Its sessions' uplinks close at
                        // their next check (`SessionObject::recheck_uplink`).
                        let _ = ws.close(Some(4003), Some("runner disabled or token rotated"));
                    }
                    return;
                }
                self.stop_idle_if_draining(&rs.id, &hb.sessions).await;
                // The alarm notices should this runner go silent with them.
                if !hb.sessions.is_empty() {
                    self.ensure_alarm().await;
                }
                let token_changed = self.note_claude_token(&rs.id, hb.claude_token).await;
                let drivers_changed = self.note_drivers(&rs.id, hb.drivers).await;
                let store_changed = self.note_snapshot_store(&rs.id, hb.snapshot_store).await;
                let capacity_changed = self.note_capacity(&rs.id, hb.capacity).await;
                let microvms_changed = self.note_microvms(&rs.id, hb.microvms).await;
                let (told, tell) = fctl_domain::disk::heard(
                    &disk.told,
                    &rs.name,
                    hb.disk_available_mb,
                    disk.min_free_mb,
                    now,
                );
                if told != disk.told {
                    let _ = self.sql.exec(
                        "UPDATE runners SET disk_told = ? WHERE id = ?",
                        Some(vec![
                            sv(&serde_json::to_string(&told).unwrap_or_default()),
                            sv(&rs.id),
                        ]),
                    );
                }
                self.tell_disk(&rs.id, tell).await;
                // The runners list says when a runner takes no new sessions
                // for its disk, when it is nearly out, and when it takes them
                // again, why its driver isn't ready, why its bucket refused a
                // snapshot, and its owner sees whether it keeps their Claude
                // token.
                let room = |free| fctl_domain::disk::room(free, disk.min_free_mb);
                if token_changed
                    || drivers_changed
                    || store_changed
                    || capacity_changed
                    || microvms_changed
                    || room(hb.disk_available_mb) != room(disk.free_mb)
                {
                    self.feed_runner(&rs.id).await;
                }
                self.dispatch().await;
            }
            HostToFleet::StartResult {
                session_id,
                accepted,
                error,
                unready,
            } => {
                let unready = unready == Some(true);
                self.on_start_result(rs, &session_id, accepted, error, unready, now)
                    .await;
            }
            HostToFleet::SessionEnded {
                session_id,
                status,
                reason,
                run_id,
            } => {
                // A report from an earlier run must not end a newer one.
                #[derive(Deserialize)]
                struct R {
                    runner_id: String,
                    run_id: Option<String>,
                }
                let current: Option<R> = self
                    .sql
                    .exec(
                        "SELECT runner_id, run_id FROM assignments WHERE session_id = ?",
                        Some(vec![sv(session_id.as_str())]),
                    )
                    .and_then(|c| c.to_array::<R>())
                    .ok()
                    .and_then(|r| r.into_iter().next());
                let stale = reconcile::ended_earlier(
                    &rs.id,
                    run_id.as_deref(),
                    current.as_ref().map(|c| reconcile::Current {
                        runner_id: &c.runner_id,
                        run_id: c.run_id.as_deref(),
                    }),
                );
                let queued_again = self.queued(session_id.as_str());
                // Unassigned, it ends only a run of this runner's, while
                // the runner still runs the session's workspace: another
                // runner's report about it, or one from a runner taken out
                // of the workspace since, changes nothing.
                let theirs = current.is_some()
                    || match self.env.d1("DB") {
                        Ok(db) => {
                            spec::session_row(&db, session_id.as_str())
                                .await
                                .ok()
                                .flatten()
                                .is_some_and(|row| row.runner_id.as_deref() == Some(rs.id.as_str()))
                                && matches!(
                                    spec::runner_serves(&db, &rs.id, session_id.as_str()).await,
                                    Ok(true)
                                )
                        }
                        Err(_) => false,
                    };
                // A run that ended stopped or failed, whatever else its
                // host says: what an agent says as it exits comes from its
                // sandbox, and a session a run of it no longer runs isn't
                // running, nor idle.
                let status = if status.is_terminal() {
                    status
                } else {
                    SessionStatus::Stopped
                };
                if stale || !theirs {
                    worker::console_log!("ignoring the end of an earlier run of {session_id}");
                } else {
                    let _ = self.sql.exec(
                        "DELETE FROM assignments WHERE session_id = ? AND runner_id = ?",
                        Some(vec![sv(session_id.as_str()), sv(&rs.id)]),
                    );
                    // Re-queued (resumed) meanwhile: free the slot, keep the new status.
                    if !queued_again {
                        self.session_control(&session_id, Some(status), reason, false)
                            .await;
                    }
                }
                self.dispatch().await;
            }
            HostToFleet::CredentialRequest {
                request_id,
                session_id,
                kind,
            } => {
                let reply = if self.may_ask(session_id.as_str(), now) {
                    self.credential(&rs.id, &session_id, kind, now).await
                } else {
                    Err(ApiError::new(
                        ErrorCode::RateLimited,
                        "This session asked for its credentials too often. It gets them again in a few minutes.",
                    ))
                };
                let msg = match reply {
                    Ok(c) => FleetToHost::Credential {
                        request_id,
                        claude: c.claude,
                        github: c.github,
                        github_read: c.github_read,
                        error: None,
                    },
                    Err(e) => FleetToHost::Credential {
                        request_id,
                        claude: None,
                        github: None,
                        github_read: None,
                        error: Some(e.message),
                    },
                };
                self.send_runner(&rs.id, &msg);
            }
            HostToFleet::ClaudeLogin { job_id, update } => {
                self.on_login_update(&rs.id, &job_id, update, now).await
            }
            HostToFleet::Pong => {}
        }
    }

    async fn on_hello(&self, ws: &WebSocket, rs: &RunnerSocket, hello: HostHello, now: i64) {
        // Back: should it go away again, its sessions hear of it again.
        let _ = self.sql.exec(
            "UPDATE assignments SET away_told = NULL WHERE runner_id = ?",
            Some(vec![sv(&rs.id)]),
        );
        let info = serde_json::to_string(&hello).unwrap_or_default();
        let sessions = serde_json::to_string(&hello.sessions).unwrap_or_else(|_| "[]".into());
        let _ = self.sql.exec(
            "UPDATE runners SET hello = ?, sessions = ?, connected = 1, last_seen = ? WHERE id = ?",
            Some(vec![sv(&info), sv(&sessions), iv(now), sv(&rs.id)]),
        );
        let kept = self
            .in_d1(
                "UPDATE runners SET info = ?, last_seen_at = ? WHERE id = ?",
                &[crate::db::s(&info), crate::db::n(now), crate::db::s(&rs.id)],
            )
            .await;
        if kept == Some(false) {
            self.removed(&rs.id, "Its runner was removed.").await;
            return;
        }
        // Its pool's shape, which its demand counts with once no runner of
        // it is online, so that it starts again from none.
        if let Ok(db) = self.env.d1("DB")
            && let Err(e) = crate::pools::keep_shape(&db, &rs.id, &pool_shape(&hello, now)).await
        {
            worker::console_error!("keeping the shape of {}'s pool: {}", rs.id, e.0.message);
        }
        if let Ok(text) = serde_json::to_string(&Self::welcome(rs, now)) {
            let _ = ws.send_with_str(&text);
        }
        // A host of microVMs runs them with its runner's settings.
        if hello.features.iter().any(|f| f == FEATURE_MICROVMS) {
            if let Some(report) = &hello.microvms {
                let _ = self.sql.exec(
                    "UPDATE runners SET microvms = ? WHERE id = ?",
                    Some(vec![
                        sv(&serde_json::to_string(report).unwrap_or_default()),
                        sv(&rs.id),
                    ]),
                );
            }
            // What D1 didn't say, the host goes on without: it keeps its own.
            match self.microvm_settings(&rs.id).await {
                Ok(settings) => self.microvms_changed(&rs.id, settings, Some(ws)).await,
                Err(e) => worker::console_error!("{}'s microVM settings: {e}", rs.name),
            }
        }
        self.reconcile(rs, &hello.sessions, now).await;
        self.stop_idle_if_draining(&rs.id, &hello.sessions).await;
        self.feed_runner(&rs.id).await;
        self.dispatch().await;
    }

    /// What a runner hears as it connects, and again once approved.
    fn welcome(rs: &RunnerSocket, now: i64) -> FleetToHost {
        FleetToHost::Welcome {
            runner: RunnerRef {
                id: RunnerId(rs.id.clone()),
                name: rs.name.clone(),
            },
            heartbeat_secs: 15,
            server_time: now,
            // Hosts that update themselves update to it.
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            pending: rs.pending.clone(),
        }
    }

    /// An admin approved a runner that waited: its connection no longer
    /// waits, and its host hears it takes sessions now. It got none
    /// before: it served no workspace until approved.
    fn approved(&self, runner_id: &str) {
        let now = now_ms();
        for ws in self.state.get_websockets_with_tag(&runner_tag(runner_id)) {
            let Ok(Some(mut rs)) = ws.deserialize_attachment::<RunnerSocket>() else {
                continue;
            };
            if rs.pending.take().is_none() {
                continue;
            }
            let _ = ws.serialize_attachment(&rs);
            if let Ok(text) = serde_json::to_string(&Self::welcome(&rs, now)) {
                let _ = ws.send_with_str(&text);
            }
        }
    }

    /// A runner is gone (removed, uninstalled, rejected, expired, or its
    /// workspace deleted): its connection and uplinks close, the sessions
    /// it ran stop now, saying `reason`, rather than once it has been away
    /// for ten minutes, every trace of it here goes, and feeds drop it.
    async fn removed(&self, runner_id: &str, reason: &str) {
        for ws in self.state.get_websockets_with_tag(&runner_tag(runner_id)) {
            let _ = ws.close(Some(4003), Some("runner removed"));
        }
        for a in self.assigned_to_runner(runner_id) {
            let _ = self.sql.exec(
                "DELETE FROM assignments WHERE session_id = ? AND runner_id = ?",
                Some(vec![sv(&a.session_id), sv(runner_id)]),
            );
            self.close_uplink(&a.session_id, runner_id).await;
            if !self.queued(&a.session_id) {
                self.runner_gone(
                    &SessionId(a.session_id.clone()),
                    format!("{reason} A message or a resume starts it on another runner."),
                )
                .await;
            }
        }
        for sql in [
            "DELETE FROM sandboxes WHERE runner_id = ?",
            "DELETE FROM stopped_away WHERE runner_id = ?",
            "DELETE FROM runners WHERE id = ?",
        ] {
            let _ = self.sql.exec(sql, Some(vec![sv(runner_id)]));
        }
        self.runner_workspaces.borrow_mut().remove(runner_id);
        let msg = FeedServer::RunnerRemoved {
            runner_id: RunnerId(runner_id.to_owned()),
        };
        if let Ok(text) = serde_json::to_string(&msg) {
            for (ws, _) in self.feed_sockets() {
                let _ = ws.send_with_str(&text);
            }
        }
        // Sessions that waited for it as their home start elsewhere.
        self.dispatch().await;
    }

    /// Keeps what a heartbeat says of the Claude token the runner's host
    /// keeps for its owner in the runner's hello, here and in D1, when it
    /// changed: its owner saved or removed it while the host ran. Hosts too
    /// old to keep one say nothing, which changes nothing. Returns whether
    /// it changed.
    async fn note_claude_token(&self, runner_id: &str, token: Option<RunnerClaudeToken>) -> bool {
        let Some(token) = token else { return false };
        self.change_hello(runner_id, |hello| {
            if hello.claude_token == Some(token) {
                return false;
            }
            hello.claude_token = Some(token);
            true
        })
        .await
    }

    /// Keeps what a heartbeat says of the bucket the runner's host keeps
    /// its sessions' snapshots in (an upload failed, or worked again) in
    /// the runner's hello, here and in D1. Older hosts say nothing.
    async fn note_snapshot_store(
        &self,
        runner_id: &str,
        store: Option<fctl_proto::runner::SnapshotStore>,
    ) -> bool {
        let Some(store) = store else { return false };
        self.change_hello(runner_id, |hello| {
            if hello.snapshot_store.as_ref() == Some(&store) {
                return false;
            }
            hello.snapshot_store = Some(store);
            true
        })
        .await
    }

    /// Notes a runner's drivers from a heartbeat that says them: the one it
    /// uses may have become ready, or stopped being, since its hello.
    /// Whether they changed.
    async fn note_drivers(&self, runner_id: &str, drivers: Option<Vec<DriverInfo>>) -> bool {
        let Some(drivers) = drivers else { return false };
        self.change_hello(runner_id, |hello| {
            if hello.drivers == drivers {
                return false;
            }
            hello.drivers = drivers;
            true
        })
        .await
    }

    /// Notes how many sessions a runner runs at once, from a heartbeat that
    /// says it: a host of microVMs follows its runner's settings. Whether
    /// it changed.
    async fn note_capacity(&self, runner_id: &str, capacity: Option<u32>) -> bool {
        let Some(capacity) = capacity else {
            return false;
        };
        self.change_hello(runner_id, |hello| {
            if hello.capacity == capacity {
                return false;
            }
            hello.capacity = capacity;
            true
        })
        .await
    }

    /// Keeps what a heartbeat says of a runner's microVMs: all of it here,
    /// for the runner's page, and its counts in the hello, for the runners
    /// list. Whether the counts changed.
    async fn note_microvms(
        &self,
        runner_id: &str,
        report: Option<fctl_proto::microvm::MicrovmReport>,
    ) -> bool {
        let Some(report) = report else { return false };
        let _ = self.sql.exec(
            "UPDATE runners SET microvms = ? WHERE id = ?",
            Some(vec![
                sv(&serde_json::to_string(&report).unwrap_or_default()),
                sv(runner_id),
            ]),
        );
        let summary = report.summary();
        self.change_hello(runner_id, |hello| {
            if hello.microvms.as_ref() == Some(&summary) {
                return false;
            }
            hello.microvms = Some(summary);
            true
        })
        .await
    }

    /// The settings of a runner's microVMs, from D1.
    /// A runner's microVM settings in D1: `None` where it has none, an
    /// error where D1 didn't say, which leaves its host with what it has.
    async fn microvm_settings(
        &self,
        runner_id: &str,
    ) -> std::result::Result<Option<fctl_proto::microvm::MicrovmSettings>, String> {
        #[derive(Deserialize)]
        struct Row {
            microvm_settings: Option<String>,
        }
        let db = self.env.d1("DB").map_err(|e| e.to_string())?;
        let row: Option<Row> = crate::db::q(
            &db,
            "SELECT microvm_settings FROM runners WHERE id = ?",
            &[crate::db::s(runner_id)],
        )
        .map_err(|e| e.0.message)?
        .first()
        .await
        .map_err(|e| e.0.message)?;
        match row.and_then(|r| r.microvm_settings) {
            None => Ok(None),
            Some(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|e| format!("its settings don't read: {e}")),
        }
    }

    /// Sends a runner's host its microVM settings, and places sessions with
    /// them: on `ws`, the connection that said hello, or the runner's.
    async fn microvms_changed(
        &self,
        runner_id: &str,
        settings: Option<fctl_proto::microvm::MicrovmSettings>,
        ws: Option<&WebSocket>,
    ) {
        let first = settings.as_ref().is_some_and(|s| s.first);
        let _ = self.sql.exec(
            "UPDATE runners SET microvms_first = ? WHERE id = ?",
            Some(vec![iv(i64::from(first)), sv(runner_id)]),
        );
        let msg = FleetToHost::Microvms { settings };
        match ws {
            Some(ws) => {
                if let Ok(text) = serde_json::to_string(&msg) {
                    let _ = ws.send_with_str(&text);
                }
            }
            None => {
                self.send_runner(runner_id, &msg);
            }
        }
    }

    /// What a runner's host said last of its microVMs.
    fn microvms_report(&self, runner_id: &str) -> internal::MicrovmsReport {
        #[derive(Deserialize)]
        struct Row {
            microvms: Option<String>,
        }
        let report = self
            .sql
            .exec(
                "SELECT microvms FROM runners WHERE id = ?",
                Some(vec![sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<Row>())
            .ok()
            .and_then(|rows| rows.into_iter().next())
            .and_then(|r| r.microvms)
            .and_then(|t| serde_json::from_str(&t).ok());
        internal::MicrovmsReport {
            report,
            connected: self.runner_socket(runner_id).is_some(),
        }
    }

    /// Changes the hello its host said last as `change` does, where that
    /// changes anything, here and in D1. Whether it did.
    async fn change_hello(
        &self,
        runner_id: &str,
        change: impl FnOnce(&mut HostHello) -> bool,
    ) -> bool {
        let Some(mut hello) = self.hello_of(runner_id) else {
            return false;
        };
        if !change(&mut hello) {
            return false;
        }
        let Ok(info) = serde_json::to_string(&hello) else {
            return false;
        };
        let _ = self.sql.exec(
            "UPDATE runners SET hello = ? WHERE id = ?",
            Some(vec![sv(&info), sv(runner_id)]),
        );
        if let Ok(db) = self.env.d1("DB")
            && let Ok(q) = crate::db::q(
                &db,
                "UPDATE runners SET info = ? WHERE id = ?",
                &[crate::db::s(&info), crate::db::s(runner_id)],
            )
        {
            let _ = q.run().await;
        }
        true
    }

    /// What a runner's host said last in its hello, and its heartbeats since.
    fn hello_of(&self, runner_id: &str) -> Option<HostHello> {
        #[derive(Deserialize)]
        struct R {
            hello: Option<String>,
        }
        self.sql
            .exec(
                "SELECT hello FROM runners WHERE id = ?",
                Some(vec![sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<R>())
            .ok()?
            .into_iter()
            .next()?
            .hello
            .and_then(|h| serde_json::from_str::<HostHello>(&h).ok())
    }

    /// Matches what the host reports with what we assigned to it.
    async fn reconcile(&self, rs: &RunnerSocket, reported: &[HostSessionReport], now: i64) {
        let runner_id = rs.id.as_str();
        let assigned: Vec<AssignRow> = self
            .sql
            .exec(
                "SELECT session_id, runner_id, accepted FROM assignments WHERE runner_id = ?",
                Some(vec![sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<AssignRow>())
            .unwrap_or_default();
        let reported_ids: HashSet<&str> = reported.iter().map(|r| r.session_id.as_str()).collect();
        // Assigned and accepted, but the host no longer has it: it was lost.
        // One queued again meanwhile keeps its new status.
        for a in &assigned {
            if a.accepted > 0.0 && !reported_ids.contains(a.session_id.as_str()) {
                let _ = self.sql.exec(
                    "DELETE FROM assignments WHERE session_id = ?",
                    Some(vec![sv(&a.session_id)]),
                );
                if self.queued(&a.session_id) {
                    continue;
                }
                self.session_control(
                    &SessionId(a.session_id.clone()),
                    Some(SessionStatus::Stopped),
                    Some("The runner restarted without this session's sandbox. Resume it to continue.".into()),
                    true,
                )
                .await;
            }
        }
        // Reported, but not assigned to it: the runner was away, or the
        // session was deleted, stopped or resumed elsewhere meanwhile.
        let assigned_ids: HashSet<&str> = assigned.iter().map(|a| a.session_id.as_str()).collect();
        let db = self.env.d1("DB");
        for r in reported {
            let id = r.session_id.as_str();
            if assigned_ids.contains(id) || !r.status.is_active() {
                continue;
            }
            // Without the session, the run is left alone until the next hello.
            let row = match &db {
                Ok(db) => spec::session_row(db, id).await.map_err(|e| e.0.message),
                Err(e) => Err(e.to_string()),
            };
            let row = match row {
                Ok(row) => row,
                Err(e) => {
                    worker::console_error!("reconciling {id} on {}: {e}", rs.name);
                    continue;
                }
            };
            let stopped_away = self.stopped_away(id, runner_id);
            // An earlier session of an autopilot's own, which a fresh one
            // took over from while this runner was away, doesn't carry on.
            let superseded = match (&db, row.as_ref()) {
                (Ok(db), Some(row)) if stopped_away && row.is_pilot() => {
                    let autopilot = row.autopilot_id.as_deref().unwrap_or_default();
                    crate::autopilots::superseded(db, autopilot, id)
                        .await
                        .unwrap_or_else(|e| {
                            worker::console_error!(
                                "reconciling {id} on {}: whether its autopilot moved on: {}",
                                rs.name,
                                e.0.message
                            );
                            false
                        })
                }
                _ => false,
            };
            let known = row.as_ref().map(|row| Known {
                runner_id: row.runner_id.as_deref(),
                status: row.status(),
                archived: row.archived,
                superseded,
            });
            let mut verdict = reconcile::unassigned(runner_id, known, stopped_away);
            // A runner that stopped serving the session's workspace while it
            // was away doesn't carry on with it there.
            if matches!(verdict, Unassigned::Keep | Unassigned::CarryOn)
                && let Ok(db) = &db
                && matches!(spec::runner_serves(db, runner_id, id).await, Ok(false))
            {
                self.unserved(runner_id, id).await;
                verdict = Unassigned::Stop(StopReason::Shutdown);
            }
            match verdict {
                Unassigned::Keep => {
                    let _ = self.sql.exec(
                        "INSERT OR REPLACE INTO assignments (session_id, runner_id, assigned_at, accepted) VALUES (?, ?, ?, 1)",
                        Some(vec![sv(id), sv(runner_id), iv(now)]),
                    );
                    self.set_home(id, runner_id, now);
                }
                Unassigned::CarryOn => self.carry_on(rs, r, now).await,
                Unassigned::Stop(reason) => {
                    let _ = self.sql.exec(
                        "DELETE FROM stopped_away WHERE session_id = ?",
                        Some(vec![sv(id)]),
                    );
                    self.send_runner(
                        runner_id,
                        &FleetToHost::StopSession {
                            session_id: r.session_id.clone(),
                            reason,
                            destroy: false,
                        },
                    );
                }
            }
        }
    }

    /// Whether the fleet stopped the session because `runner_id` stayed away.
    fn stopped_away(&self, session_id: &str, runner_id: &str) -> bool {
        #[derive(Deserialize)]
        struct R {
            runner_id: String,
        }
        self.sql
            .exec(
                "SELECT runner_id FROM stopped_away WHERE session_id = ?",
                Some(vec![sv(session_id)]),
            )
            .and_then(|c| c.to_array::<R>())
            .ok()
            .and_then(|r| r.into_iter().next())
            .is_some_and(|r| r.runner_id == runner_id)
    }

    /// The fleet stopped the session because its runner stayed away, and the
    /// runner is back with the agent still running: the session carries on
    /// there. The host's uplink, which may connect again now, brings what the
    /// agent did meanwhile, and the messages sent since.
    async fn carry_on(&self, rs: &RunnerSocket, r: &HostSessionReport, now: i64) {
        let id = r.session_id.as_str();
        // Resumed meanwhile, but no runner took it: this run gets the messages.
        let _ = self
            .sql
            .exec("DELETE FROM queue WHERE session_id = ?", Some(vec![sv(id)]));
        let _ = self.sql.exec(
            "DELETE FROM stopped_away WHERE session_id = ?",
            Some(vec![sv(id)]),
        );
        let _ = self.sql.exec(
            "INSERT OR REPLACE INTO assignments (session_id, runner_id, assigned_at, accepted) VALUES (?, ?, ?, 1)",
            Some(vec![sv(id), sv(&rs.id), iv(now)]),
        );
        self.set_home(id, &rs.id, now);
        // Uplinks connect only to the sessions of their runner.
        if let Ok(db) = self.env.d1("DB")
            && let Ok(q) = crate::db::q(
                &db,
                "UPDATE sessions SET runner_id = ?, updated_at = ? WHERE id = ?",
                &[crate::db::s(&rs.id), crate::db::n(now), crate::db::s(id)],
            )
            && let Err(e) = q.run().await
        {
            worker::console_error!("carrying {id} on: {}", e.0.message);
        }
        let notice = Notice::new(
            NoticeLevel::Info,
            "runner_back",
            format!(
                "Runner {} is back with the agent still running, so the session carries on there.",
                rs.name
            ),
        );
        if let Ok(stub) = internal::session_stub(&self.env, id) {
            let (disk, _) = self.disk_for(&rs.id, &rs.name);
            let done: std::result::Result<serde_json::Value, _> = internal::post(
                &stub,
                "/control",
                &ControlState {
                    status: Some(r.status),
                    runner: Some(RunnerRef {
                        id: RunnerId(rs.id.clone()),
                        name: rs.name.clone(),
                    }),
                    notice: Some(notice),
                    disk,
                    ..Default::default()
                },
            )
            .await;
            if let Err(e) = done {
                worker::console_error!("carrying {id} on: {}", e.0.message);
            }
        }
        worker::console_log!("{id} carries on: {} is back", rs.name);
    }

    fn assigned_to_runner(&self, runner_id: &str) -> Vec<AssignRow> {
        self.sql
            .exec(
                "SELECT session_id, runner_id, accepted FROM assignments WHERE runner_id = ?",
                Some(vec![sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<AssignRow>())
            .unwrap_or_default()
    }

    /// Stops the sessions `runner_id` runs that it no longer may (it was
    /// taken out of their workspace, its owner left it or was disabled, or
    /// their person keeps their sessions there on their own runners), so
    /// that they resume on a runner that runs them.
    async fn stop_unserved(&self, runner_id: &str) {
        let Ok(db) = self.env.d1("DB") else { return };
        for a in self.assigned_to_runner(runner_id) {
            match spec::runner_serves(&db, runner_id, &a.session_id).await {
                Ok(false) => {}
                Ok(true) => continue,
                Err(e) => {
                    worker::console_error!(
                        "checking {} on {runner_id}: {}",
                        a.session_id,
                        e.0.message
                    );
                    continue;
                }
            }
            self.unserved(runner_id, &a.session_id).await;
            self.send_runner(
                runner_id,
                &FleetToHost::StopSession {
                    session_id: SessionId(a.session_id.clone()),
                    reason: StopReason::Shutdown,
                    destroy: false,
                },
            );
        }
    }

    /// Takes a session from a runner that no longer runs it
    /// (`spec::runner_serves`): it stops now, whatever the host does, and
    /// resumes elsewhere; the runner's uplink to it closes. Its host is
    /// asked to stop the run.
    async fn unserved(&self, runner_id: &str, session_id: &str) {
        let _ = self.sql.exec(
            "DELETE FROM assignments WHERE session_id = ? AND runner_id = ?",
            Some(vec![sv(session_id), sv(runner_id)]),
        );
        let _ = self.sql.exec(
            "DELETE FROM sandboxes WHERE session_id = ? AND runner_id = ?",
            Some(vec![sv(session_id), sv(runner_id)]),
        );
        let _ = self.sql.exec(
            "DELETE FROM stopped_away WHERE session_id = ?",
            Some(vec![sv(session_id)]),
        );
        let id = SessionId(session_id.to_owned());
        if !self.queued(session_id) {
            self.session_control(
                &id,
                Some(SessionStatus::Stopped),
                Some(
                    "Its runner no longer runs this session. A message or a resume starts it on another one."
                        .into(),
                ),
                true,
            )
            .await;
        }
        self.close_uplink(session_id, runner_id).await;
    }

    /// Closes `runner_id`'s uplink to a session.
    async fn close_uplink(&self, session_id: &str, runner_id: &str) {
        if let Ok(stub) = internal::session_stub(&self.env, session_id) {
            let r: std::result::Result<serde_json::Value, _> = internal::post(
                &stub,
                "/close-uplink",
                &internal::CloseUplink {
                    runner_id: runner_id.to_owned(),
                },
            )
            .await;
            if let Err(e) = r {
                worker::console_error!("closing the uplink of {session_id}: {}", e.0.message);
            }
        }
    }

    /// `unready`: the runner declined it, or handed it back, because its
    /// driver isn't ready, so a resume still goes back to it once it is.
    /// Declined for that, or because the runner was full or low on disk
    /// (`schedule::passes`), it tries again in a while, there or elsewhere.
    /// Declined or handed back for anything else (an image the runner
    /// can't pull, a sandbox that doesn't start there), it goes to another
    /// runner that can run it, and fails when there is none.
    async fn on_start_result(
        &self,
        runner: &RunnerSocket,
        session_id: &SessionId,
        accepted: bool,
        error: Option<String>,
        unready: bool,
        now: i64,
    ) {
        let runner_id = runner.id.as_str();
        // Only the runner the session was given answers for it: another
        // one's answer, late or made up, leaves it alone.
        if !self.assigned_to(session_id.as_str(), runner_id) {
            worker::console_log!("ignoring an answer for {session_id} from a runner it isn't on");
            return;
        }
        if accepted {
            let _ = self.sql.exec(
                "UPDATE assignments SET accepted = 1 WHERE session_id = ? AND runner_id = ?",
                Some(vec![sv(session_id.as_str()), sv(runner_id)]),
            );
            self.set_home(session_id.as_str(), runner_id, now);
            // A new run: one left on a runner that was away stops if it comes back.
            let _ = self.sql.exec(
                "DELETE FROM stopped_away WHERE session_id = ?",
                Some(vec![sv(session_id.as_str())]),
            );
            return;
        }
        // The run it declines, as dispatch recorded it: the queue's row went
        // as it was assigned.
        #[derive(Deserialize, Default)]
        struct Run {
            #[serde(default)]
            accepted: f64,
            #[serde(default)]
            stopping: Option<f64>,
            #[serde(default)]
            attempts: Option<f64>,
            #[serde(default)]
            home_before: Option<String>,
            #[serde(default)]
            tried: Option<String>,
        }
        let run = self
            .sql
            .exec(
                "SELECT accepted, stopping, attempts, home_before, tried FROM assignments WHERE session_id = ? AND runner_id = ?",
                Some(vec![sv(session_id.as_str()), sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<Run>())
            .ok()
            .and_then(|r| r.into_iter().next())
            .unwrap_or_default();
        let _ = self.sql.exec(
            "DELETE FROM assignments WHERE session_id = ?",
            Some(vec![sv(session_id.as_str())]),
        );
        // Handed back once its driver stopped being ready, or because its
        // sandbox couldn't be made or started there: it accepted the
        // session, which made it the session's home, but a session that had
        // no sandbox there has none now either, so its home is the one it
        // had before.
        if run.accepted > 0.0 {
            match run.home_before.as_deref() {
                Some(home) if home == runner_id => {}
                Some(home) => self.set_home(session_id.as_str(), home, now),
                None => {
                    let _ = self.sql.exec(
                        "DELETE FROM sandboxes WHERE session_id = ? AND runner_id = ?",
                        Some(vec![sv(session_id.as_str()), sv(runner_id)]),
                    );
                }
            }
        }
        // Declined, or handed back, after someone stopped it: it stays
        // stopped, unless a message or a resume queued it again since.
        if run.stopping.is_some_and(|s| s > 0.0) {
            if !self.queued(session_id.as_str()) {
                self.session_control(
                    session_id,
                    Some(SessionStatus::Stopped),
                    Some("Stopped before it started".into()),
                    true,
                )
                .await;
            }
            self.dispatch().await;
            return;
        }
        // Its earlier declines count: the run's, or the queue's when it was
        // queued again meanwhile. So do the runners that couldn't start it,
        // which it doesn't go to again: this one with them, unless it
        // declined for something that passes (`again`): its driver, which
        // takes it back once ready, or being full or low on disk, which
        // FleetDO learns of only from heartbeats.
        #[derive(Deserialize)]
        struct A {
            attempts: f64,
            #[serde(default)]
            tried: Option<String>,
        }
        let queued = self
            .sql
            .exec(
                "SELECT attempts, tried FROM queue WHERE session_id = ?",
                Some(vec![sv(session_id.as_str())]),
            )
            .and_then(|c| c.to_array::<A>())
            .ok()
            .and_then(|r| r.into_iter().next());
        let queued_attempts = queued.as_ref().map_or(0, |a| a.attempts as i64);
        let attempts = queued_attempts.max(run.attempts.unwrap_or(0.0) as i64);
        let reason = error.unwrap_or_else(|| "The runner declined the session".into());
        let again = unready || fctl_domain::schedule::passes(&reason);
        let this = Tried {
            runner_id: runner_id.to_owned(),
            name: runner.name.clone(),
            reason: reason.clone(),
        };
        let mut tried = tried_from(run.tried.as_deref());
        for t in tried_from(queued.as_ref().and_then(|a| a.tried.as_deref())) {
            tried = fctl_domain::schedule::tried_on(tried, t);
        }
        if !again {
            tried = fctl_domain::schedule::tried_on(tried, this.clone());
        }
        // Out of attempts, it fails, saying why each runner couldn't start it.
        if attempts + 1 >= MAX_ATTEMPTS {
            let why = match (tried.is_empty(), again) {
                (true, _) => reason,
                (false, false) => fctl_domain::schedule::couldnt_start(&tried),
                (false, true) => fctl_domain::schedule::couldnt_start(
                    &fctl_domain::schedule::tried_on(tried, this),
                ),
            };
            let _ = self.sql.exec(
                "DELETE FROM queue WHERE session_id = ?",
                Some(vec![sv(session_id.as_str())]),
            );
            self.session_control(session_id, Some(SessionStatus::Failed), Some(why), true)
                .await;
            return;
        }
        // For its driver, it tries again in a while, and goes back there
        // once it is ready; for room, it tries again in a while too, there
        // or elsewhere; otherwise it goes to another runner now.
        let (not_before, said) = if again {
            let backoff = 5_000 * (1 << attempts.min(5));
            (now + backoff, format!("Retrying: {reason}"))
        } else {
            (now, fctl_domain::schedule::tries_another(&this))
        };
        // Back in the queue before anything is awaited, so that a stop
        // meanwhile finds it there and takes it out; held back from dispatch
        // while FleetDO looks for another runner that could run it.
        let held = if again { not_before } else { now + LOOKING_MS };
        let _ = self.sql.exec(
            "INSERT INTO queue (session_id, enqueued_at, attempts, not_before, driver_declined, tried) VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT (session_id) DO UPDATE SET attempts = excluded.attempts, not_before = excluded.not_before, driver_declined = excluded.driver_declined, tried = excluded.tried",
            Some(vec![
                sv(session_id.as_str()),
                iv(now),
                iv(attempts + 1),
                iv(held),
                iv(i64::from(unready)),
                tried_value(&tried),
            ]),
        );
        if !again {
            let none_left = self.none_left(session_id.as_str(), &tried, now).await;
            // Stopped meanwhile: it stays stopped.
            if !self.queued(session_id.as_str()) {
                return;
            }
            // No other runner could run it now, busy or not: it fails
            // rather than wait, saying why each runner couldn't start it.
            if none_left {
                self.fail_tried(session_id.as_str(), &tried).await;
                return;
            }
            let _ = self.sql.exec(
                "UPDATE queue SET not_before = ? WHERE session_id = ?",
                Some(vec![iv(not_before), sv(session_id.as_str())]),
            );
        }
        self.session_control(session_id, Some(SessionStatus::Queued), Some(said), true)
            .await;
        if !again {
            self.dispatch().await;
        }
        self.ensure_alarm().await;
    }

    /// Whether no runner online but those that couldn't start the session
    /// (`tried`) could run it, busy or not (`Wait::rules_out`), so that it
    /// fails rather than wait. Not when D1 doesn't answer: dispatch looks
    /// again.
    async fn none_left(&self, session_id: &str, tried: &[Tried], now: i64) -> bool {
        let Ok(db) = self.env.d1("DB") else {
            return false;
        };
        let want = match spec::session_wants(&db, &[session_id], now).await {
            Ok(mut wants) => wants.remove(session_id),
            Err(e) => {
                worker::console_error!("reading what {session_id} wants: {}", e.0.message);
                None
            }
        };
        let Some(want) = want else {
            return false;
        };
        self.load_runner_workspaces(&db).await;
        let labels = want.labels_at(now, now);
        let off = self.moved_off(session_id);
        match self.pick_runner(&want, labels, None, false, tried, off.as_deref()) {
            Ok(_) => false,
            Err(wait) => wait.rules_out(labels_fall_back(&want, labels)),
        }
    }

    /// Fails a queued session that couldn't start on the runners it
    /// `tried`, and that no other runner could run now: not one that left
    /// the queue meanwhile, which someone stopped.
    async fn fail_tried(&self, session_id: &str, tried: &[Tried]) {
        let was_queued = self
            .sql
            .exec(
                "DELETE FROM queue WHERE session_id = ? RETURNING session_id",
                Some(vec![sv(session_id)]),
            )
            .and_then(|c| c.to_array::<serde_json::Value>())
            .is_ok_and(|r| !r.is_empty());
        if !was_queued {
            return;
        }
        self.session_control(
            &SessionId(session_id.to_owned()),
            Some(SessionStatus::Failed),
            Some(fctl_domain::schedule::couldnt_start(tried)),
            true,
        )
        .await;
    }

    /// Takes the runners whose connection is open but carried nothing for
    /// [`SILENT_MS`] offline, as of when they were last heard from, as if
    /// it had closed then: their sessions stop once that was ten minutes
    /// ago, or a minute for those someone stopped (`expire_offline_runners`).
    /// The connection closes, so that a host that comes back says hello on
    /// a new one, and what was decided about its sessions meanwhile holds
    /// (`reconcile`).
    async fn drop_silent(&self, now: i64) {
        #[derive(Deserialize)]
        struct R {
            id: String,
            name: String,
        }
        let silent: Vec<R> = self
            .sql
            .exec(
                "SELECT id, name FROM runners WHERE connected = 1 AND last_seen <= ?",
                Some(vec![iv(now - SILENT_MS)]),
            )
            .and_then(|c| c.to_array::<R>())
            .unwrap_or_default();
        if silent.is_empty() {
            return;
        }
        for r in &silent {
            for ws in self.state.get_websockets_with_tag(&runner_tag(&r.id)) {
                if let Ok(Some(mut rs)) = ws.deserialize_attachment::<RunnerSocket>() {
                    rs.silent = true;
                    let _ = ws.serialize_attachment(&rs);
                }
                let _ = ws.close(
                    Some(CLOSE_SILENT),
                    Some("nothing came from the runner for a minute"),
                );
            }
            let _ = self.sql.exec(
                "UPDATE runners SET connected = 0 WHERE id = ?",
                Some(vec![sv(&r.id)]),
            );
            worker::console_log!("runner {} went silent: it is offline", r.name);
        }
        let ids: Vec<&str> = silent.iter().map(|r| r.id.as_str()).collect();
        self.feed_runners(&ids).await;
        self.ensure_alarm().await;
    }

    /// Whether the runner is online now ([`LiveRow::online`]).
    fn reachable(&self, runner_id: &str) -> bool {
        self.live_rows()
            .iter()
            .any(|r| r.id == runner_id && r.online(self))
    }

    /// Runners offline for longer than the grace period lose their sessions,
    /// which carry on if the runner comes back with them before they run
    /// anywhere else. Those someone stopped stop once it has been offline
    /// a minute.
    async fn expire_offline_runners(&self, now: i64) {
        for sql in [
            "DELETE FROM stopped_away WHERE since < ?",
            "DELETE FROM moved_off WHERE since < ?",
        ] {
            let _ = self.sql.exec(sql, Some(vec![iv(now - HOME_KEEP_MS)]));
        }
        // A runner that was removed while away, and FleetObject wasn't told
        // (`api::runners::removed` failed): its sessions stop as a removed
        // runner's do, rather than waiting for it to come back.
        let away: Vec<String> = self
            .live_rows()
            .into_iter()
            .filter(|r| {
                r.connected == 0.0
                    && now - r.last_seen.map_or(now, |t| t as i64) >= RUNNER_GRACE_MS
                    && !self.assigned_to_runner(&r.id).is_empty()
            })
            .map(|r| r.id)
            .collect();
        if !away.is_empty() {
            self.forget_removed(&away).await;
        }
        #[derive(Deserialize)]
        struct Assigned {
            session_id: String,
            #[serde(default)]
            stopping: Option<f64>,
            #[serde(default)]
            away_told: Option<f64>,
        }
        for r in self.live_rows() {
            let offline_for = r.heard_ago(now);
            if r.connected > 0.0 || offline_for < SILENT_MS {
                continue;
            }
            let assigned: Vec<Assigned> = self
                .sql
                .exec(
                    "SELECT session_id, stopping, away_told FROM assignments WHERE runner_id = ?",
                    Some(vec![sv(&r.id)]),
                )
                .and_then(|c| c.to_array::<Assigned>())
                .unwrap_or_default();
            for a in assigned {
                // Someone stopped it, or fctl did: it stops once its runner
                // has been away a minute, rather than wait for one that may
                // not come back. Its host stops the sandbox if it does.
                let stopping = a.stopping.is_some_and(|s| s > 0.0);
                if !stopping && offline_for < RUNNER_GRACE_MS {
                    // Once, that its runner has been away a minute: an
                    // autopilot's own session with a message its agent
                    // didn't take wakes its autopilot, which carries on in
                    // a fresh session elsewhere.
                    if a.away_told.is_none() {
                        let _ = self.sql.exec(
                            "UPDATE assignments SET away_told = ? WHERE session_id = ?",
                            Some(vec![iv(now), sv(&a.session_id)]),
                        );
                        self.session_control_with(
                            &SessionId(a.session_id),
                            ControlState {
                                runner_away: true,
                                ..Default::default()
                            },
                        )
                        .await;
                    }
                    continue;
                }
                let _ = self.sql.exec(
                    "DELETE FROM assignments WHERE session_id = ?",
                    Some(vec![sv(&a.session_id)]),
                );
                // Queued again meanwhile (resumed, or moved off it): it starts
                // elsewhere. Without this runner, which would otherwise take
                // it back as its own as it reconnects with the run.
                if self.queued(&a.session_id) {
                    self.let_go(&a.session_id, &r.id).await;
                    self.session_control_with(
                        &SessionId(a.session_id),
                        ControlState {
                            clear_runner: true,
                            ..Default::default()
                        },
                    )
                    .await;
                    continue;
                }
                if stopping {
                    self.session_control(
                        &SessionId(a.session_id),
                        Some(SessionStatus::Stopped),
                        Some(format!(
                            "Stopped while runner {} is offline: its host stops the sandbox when it connects again.",
                            r.name
                        )),
                        true,
                    )
                    .await;
                    continue;
                }
                let _ = self.sql.exec(
                    "INSERT OR REPLACE INTO stopped_away (session_id, runner_id, since) VALUES (?, ?, ?)",
                    Some(vec![sv(&a.session_id), sv(&r.id), iv(now)]),
                );
                self.runner_gone(
                    &SessionId(a.session_id),
                    format!(
                        "Runner {} has been offline for 10 minutes. If it comes back with the agent still running, the session carries on there; a message resumes it on another runner.",
                        r.name
                    ),
                )
                .await;
            }
        }
    }

    // ───────────────────────────── draining ─────────────────────────────

    /// Drains a runner (no new session starts on it; the sessions it has
    /// carry on there), or stops draining it.
    async fn drain(&self, b: Drain) -> std::result::Result<serde_json::Value, ApiError> {
        let now = now_ms();
        if b.draining {
            let by = b.by.as_ref().and_then(|u| serde_json::to_string(u).ok());
            // Draining again keeps when it started, and who started it.
            let _ = self.sql.exec(
                "INSERT INTO runners (id, name, connected, draining_since, drained_by) VALUES (?, ?, 0, ?, ?) \
                 ON CONFLICT (id) DO UPDATE SET \
                 drained_by = CASE WHEN runners.draining_since IS NULL THEN excluded.drained_by ELSE runners.drained_by END, \
                 draining_since = COALESCE(runners.draining_since, excluded.draining_since)",
                Some(vec![
                    sv(&b.runner_id),
                    sv(&b.runner_name),
                    iv(now),
                    SqlStorageValue::from(by),
                ]),
            );
            if b.stop_sessions {
                self.stop_all(&b.runner_id, &b.runner_name).await;
            } else {
                let reported = self.reported_sessions(&b.runner_id);
                self.stop_idle_if_draining(&b.runner_id, &reported).await;
            }
        } else {
            let _ = self.sql.exec(
                "UPDATE runners SET draining_since = NULL, drained_by = NULL WHERE id = ?",
                Some(vec![sv(&b.runner_id)]),
            );
        }
        self.feed_runner(&b.runner_id).await;
        self.dispatch().await;
        Ok(serde_json::json!({ "ok": true }))
    }

    /// Its host is being uninstalled: every session on the runner stops
    /// (their agents push their work), and from now on the sessions whose
    /// sandboxes it has resume on other runners. One whose runner is
    /// offline stops here and now: nothing can reach its host.
    async fn stop_all(&self, runner_id: &str, runner_name: &str) {
        let _ = self.sql.exec(
            "DELETE FROM sandboxes WHERE runner_id = ?",
            Some(vec![sv(runner_id)]),
        );
        let _ = self.sql.exec(
            "DELETE FROM stopped_away WHERE runner_id = ?",
            Some(vec![sv(runner_id)]),
        );
        let assigned: Vec<AssignRow> = self
            .sql
            .exec(
                "SELECT session_id, runner_id, accepted FROM assignments WHERE runner_id = ?",
                Some(vec![sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<AssignRow>())
            .unwrap_or_default();
        self.drop_silent(now_ms()).await;
        let online = self.reachable(runner_id);
        for a in assigned {
            let session_id = SessionId(a.session_id);
            if online {
                // Stopping first, so that messages wait for the next run.
                self.session_control(
                    &session_id,
                    Some(SessionStatus::Stopping),
                    Some(format!("Stopping: {runner_name} is being uninstalled")),
                    false,
                )
                .await;
                self.send_runner(
                    runner_id,
                    &FleetToHost::StopSession {
                        session_id,
                        reason: StopReason::Shutdown,
                        destroy: false,
                    },
                );
            } else {
                let _ = self.sql.exec(
                    "DELETE FROM assignments WHERE session_id = ?",
                    Some(vec![sv(session_id.as_str())]),
                );
                if !self.queued(session_id.as_str()) {
                    self.runner_gone(
                        &session_id,
                        format!(
                            "Stopped: {runner_name} was uninstalled. A message resumes the session on another runner."
                        ),
                    )
                    .await;
                }
            }
        }
    }

    /// A runner's disk as its last heartbeat said, the free disk its host
    /// keeps, and what its sessions were told about it.
    fn disk_state(&self, runner_id: &str) -> DiskState {
        #[derive(Deserialize)]
        struct R {
            hello: Option<String>,
            #[serde(default)]
            disk_available_mb: Option<f64>,
            #[serde(default)]
            disk_told: Option<String>,
        }
        #[derive(Deserialize)]
        struct Floor {
            #[serde(default)]
            min_free_disk_mb: Option<u64>,
        }
        let Some(r) = self
            .sql
            .exec(
                "SELECT hello, disk_available_mb, disk_told FROM runners WHERE id = ?",
                Some(vec![sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<R>())
            .ok()
            .and_then(|r| r.into_iter().next())
        else {
            return DiskState::default();
        };
        DiskState {
            free_mb: r.disk_available_mb.map(|d| d as u64),
            min_free_mb: r
                .hello
                .as_deref()
                .and_then(|h| serde_json::from_str::<Floor>(h).ok())
                .and_then(|f| f.min_free_disk_mb),
            told: r
                .disk_told
                .as_deref()
                .and_then(|t| serde_json::from_str(t).ok())
                .unwrap_or_default(),
        }
    }

    /// What a session that starts on a runner, or carries on there, hears
    /// of its disk: how short of room it is, if it is, and, for one that
    /// starts, the notice that says so.
    fn disk_for(&self, runner_id: &str, name: &str) -> (Option<DiskNews>, Option<Notice>) {
        let d = self.disk_state(runner_id);
        let shown = fctl_domain::disk::shown(&d.told, d.free_mb, d.min_free_mb);
        let notice = fctl_domain::disk::joined(&d.told, name, d.free_mb, d.min_free_mb);
        (shown.map(|disk| DiskNews { disk: Some(disk) }), notice)
    }

    /// Tells the sessions on a runner what a heartbeat said of its disk:
    /// their transcripts, and what their pages show, which alone changes
    /// nothing else of theirs.
    async fn tell_disk(&self, runner_id: &str, tell: fctl_domain::disk::Tell) {
        if tell.notice.is_none() && !tell.changed {
            return;
        }
        let disk = tell.changed.then(|| DiskNews {
            disk: tell.disk.clone(),
        });
        for a in self.assigned_to_runner(runner_id) {
            let Ok(stub) = internal::session_stub(&self.env, &a.session_id) else {
                continue;
            };
            let r: std::result::Result<serde_json::Value, _> = match (&tell.notice, &disk) {
                (Some(notice), _) => {
                    internal::post(
                        &stub,
                        "/control",
                        &ControlState {
                            notice: Some(notice.clone()),
                            disk: disk.clone(),
                            ..Default::default()
                        },
                    )
                    .await
                }
                (None, Some(disk)) => internal::post(&stub, "/runner-disk", disk).await,
                (None, None) => continue,
            };
            if let Err(e) = r {
                worker::console_error!(
                    "telling {} about its runner's disk: {}",
                    a.session_id,
                    e.0.message
                );
            }
        }
    }

    /// The sessions a runner reported last.
    fn reported_sessions(&self, runner_id: &str) -> Vec<HostSessionReport> {
        #[derive(Deserialize)]
        struct R {
            sessions: Option<String>,
        }
        self.sql
            .exec(
                "SELECT sessions FROM runners WHERE id = ?",
                Some(vec![sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<R>())
            .ok()
            .and_then(|r| r.into_iter().next())
            .and_then(|r| r.sessions)
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default()
    }

    /// On a draining runner, the sessions that wait for a message stop once
    /// they have waited a minute (SessionObject decides, so that none stops
    /// with a message on its way), rather than after their idle timeout. A
    /// message resumes them there.
    async fn stop_idle_if_draining(&self, runner_id: &str, reported: &[HostSessionReport]) {
        #[derive(Deserialize)]
        struct R {
            name: String,
        }
        let Some(name) = self
            .sql
            .exec(
                "SELECT name FROM runners WHERE id = ? AND draining_since IS NOT NULL",
                Some(vec![sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<R>())
            .ok()
            .and_then(|r| r.into_iter().next())
            .map(|r| r.name)
        else {
            return;
        };
        let assigned: HashSet<String> = self
            .sql
            .exec(
                "SELECT session_id, runner_id, accepted FROM assignments WHERE runner_id = ?",
                Some(vec![sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<AssignRow>())
            .unwrap_or_default()
            .into_iter()
            .map(|a| a.session_id)
            .collect();
        for r in reported {
            if r.status != SessionStatus::Idle || !assigned.contains(r.session_id.as_str()) {
                continue;
            }
            let Ok(stub) = internal::session_stub(&self.env, r.session_id.as_str()) else {
                continue;
            };
            let asked: std::result::Result<DrainStopped, _> = internal::post(
                &stub,
                "/drain-stop",
                &DrainStop {
                    runner_name: name.clone(),
                },
            )
            .await;
            if asked.is_ok_and(|a| a.stopping) {
                self.send_runner(
                    runner_id,
                    &FleetToHost::StopSession {
                        session_id: r.session_id.clone(),
                        reason: StopReason::Idle,
                        destroy: false,
                    },
                );
            }
        }
    }

    // ───────────────────────────── scheduling ─────────────────────────────

    async fn schedule(&self, b: Schedule) -> std::result::Result<serde_json::Value, ApiError> {
        let now = now_ms();
        let _ = self.sql.exec(
            "INSERT OR REPLACE INTO queue (session_id, enqueued_at, attempts, not_before) VALUES (?, ?, 0, 0)",
            Some(vec![sv(b.session_id.as_str()), iv(now)]),
        );
        self.dispatch().await;
        let queued = self
            .sql
            .exec(
                "SELECT session_id, attempts, reason FROM queue WHERE session_id = ?",
                Some(vec![sv(b.session_id.as_str())]),
            )
            .and_then(|c| c.to_array::<QueueRow>())
            .ok()
            .and_then(|r| r.into_iter().next());
        let still_queued = queued.is_some();
        if let Some(item) = queued {
            // Dispatch says why it waits; one already running skipped it.
            if item.reason.is_none() {
                let wait = Wait::NoRunner;
                self.note_waiting(&item, wait.reason(), wait.kind()).await;
            }
            self.ensure_alarm().await;
        }
        Ok(serde_json::json!({ "ok": true, "queued": still_queued }))
    }

    /// Shows why a queued session waits, when that changed, and keeps the
    /// word for it (`kind`, `Wait::kind`) that demand counts.
    async fn note_waiting(&self, item: &QueueRow, reason: String, kind: &str) {
        if item.wait.as_deref() != Some(kind) {
            let _ = self.sql.exec(
                "UPDATE queue SET wait = ? WHERE session_id = ?",
                Some(vec![sv(kind), sv(&item.session_id)]),
            );
        }
        if item.reason.as_deref() == Some(reason.as_str()) {
            return;
        }
        let _ = self.sql.exec(
            "UPDATE queue SET reason = ? WHERE session_id = ?",
            Some(vec![sv(&reason), sv(&item.session_id)]),
        );
        self.session_control(
            &SessionId(item.session_id.clone()),
            Some(SessionStatus::Queued),
            Some(reason),
            false,
        )
        .await;
    }

    async fn dispatch(&self) {
        if *self.dispatching.borrow() {
            return;
        }
        *self.dispatching.borrow_mut() = true;
        self.dispatch_inner().await;
        *self.dispatching.borrow_mut() = false;
    }

    async fn dispatch_inner(&self) {
        let now = now_ms();
        let queued: Vec<QueueRow> = self
            .sql
            .exec("SELECT session_id, attempts, reason, enqueued_at, driver_declined, spec_failures, wait, tried FROM queue WHERE not_before <= ? ORDER BY enqueued_at ASC LIMIT 50", Some(vec![iv(now)]))
            .and_then(|c| c.to_array::<QueueRow>())
            .unwrap_or_default();
        if queued.is_empty() {
            return;
        }
        let Ok(db) = self.env.d1("DB") else { return };
        let cfg = crate::config::Config::from_env(&self.env);
        let Ok(keys) = crypto::keys(&cfg) else {
            worker::console_error!("FCTL_MASTER_KEY is missing: sessions cannot start");
            return;
        };
        // What the sessions ask for, the workspaces runners serve and the
        // pools sessions wait for, read also while no runner is online:
        // a session that asks for a pool's labels says it waits for that
        // pool, which may be starting its first runner.
        let ids: Vec<&str> = queued.iter().map(|q| q.session_id.as_str()).collect();
        let wants = match spec::session_wants(&db, &ids, now).await {
            Ok(w) => {
                self.load_runner_workspaces(&db).await;
                w
            }
            Err(e) => {
                worker::console_error!("reading queued sessions' sizes: {}", e.0.message);
                return;
            }
        };
        for item in queued {
            // Two runs of a session never overlap: a resume while the last
            // run still stops starts once it has.
            if self.still_stopping(&item.session_id) {
                // Moved off a runner, which it waits a minute for at most.
                let reason = match self
                    .moved_off(&item.session_id)
                    .and_then(|id| self.live_rows().into_iter().find(|r| r.id == id))
                {
                    Some(r) => format!(
                        "Moving off runner {}: it starts on another once it has stopped there, in a minute at most",
                        r.name
                    ),
                    None => "Starting again once the last run has stopped".into(),
                };
                self.note_waiting(&item, reason, "stopping").await;
                continue;
            }
            let want = wants.get(&item.session_id).cloned().unwrap_or_default();
            // The labels its project asks for, until it has waited as long
            // as its project lets it wait for them.
            let labels = want.labels_at(item.enqueued_at as i64, now).to_vec();
            // A resume goes back to the runner that has its sandbox, where
            // Claude continues the same conversation, and waits a while for
            // it when it is busy. Not after it declined the session, unless
            // for its driver, which takes no session until it is ready.
            let home = if item.attempts > 0.0 && !item.declined_for_driver() {
                None
            } else {
                self.home_of(&item.session_id)
            };
            let wait = now - (item.enqueued_at as i64) < HOME_WAIT_MS;
            // Not on the runners that couldn't start it since it was queued,
            // nor on the one people moved it off.
            let tried = item.tried();
            let off = self.moved_off(&item.session_id);
            let picked = self.pick_runner(
                &want,
                &labels,
                home.as_deref(),
                wait,
                &tried,
                off.as_deref(),
            );
            let (runner_id, runner_name) = match picked {
                Ok(r) => r,
                // Nor could any other now, busy or not: it fails, saying
                // why each couldn't start it.
                Err(wait)
                    if !tried.is_empty() && wait.rules_out(labels_fall_back(&want, &labels)) =>
                {
                    self.fail_tried(&item.session_id, &tried).await;
                    continue;
                }
                // A session that cannot start now says why and lets the
                // ones behind it try: a smaller one may fit where it does
                // not.
                Err(wait) => {
                    let reason = fctl_domain::schedule::waits_after(
                        &self.why_waits(&want, &labels, &wait),
                        &tried,
                    );
                    self.note_waiting(&item, reason, wait.kind()).await;
                    continue;
                }
            };
            let session_id = SessionId(item.session_id.clone());
            let built = spec::build(&db, &cfg, &keys, &item.session_id, now).await;
            let spec = match built {
                Ok(mut s) => {
                    s.run_id = Some(fctl_domain::ids::new_id("run", now));
                    // Hosts that don't restore snapshots get none, and save none.
                    if !self.host_has(&runner_id, FEATURE_SNAPSHOTS) {
                        s.snapshot = None;
                    }
                    // Hosts from before triage can't read a spec that has it.
                    if let Some(g @ GithubAccess::Triage) = s.github_access {
                        s.github_access = Some(fctl_domain::limits::for_host(
                            g,
                            self.host_has(&runner_id, FEATURE_TRIAGE),
                        ));
                    }
                    s
                }
                Err(e) => {
                    let _ = self.sql.exec(
                        "DELETE FROM queue WHERE session_id = ?",
                        Some(vec![sv(&item.session_id)]),
                    );
                    // A service that didn't answer, or an error on our side
                    // (D1 fails for a moment now and then), may well pass.
                    // Counted apart from declines: the runner that has its
                    // sandbox didn't refuse it, so a resume still goes there.
                    let failures = item.spec_failures.unwrap_or(0.0) as i64;
                    let retryable =
                        matches!(e.0.code, ErrorCode::Unavailable | ErrorCode::Internal)
                            && failures < MAX_ATTEMPTS;
                    if retryable {
                        let _ = self.sql.exec(
                            "INSERT INTO queue (session_id, enqueued_at, attempts, not_before, driver_declined, spec_failures, tried) VALUES (?, ?, ?, ?, ?, ?, ?)",
                            Some(vec![sv(&item.session_id), iv(now), iv(item.attempts as i64), iv(now + 15_000), item.driver_declined(), iv(failures + 1), tried_value(&tried)]),
                        );
                        let why = if e.0.code == ErrorCode::Internal {
                            "Retrying after an error on our side".to_owned()
                        } else {
                            format!("Retrying: {}", e.0.message)
                        };
                        self.session_control(
                            &session_id,
                            Some(SessionStatus::Queued),
                            Some(why),
                            false,
                        )
                        .await;
                    } else {
                        self.session_control(
                            &session_id,
                            Some(SessionStatus::Failed),
                            Some(e.0.message),
                            true,
                        )
                        .await;
                    }
                    continue;
                }
            };
            // Record the assignment before the host can open its uplink.
            if let Ok(q) = crate::db::q(
                &db,
                "UPDATE sessions SET runner_id = ?, updated_at = ? WHERE id = ?",
                &[
                    crate::db::s(&runner_id),
                    crate::db::n(now),
                    crate::db::s(&item.session_id),
                ],
            ) {
                let _ = q.run().await;
            }
            for sql in [
                "DELETE FROM queue WHERE session_id = ?",
                "DELETE FROM moved_off WHERE session_id = ?",
            ] {
                let _ = self.sql.exec(sql, Some(vec![sv(&item.session_id)]));
            }
            let run_id = spec.run_id.clone().unwrap_or_default();
            // With the attempts so far and the runners that couldn't start
            // it, for a decline to count on, and the runner that has its
            // sandbox, for a hand-back to keep.
            let home_before = self.home_of(&item.session_id);
            let _ = self.sql.exec(
                "INSERT OR REPLACE INTO assignments (session_id, runner_id, assigned_at, accepted, run_id, attempts, home_before, tried) VALUES (?, ?, ?, 0, ?, ?, ?, ?)",
                Some(vec![
                    sv(&item.session_id),
                    sv(&runner_id),
                    iv(now),
                    sv(&run_id),
                    iv(item.attempts as i64),
                    SqlStorageValue::from(home_before),
                    tried_value(&tried),
                ]),
            );
            let sent = self.send_runner(
                &runner_id,
                &FleetToHost::StartSession {
                    spec: Box::new(spec),
                },
            );
            if sent {
                let stub = internal::session_stub(&self.env, &item.session_id);
                if let Ok(stub) = stub {
                    // A runner short of disk takes the sessions whose
                    // sandboxes it has: they hear how short.
                    let (disk, notice) = self.disk_for(&runner_id, &runner_name);
                    let _: std::result::Result<serde_json::Value, _> = internal::post(
                        &stub,
                        "/control",
                        &ControlState {
                            status: Some(SessionStatus::Provisioning),
                            reason: Some(format!("Starting on {runner_name}")),
                            runner: Some(RunnerRef {
                                id: RunnerId(runner_id.clone()),
                                name: runner_name.clone(),
                            }),
                            notice,
                            disk,
                            ..Default::default()
                        },
                    )
                    .await;
                }
            } else {
                let _ = self.sql.exec(
                    "DELETE FROM assignments WHERE session_id = ?",
                    Some(vec![sv(&item.session_id)]),
                );
                let _ = self.sql.exec(
                    "INSERT OR REPLACE INTO queue (session_id, enqueued_at, attempts, not_before, driver_declined, tried) VALUES (?, ?, ?, ?, ?, ?)",
                    Some(vec![sv(&item.session_id), iv(now), iv(item.attempts as i64), iv(now + 5_000), item.driver_declined(), tried_value(&tried)]),
                );
            }
        }
    }

    /// Connected runners that said hello, with their assigned sessions and
    /// the workspaces they serve (as D1 had them at the last dispatch).
    fn candidates(&self) -> Vec<Candidate> {
        #[derive(Deserialize)]
        struct C {
            runner_id: String,
            n: f64,
        }
        let active: Vec<C> = self
            .sql
            .exec(
                "SELECT runner_id, COUNT(*) AS n FROM assignments GROUP BY runner_id",
                None,
            )
            .and_then(|c| c.to_array::<C>())
            .unwrap_or_default();
        self.live_rows()
            .into_iter()
            .filter(|r| r.online(self))
            .filter_map(|r| {
                let hello: HostHello = serde_json::from_str(r.hello.as_deref()?).ok()?;
                let n = active
                    .iter()
                    .find(|c| c.runner_id == r.id)
                    .map_or(0, |c| c.n as u32);
                // A host of microVMs lets the longest suspended go to make
                // room for a new session: those don't hold a place.
                let suspended = match hello.features.iter().any(|f| f == FEATURE_MICROVMS) {
                    true => r
                        .sessions
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<Vec<HostSessionReport>>(s).ok())
                        .map_or(0, |s| {
                            s.iter().filter(|r| r.suspended_since.is_some()).count() as u32
                        }),
                    false => 0,
                };
                let n = n.saturating_sub(suspended);
                let serves = self
                    .runner_workspaces
                    .borrow()
                    .get(&r.id)
                    .cloned()
                    .unwrap_or_default();
                let unready = hello
                    .features
                    .iter()
                    .any(|f| f == FEATURE_DRIVERS)
                    .then(|| fctl_domain::schedule::driver_problem(&hello.driver, &hello.drivers))
                    .flatten()
                    .map(|why| (hello.driver.clone(), why.to_owned()));
                Some(Candidate {
                    id: r.id,
                    name: r.name,
                    capacity: hello.capacity,
                    active: n,
                    // Its pool's, from D1, beside its host's own.
                    labels: fctl_domain::pools::all_labels(&serves.pool_labels, &hello.labels),
                    packed: serves.packed,
                    sandbox: hello.sandbox,
                    draining: r.draining_since.is_some(),
                    low_disk: fctl_domain::disk::low(
                        r.disk_available_mb.map(|d| d as u64),
                        hello.min_free_disk_mb,
                    ),
                    image: hello.image,
                    allowed_images: hello.allowed_images,
                    allowed_builds: hello.allowed_builds,
                    reviews: hello.features.iter().any(|f| f == FEATURE_REVIEWS),
                    unready,
                    claude_token: hello.claude_token,
                    snapshots: hello.features.iter().any(|f| f == FEATURE_SNAPSHOTS),
                    snapshot_bucket: hello
                        .snapshot_store
                        .as_ref()
                        .and_then(|s| fctl_domain::snapshots::Bucket::parse(&s.url).ok()),
                    serves,
                    first: r.microvms_first.is_some_and(|f| f > 0.0),
                })
            })
            .collect()
    }

    /// Whether the host of `runner_id` announced `feature` in its hello.
    fn host_has(&self, runner_id: &str, feature: &str) -> bool {
        self.live_rows()
            .into_iter()
            .find(|r| r.id == runner_id)
            .and_then(|r| serde_json::from_str::<HostHello>(r.hello.as_deref()?).ok())
            .is_some_and(|h| h.features.iter().any(|f| f == feature))
    }

    /// The runner that last took the session, which keeps its sandbox.
    fn home_of(&self, session_id: &str) -> Option<String> {
        #[derive(Deserialize)]
        struct H {
            runner_id: String,
        }
        self.sql
            .exec(
                "SELECT runner_id FROM sandboxes WHERE session_id = ?",
                Some(vec![sv(session_id)]),
            )
            .and_then(|c| c.to_array::<H>())
            .ok()?
            .into_iter()
            .next()
            .map(|h| h.runner_id)
    }

    /// The sessions whose sandboxes `runner_id` keeps, which a resume
    /// starts there.
    fn homes(&self, runner_id: &str) -> std::result::Result<internal::HomeSessions, ApiError> {
        #[derive(Deserialize)]
        struct H {
            session_id: String,
        }
        let rows = self
            .sql
            .exec(
                "SELECT session_id FROM sandboxes WHERE runner_id = ?",
                Some(vec![sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<H>())
            .map_err(|e| {
                worker::console_error!("the sandboxes runner {runner_id} keeps: {e}");
                ApiError::internal(e.to_string())
            })?;
        Ok(internal::HomeSessions {
            sessions: rows.into_iter().map(|h| h.session_id).collect(),
        })
    }

    /// Where a session's sandbox is (on the runner that runs it, or else
    /// the one that last did), and whether a resume now would start the
    /// session on another runner, in a new sandbox without its
    /// conversation: its runner can't take it back (offline, its driver
    /// not ready, or it no longer runs the session or gives it its size)
    /// and another runner online, that neither drains nor is low on disk,
    /// would run it, busy or not. An autopilot's wake starts a fresh
    /// session instead (`fctl_domain::autopilot::moves`), as it does,
    /// without asking that, while the runner drains, and when the runner
    /// that runs it has been away a minute.
    async fn sandbox_at(
        &self,
        session_id: &str,
    ) -> std::result::Result<internal::SandboxAt, ApiError> {
        let now = now_ms();
        self.drop_silent(now).await;
        #[derive(Deserialize)]
        struct On {
            runner_id: String,
        }
        let on = self
            .sql
            .exec(
                "SELECT runner_id FROM assignments WHERE session_id = ?",
                Some(vec![sv(session_id)]),
            )
            .and_then(|c| c.to_array::<On>())
            .ok()
            .and_then(|r| r.into_iter().next())
            .map(|o| o.runner_id);
        let home = on.or_else(|| self.home_of(session_id));
        let runner = home
            .as_deref()
            .and_then(|id| self.live_rows().into_iter().find(|r| r.id == id))
            .map(|r| {
                let online = r.online(self);
                internal::SandboxRunner {
                    online,
                    away: !online && r.heard_ago(now) >= SILENT_MS,
                    draining: r.draining_since.is_some(),
                    id: r.id,
                    name: r.name,
                }
            });
        if runner.as_ref().is_some_and(|r| r.draining && !r.away) {
            return Ok(internal::SandboxAt {
                runner,
                elsewhere: false,
            });
        }
        let db = self
            .env
            .d1("DB")
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let Some(want) = spec::session_wants(&db, &[session_id], now_ms())
            .await
            .map_err(|e| e.0)?
            .remove(session_id)
        else {
            return Ok(internal::SandboxAt {
                runner,
                elsewhere: false,
            });
        };
        self.load_runner_workspaces(&db).await;
        let runs = |c: &Candidate, home: bool| {
            fctl_domain::schedule::could_run(
                &c.slot(&want),
                &want.labels,
                want.size,
                &want.image,
                want.review,
                home,
            )
        };
        let candidates = self.candidates();
        let takes_back = candidates
            .iter()
            .any(|c| Some(c.id.as_str()) == home.as_deref() && runs(c, true));
        let elsewhere = !takes_back
            && candidates
                .iter()
                .any(|c| Some(c.id.as_str()) != home.as_deref() && runs(c, false));
        Ok(internal::SandboxAt { runner, elsewhere })
    }

    /// What a workspace's pools need now (`/demand`): every pool of it, or
    /// those `b.pools` names, counted with all of them, from what D1 has of
    /// their tokens and runners,
    /// what their runners do here, and the workspace's sessions that wait
    /// (`fctl_domain::pools::demand`). A pool whose token no longer enrolls
    /// and that has no runners left is no pool any more.
    async fn demand(
        &self,
        b: internal::DemandOf,
    ) -> std::result::Result<fctl_proto::api::WorkspaceDemand, ApiError> {
        use fctl_domain::pools::{Member, Pool, Queued};
        let now = now_ms();
        let db = self
            .env
            .d1("DB")
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let (tokens, runners) = crate::pools::rows(&db, &b.workspace_id, now)
            .await
            .map_err(|e| e.0)?;
        // What each runner does here: connected, draining, its hello and
        // the sessions assigned to it.
        #[derive(Deserialize)]
        struct C {
            runner_id: String,
            n: f64,
        }
        let active: Vec<C> = self
            .sql
            .exec(
                "SELECT runner_id, COUNT(*) AS n FROM assignments GROUP BY runner_id",
                None,
            )
            .and_then(|c| c.to_array::<C>())
            .unwrap_or_default();
        let live: std::collections::HashMap<String, LiveRow> = self
            .live_rows()
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        let mut pools = Vec::new();
        for t in tokens {
            let mine: Vec<&crate::pools::MemberRow> =
                runners.iter().filter(|r| r.pool == t.id).collect();
            if !t.open && mine.is_empty() {
                continue;
            }
            let mut members = Vec::new();
            // The latest hello of a connected runner of it, else what D1 kept.
            let mut latest: Option<(i64, HostHello)> = None;
            for r in mine {
                let row = live.get(&r.id);
                let connected = row.is_some_and(|row| row.online(self));
                let hello = row
                    .and_then(|row| row.hello.as_deref())
                    .and_then(|h| serde_json::from_str::<HostHello>(h).ok());
                let unready = hello.as_ref().is_some_and(|h| {
                    h.features.iter().any(|f| f == FEATURE_DRIVERS)
                        && fctl_domain::schedule::driver_problem(&h.driver, &h.drivers).is_some()
                });
                // One that waits for approval says nothing of its pool.
                if connected
                    && r.pending_until.is_none()
                    && let Some(h) = &hello
                {
                    let seen = row.and_then(|row| row.last_seen).map_or(0, |t| t as i64);
                    if latest.as_ref().is_none_or(|(at, _)| seen > *at) {
                        latest = Some((seen, h.clone()));
                    }
                }
                members.push(Member {
                    connected,
                    pending: r.pending_until.is_some(),
                    draining: row.is_some_and(|row| row.draining_since.is_some()),
                    ready: r.enabled && !unready,
                    seen: r.last_seen_at.is_some() || row.is_some(),
                    capacity: hello.as_ref().map_or(0, |h| h.capacity),
                    active: active
                        .iter()
                        .find(|c| c.runner_id == r.id)
                        .map_or(0, |c| c.n as u32),
                });
            }
            let shape = latest
                .map(|(_, h)| pool_shape(&h, now))
                .or_else(|| t.shape());
            pools.push(Pool {
                info: fctl_proto::api::PoolInfo {
                    id: fctl_proto::EnrollmentTokenId(t.id.clone()),
                    name: t.name,
                    labels: crate::model::pool_labels(t.labels.as_deref()),
                    placement: t
                        .placement
                        .as_deref()
                        .and_then(Placement::parse)
                        .unwrap_or_default(),
                    max_runners: t.max_runners.and_then(|m| u32::try_from(m).ok()),
                    owner: t.owner.zip(t.owner_name).map(|(id, name)| {
                        fctl_proto::session::UserRef {
                            id: fctl_proto::UserId(id),
                            name,
                            avatar_url: None,
                        }
                    }),
                    closed: !t.open,
                },
                created_at: t.created_at,
                shape,
                runners: members,
            });
        }
        // The workspace's sessions that wait, and what each asks for.
        let queue: Vec<QueueRow> = self
            .sql
            .exec(
                "SELECT session_id, attempts, enqueued_at, wait FROM queue ORDER BY enqueued_at",
                None,
            )
            .and_then(|c| c.to_array::<QueueRow>())
            .unwrap_or_default();
        let wants = if queue.is_empty() {
            std::collections::HashMap::new()
        } else {
            let ids: Vec<&str> = queue.iter().map(|q| q.session_id.as_str()).collect();
            spec::session_wants(&db, &ids, now_ms())
                .await
                .map_err(|e| e.0)?
        };
        let waiting: Vec<(&QueueRow, &spec::SessionWants)> = queue
            .iter()
            .filter_map(|q| wants.get(&q.session_id).map(|w| (q, w)))
            .filter(|(_, w)| w.workspace_id == b.workspace_id)
            .collect();
        let queued: Vec<Queued<'_>> = waiting
            .iter()
            .map(|(q, w)| Queued {
                want: w.size,
                image: &w.image,
                labels: w.labels_at(q.enqueued_at as i64, now),
                review: w.review,
                person: w.person.as_deref(),
                only_theirs: fctl_domain::schedule::only_theirs(w.own_runners, w.on_runners),
                on_runners: w.on_runners,
                since: q.enqueued_at as i64,
                kind: q.wait.as_deref().unwrap_or("no_runner"),
            })
            .collect();
        // Counted over every pool of the workspace, which a session counts
        // towards one of, then narrowed to those asked for: a pool read
        // alone counts what the workspace's view does.
        let (mut pools, waiting, unpooled) = fctl_domain::pools::demand(pools, &queued, now);
        if let Some(only) = &b.pools {
            pools.retain(|p| only.iter().any(|id| id == p.pool.id.as_str()));
        }
        Ok(fctl_proto::api::WorkspaceDemand {
            pools,
            waiting,
            unpooled,
            at: now,
        })
    }

    /// What every workspace's pools need now (`/demand-all`), for the
    /// Prometheus endpoint: the workspaces that have pools, and those whose
    /// sessions wait.
    async fn demand_all(&self) -> std::result::Result<internal::AllDemand, ApiError> {
        let db = self
            .env
            .d1("DB")
            .map_err(|e| ApiError::internal(e.to_string()))?;
        #[derive(Deserialize)]
        struct W {
            workspace_id: String,
        }
        let pooled: Vec<W> = crate::db::q(
            &db,
            "SELECT DISTINCT workspace_id FROM enrollment_tokens",
            &[],
        )
        .map_err(|e| e.0)?
        .all()
        .await
        .map_err(|e| e.0)?;
        let mut ids: std::collections::BTreeSet<String> =
            pooled.into_iter().map(|w| w.workspace_id).collect();
        let queued: Vec<String> = self
            .sql
            .exec("SELECT session_id, attempts FROM queue", None)
            .and_then(|c| c.to_array::<QueueRow>())
            .unwrap_or_default()
            .into_iter()
            .map(|q| q.session_id)
            .collect();
        if !queued.is_empty() {
            let refs: Vec<&str> = queued.iter().map(String::as_str).collect();
            let wants = spec::session_wants(&db, &refs, now_ms())
                .await
                .map_err(|e| e.0)?;
            ids.extend(wants.into_values().map(|w| w.workspace_id));
        }
        let mut workspaces = Vec::new();
        for id in ids.into_iter().filter(|id| !id.is_empty()) {
            let d = self
                .demand(internal::DemandOf {
                    workspace_id: id.clone(),
                    pools: None,
                })
                .await?;
            workspaces.push((id, d));
        }
        Ok(internal::AllDemand { workspaces })
    }

    /// Whether the fleet gave the session to `runner_id`.
    fn assigned_to(&self, session_id: &str, runner_id: &str) -> bool {
        self.sql
            .exec(
                "SELECT session_id, runner_id, accepted FROM assignments WHERE session_id = ? AND runner_id = ?",
                Some(vec![sv(session_id), sv(runner_id)]),
            )
            .and_then(|c| c.to_array::<AssignRow>())
            .is_ok_and(|r| !r.is_empty())
    }

    /// Remembers that `runner_id` took the session, and forgets the runners
    /// of sessions that have not run for a long time.
    fn set_home(&self, session_id: &str, runner_id: &str, now: i64) {
        let _ = self.sql.exec(
            "INSERT INTO sandboxes (session_id, runner_id, since) VALUES (?, ?, ?) \
             ON CONFLICT (session_id) DO UPDATE SET runner_id = excluded.runner_id, since = excluded.since",
            Some(vec![sv(session_id), sv(runner_id), iv(now)]),
        );
        let _ = self.sql.exec(
            "DELETE FROM sandboxes WHERE since < ?",
            Some(vec![iv(now - HOME_KEEP_MS)]),
        );
    }

    /// Whether the session's last run still stops: the session is still
    /// assigned to a connected runner that reports it.
    fn still_stopping(&self, session_id: &str) -> bool {
        #[derive(Deserialize)]
        struct R {
            sessions: Option<String>,
        }
        self.sql
            .exec(
                "SELECT r.sessions AS sessions FROM assignments a JOIN runners r ON r.id = a.runner_id \
                 WHERE a.session_id = ? AND r.connected = 1",
                Some(vec![sv(session_id)]),
            )
            .and_then(|c| c.to_array::<R>())
            .unwrap_or_default()
            .iter()
            .filter_map(|r| r.sessions.as_deref())
            .filter_map(|j| serde_json::from_str::<Vec<HostSessionReport>>(j).ok())
            .any(|reports| reports.iter().any(|r| r.session_id.as_str() == session_id))
    }

    /// The connected runner with a free slot that takes the session, has
    /// `labels`, runs its image and gives its sandbox what it wants, as its
    /// pool places sessions (`fctl_domain::schedule::pick`), or why there
    /// is none. `home`, the runner that has the session's sandbox, comes
    /// first, and with `wait` the session waits for it while it is busy.
    /// The runners that couldn't start it (`tried`) don't take it, nor the
    /// one people moved it off (`off`).
    fn pick_runner(
        &self,
        want: &spec::SessionWants,
        labels: &[String],
        home: Option<&str>,
        wait: bool,
        tried: &[Tried],
        off: Option<&str>,
    ) -> std::result::Result<(String, String), Wait> {
        let mut candidates = untried(self.candidates(), tried);
        candidates.retain(|c| Some(c.id.as_str()) != off);
        pick_runner(&candidates, want, labels, home, wait)
    }

    /// The runner people moved the session off, until it starts on another.
    fn moved_off(&self, session_id: &str) -> Option<String> {
        #[derive(Deserialize)]
        struct Off {
            runner_id: String,
        }
        self.sql
            .exec(
                "SELECT runner_id FROM moved_off WHERE session_id = ?",
                Some(vec![sv(session_id)]),
            )
            .and_then(|c| c.to_array::<Off>())
            .ok()?
            .into_iter()
            .next()
            .map(|o| o.runner_id)
    }

    /// Whether FleetDO asked the session's runner to stop it a minute ago or
    /// more ([`SILENT_MS`]), and it hasn't: a laptop that wakes now and then
    /// for a moment, say, which doesn't get as far.
    fn stop_overdue(&self, session_id: &str, now: i64) -> bool {
        #[derive(Deserialize)]
        struct At {
            #[serde(default)]
            stopping_at: Option<f64>,
        }
        self.sql
            .exec(
                "SELECT stopping_at FROM assignments WHERE session_id = ? AND stopping = 1",
                Some(vec![sv(session_id)]),
            )
            .and_then(|c| c.to_array::<At>())
            .ok()
            .and_then(|r| r.into_iter().next())
            .and_then(|a| a.stopping_at)
            .is_some_and(|at| now - at as i64 >= SILENT_MS)
    }

    /// Lets go of the session's run on `runner_id`, without waiting for its
    /// runner: its host stops the sandbox when it gets the word, or when it
    /// connects again and finds the session gone or elsewhere.
    async fn let_go(&self, session_id: &str, runner_id: &str) {
        let _ = self.sql.exec(
            "DELETE FROM assignments WHERE session_id = ? AND runner_id = ?",
            Some(vec![sv(session_id), sv(runner_id)]),
        );
        self.close_uplink(session_id, runner_id).await;
    }

    /// Whether a runner online other than `not` would run the session.
    async fn another_would_run(
        &self,
        session_id: &str,
        not: &str,
    ) -> std::result::Result<bool, ApiError> {
        let db = self
            .env
            .d1("DB")
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let Some(want) = spec::session_wants(&db, &[session_id], now_ms())
            .await
            .map_err(|e| e.0)?
            .remove(session_id)
        else {
            return Ok(false);
        };
        self.load_runner_workspaces(&db).await;
        Ok(self.candidates().iter().any(|c| {
            c.id != not
                && fctl_domain::schedule::could_run(
                    &c.slot(&want),
                    &want.labels,
                    want.size,
                    &want.image,
                    want.review,
                    false,
                )
        }))
    }

    /// Moves a session off the runner it runs on, at people's word: its
    /// runner doesn't get it back, and it starts on another that would run
    /// it, as a resume does there, with what its snapshot holds, else from
    /// its branch. A runner online stops it first, saving its snapshot, for
    /// a minute at most; one offline, or whose stop is overdue already, is
    /// let go at once.
    async fn move_session(
        &self,
        session_id: &str,
    ) -> std::result::Result<internal::Moved, ApiError> {
        let now = now_ms();
        self.drop_silent(now).await;
        #[derive(Deserialize)]
        struct On {
            runner_id: String,
            #[serde(default)]
            stopping: Option<f64>,
        }
        let Some(on) = self
            .sql
            .exec(
                "SELECT runner_id, stopping FROM assignments WHERE session_id = ?",
                Some(vec![sv(session_id)]),
            )
            .and_then(|c| c.to_array::<On>())
            .ok()
            .and_then(|r| r.into_iter().next())
        else {
            return Err(ApiError::conflict(
                "It isn't on a runner now: it starts on one that would run it as it resumes.",
            ));
        };
        let from = self
            .live_rows()
            .into_iter()
            .find(|r| r.id == on.runner_id)
            .map(|r| r.name)
            .unwrap_or_default();
        if !self.another_would_run(session_id, &on.runner_id).await? {
            return Err(ApiError::conflict(format!(
                "No runner online but {from} would run it now: it stays there."
            )));
        }
        let _ = self.sql.exec(
            "INSERT OR REPLACE INTO moved_off (session_id, runner_id, since) VALUES (?, ?, ?)",
            Some(vec![sv(session_id), sv(&on.runner_id), iv(now)]),
        );
        // Not back to the sandbox there, nor carrying on there if the runner
        // comes back with it.
        let _ = self.sql.exec(
            "DELETE FROM stopped_away WHERE session_id = ?",
            Some(vec![sv(session_id)]),
        );
        let _ = self.sql.exec(
            "DELETE FROM sandboxes WHERE session_id = ? AND runner_id = ?",
            Some(vec![sv(session_id), sv(&on.runner_id)]),
        );
        let _ = self.sql.exec(
            "INSERT OR REPLACE INTO queue (session_id, enqueued_at, attempts, not_before) VALUES (?, ?, 0, 0)",
            Some(vec![sv(session_id), iv(now)]),
        );
        let id = SessionId(session_id.to_owned());
        let already = on.stopping.is_some_and(|s| s > 0.0);
        let stopping = self.reachable(&on.runner_id) && !self.stop_overdue(session_id, now);
        if stopping {
            let _ = self.sql.exec(
                "UPDATE assignments SET stopping = 1, stopping_at = COALESCE(stopping_at, ?) WHERE session_id = ?",
                Some(vec![iv(now), sv(session_id)]),
            );
            self.session_control_with(
                &id,
                ControlState {
                    status: Some(SessionStatus::Queued),
                    reason: Some(format!(
                        "Moving off runner {from}: it starts on another once it has stopped there, in a minute at most"
                    )),
                    drop_question: true,
                    ..Default::default()
                },
            )
            .await;
            if !already {
                self.send_runner(
                    &on.runner_id,
                    &FleetToHost::StopSession {
                        session_id: id.clone(),
                        reason: StopReason::User,
                        destroy: false,
                    },
                );
            }
        } else {
            self.let_go(session_id, &on.runner_id).await;
            self.session_control_with(
                &id,
                ControlState {
                    status: Some(SessionStatus::Queued),
                    reason: Some(format!("Moving off runner {from}")),
                    clear_runner: true,
                    drop_question: true,
                    ..Default::default()
                },
            )
            .await;
        }
        worker::console_log!("moving {session_id} off runner {from}");
        self.dispatch().await;
        self.ensure_alarm().await;
        Ok(internal::Moved { from, stopping })
    }

    /// Lets go of the sessions people moved off a runner that hasn't
    /// stopped them a minute after it was asked to: they start elsewhere.
    async fn let_go_of_moves(&self, now: i64) {
        #[derive(Deserialize)]
        struct Moving {
            session_id: String,
            runner_id: String,
        }
        let moving: Vec<Moving> = self
            .sql
            .exec(
                "SELECT a.session_id, a.runner_id FROM assignments a \
                 JOIN moved_off m ON m.session_id = a.session_id AND m.runner_id = a.runner_id \
                 WHERE a.stopping = 1 AND a.stopping_at <= ?",
                Some(vec![iv(now - SILENT_MS)]),
            )
            .and_then(|c| c.to_array::<Moving>())
            .unwrap_or_default();
        for m in moving {
            self.let_go(&m.session_id, &m.runner_id).await;
            self.session_control_with(
                &SessionId(m.session_id),
                ControlState {
                    clear_runner: true,
                    ..Default::default()
                },
            )
            .await;
        }
    }

    async fn stop(&self, b: Stop) -> std::result::Result<serde_json::Value, ApiError> {
        // Its runner gone silent is offline, which stops it now.
        let now = now_ms();
        self.drop_silent(now).await;
        // Stopped by a person, or deleted: it doesn't carry on when a runner
        // that was away comes back with it, nor move.
        for sql in [
            "DELETE FROM stopped_away WHERE session_id = ?",
            "DELETE FROM moved_off WHERE session_id = ?",
        ] {
            let _ = self.sql.exec(sql, Some(vec![sv(b.session_id.as_str())]));
        }
        let removed_from_queue = self
            .sql
            .exec(
                "DELETE FROM queue WHERE session_id = ? RETURNING session_id",
                Some(vec![sv(b.session_id.as_str())]),
            )
            .and_then(|c| c.to_array::<serde_json::Value>())
            .map(|r| !r.is_empty())
            .unwrap_or(false);
        let assigned: Vec<AssignRow> = self
            .sql
            .exec(
                "SELECT session_id, runner_id, accepted FROM assignments WHERE session_id = ?",
                Some(vec![sv(b.session_id.as_str())]),
            )
            .and_then(|c| c.to_array::<AssignRow>())
            .unwrap_or_default();
        // Asked to stop again a minute after its runner was, which hasn't:
        // it doesn't wait for that runner any longer.
        let overdue = self.stop_overdue(b.session_id.as_str(), now);
        match assigned.first() {
            Some(a) if self.reachable(&a.runner_id) && !overdue => {
                let _ = self.sql.exec(
                    "UPDATE assignments SET stopping = 1, stopping_at = COALESCE(stopping_at, ?) WHERE session_id = ?",
                    Some(vec![iv(now), sv(b.session_id.as_str())]),
                );
                // Stopping first: from then on the session keeps messages for
                // its next run instead of handing them to an agent that stops.
                // Whoever stopped it answers its agent's question with that.
                self.session_control_with(
                    &b.session_id,
                    ControlState {
                        status: Some(SessionStatus::Stopping),
                        reason: Some("Stopping".into()),
                        drop_question: true,
                        ..Default::default()
                    },
                )
                .await;
                self.send_runner(
                    &a.runner_id,
                    &FleetToHost::StopSession {
                        session_id: b.session_id.clone(),
                        reason: b.reason,
                        destroy: b.destroy,
                    },
                );
            }
            Some(a) => {
                // The runner is offline, or hasn't stopped it: its host stops
                // the sandbox when it gets to it.
                self.let_go(b.session_id.as_str(), &a.runner_id).await;
                let reason = if overdue {
                    let name = self
                        .live_rows()
                        .into_iter()
                        .find(|r| r.id == a.runner_id)
                        .map_or_else(|| "its runner".to_owned(), |r| format!("runner {}", r.name));
                    format!(
                        "Stopped without waiting for {name}, which hadn't stopped it a minute after it was asked to: its host stops the sandbox when it gets to it."
                    )
                } else {
                    "Stopped".to_owned()
                };
                self.session_control_with(
                    &b.session_id,
                    ControlState {
                        status: Some(SessionStatus::Stopped),
                        reason: Some(reason),
                        clear_runner: true,
                        drop_question: true,
                        ..Default::default()
                    },
                )
                .await;
            }
            None => {
                let reason = if removed_from_queue {
                    "Stopped before it started"
                } else {
                    "Stopped"
                };
                self.session_control_with(
                    &b.session_id,
                    ControlState {
                        status: Some(SessionStatus::Stopped),
                        reason: Some(reason.into()),
                        clear_runner: true,
                        drop_question: true,
                        ..Default::default()
                    },
                )
                .await;
            }
        }
        Ok(serde_json::json!({ "ok": true }))
    }

    /// Updates a session's status through its SessionObject (which writes D1).
    async fn session_control(
        &self,
        session_id: &SessionId,
        status: Option<SessionStatus>,
        reason: Option<String>,
        clear_runner: bool,
    ) {
        self.session_control_with(
            session_id,
            ControlState {
                status,
                reason,
                clear_runner,
                ..Default::default()
            },
        )
        .await;
    }

    /// Stops a session as its runner went away, saying `reason`
    /// (`ControlState::runner_gone`).
    async fn runner_gone(&self, session_id: &SessionId, reason: String) {
        self.session_control_with(
            session_id,
            ControlState {
                status: Some(SessionStatus::Stopped),
                reason: Some(reason),
                clear_runner: true,
                runner_gone: true,
                ..Default::default()
            },
        )
        .await;
    }

    /// Tells SessionDO what changed, as `control` takes it, and D1 that the
    /// session has no runner when it says so.
    async fn session_control_with(&self, session_id: &SessionId, control: ControlState) {
        let clear_runner = control.clear_runner;
        if let Ok(stub) = internal::session_stub(&self.env, session_id.as_str()) {
            let r: std::result::Result<serde_json::Value, _> =
                internal::post(&stub, "/control", &control).await;
            if let Err(e) = r {
                worker::console_error!("session control failed: {}", e.0.message);
            }
        }
        if clear_runner
            && let Ok(db) = self.env.d1("DB")
            && let Ok(q) = crate::db::q(
                &db,
                "UPDATE sessions SET runner_id = NULL WHERE id = ?",
                &[crate::db::s(session_id.as_str())],
            )
        {
            let _ = q.run().await;
        }
    }

    // ───────────────────────────── credentials ─────────────────────────────

    /// Whether a session may ask for its credentials now, at most
    /// `throttle::CREDENTIALS_PER_WINDOW` times in its window: each answer
    /// mints tokens, here, for every runner's sessions.
    fn may_ask(&self, session_id: &str, now: i64) -> bool {
        use fctl_domain::throttle;
        let mut asks = self.credential_asks.borrow_mut();
        // Sessions that stopped asking a while ago are forgotten.
        asks.retain(|_, times| {
            times
                .back()
                .is_some_and(|t| now - *t < throttle::CREDENTIAL_WINDOW_MS)
        });
        throttle::allow(
            asks.entry(session_id.to_owned()).or_default(),
            now,
            throttle::CREDENTIAL_WINDOW_MS,
            throttle::CREDENTIALS_PER_WINDOW,
        )
    }

    /// A session's credentials, for the runner it runs on (`runner_id`)
    /// only: as its uplink, another runner gets nothing, so that nobody's
    /// runner gets the GitHub tokens or Claude credential of sessions in
    /// workspaces it doesn't serve.
    async fn credential(
        &self,
        runner_id: &str,
        session_id: &SessionId,
        kind: CredentialKind,
        now: i64,
    ) -> std::result::Result<Credentials, ApiError> {
        let db = self
            .env
            .d1("DB")
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let cfg = crate::config::Config::from_env(&self.env);
        // Only while it runs there: a stopped session stays with the runner
        // it last ran on (`sessions.runner_id`), whose host would otherwise
        // get its person's Claude token and new GitHub tokens whenever it
        // asked. Every run is assigned from its dispatch until it ends
        // (or carries on after its runner was away: `carry_on`).
        if !self.assigned_to(session_id.as_str(), runner_id) {
            return Err(ApiError::forbidden(
                "This session doesn't run on this runner now",
            ));
        }
        let row = spec::session_row(&db, session_id.as_str())
            .await
            .map_err(|e| e.0)?
            .ok_or_else(|| ApiError::not_found("Session"))?;
        if row.runner_id.as_deref() != Some(runner_id) {
            return Err(ApiError::forbidden(
                "This session is not assigned to this runner",
            ));
        }
        // Nor once the runner stopped serving its workspace, whatever its
        // host says about the session.
        if !spec::runner_serves(&db, runner_id, session_id.as_str())
            .await
            .map_err(|e| e.0)?
        {
            return Err(spec::not_served().0);
        }
        // Nor once the person it runs as can no longer run it (they left
        // its workspace, lost their role in its project, or were
        // disabled): neither their Claude token nor new GitHub tokens.
        let cred_id = row
            .credential_id
            .clone()
            .ok_or_else(|| ApiError::new(ErrorCode::NotConfigured, "No Claude credential"))?;
        if !spec::credential_serves(&db, &cred_id, session_id.as_str())
            .await
            .map_err(|e| e.0)?
        {
            return Err(spec::credential_not_lent().0);
        }
        match kind {
            CredentialKind::Github => {
                let project = spec::project_row(&db, &row.project_id)
                    .await
                    .map_err(|e| e.0)?
                    .ok_or_else(|| ApiError::not_found("Project"))?;
                let grants = spec::grants(&db, &project.id).await.map_err(|e| e.0)?;
                // Within what its project allows now, as it was started.
                let tokens = spec::github_tokens(
                    &cfg,
                    &db,
                    project.workspace_id(),
                    project.repo().as_ref(),
                    &grants,
                    row.github_access(),
                    &project.settings().tickets,
                    row.github_issues,
                    now,
                )
                .await
                .map_err(|e| e.0)?;
                if tokens.write.is_none() && tokens.read.is_none() {
                    return Err(ApiError::new(
                        ErrorCode::NotConfigured,
                        "The project has no repositories",
                    ));
                }
                Ok(Credentials {
                    claude: None,
                    github: tokens.write,
                    github_read: tokens.read,
                })
            }
            CredentialKind::Claude => {
                let keys = crypto::keys(&cfg).map_err(|e| e.0)?;
                // One refresh per credential at a time; others wait for it.
                for _ in 0..80 {
                    if !self.refreshing.borrow().contains(&cred_id) {
                        break;
                    }
                    worker::Delay::from(std::time::Duration::from_millis(250)).await;
                }
                self.refreshing.borrow_mut().insert(cred_id.clone());
                let result = spec::claude_credential(&cfg, &db, &keys, &cred_id, now).await;
                self.refreshing.borrow_mut().remove(&cred_id);
                Ok(Credentials {
                    claude: Some(result.map_err(|e| e.0)?),
                    github: None,
                    github_read: None,
                })
            }
        }
    }

    // ───────────────────────────── Claude sign-in ─────────────────────────────

    fn login_start(&self, b: LoginStart) -> std::result::Result<serde_json::Value, ApiError> {
        // The runners that may run it, in their order (the person's own
        // first): a login passes its tokens through the host.
        let runners = match b.runners {
            Some(allowed) => allowed,
            None => self.live_runners().online,
        };
        let Some(runner_id) = self.login_runner(&runners, &[]) else {
            return Ok(serde_json::json!({ "ok": false }));
        };
        let _ = self.sql.exec(
            "INSERT OR REPLACE INTO logins (job_id, runner_id, user_id, created_at, runners, user) VALUES (?, ?, ?, ?, ?, ?)",
            Some(vec![
                sv(b.job_id.as_str()),
                sv(&runner_id),
                sv(b.user.id.as_str()),
                iv(now_ms()),
                sv(&serde_json::to_string(&runners).unwrap_or_default()),
                sv(&serde_json::to_string(&b.user).unwrap_or_default()),
            ]),
        );
        let sent = self.send_runner(
            &runner_id,
            &FleetToHost::ClaudeLoginStart {
                job_id: b.job_id,
                user: b.user,
            },
        );
        Ok(serde_json::json!({ "ok": sent, "runner_id": runner_id }))
    }

    /// Of `runners`, in the order to try them, the one a sign-in goes to,
    /// passing over those it went to whose driver wasn't ready (`tried`):
    /// the first online one whose driver is ready, as its host last said,
    /// as an offline one would be passed over. When none is, at first the
    /// first online one, whose host fails it saying why; after that, none
    /// (`fctl_domain::schedule::login_runner`).
    fn login_runner(&self, runners: &[String], tried: &[&str]) -> Option<String> {
        let online = self.live_runners().online;
        let runners: Vec<fctl_domain::schedule::LoginRunner<'_>> = runners
            .iter()
            .map(|r| fctl_domain::schedule::LoginRunner {
                id: r,
                online: online.contains(r),
                ready: self
                    .hello_of(r)
                    .is_none_or(|h| fctl_domain::schedule::driver_ready(&h.driver, &h.drivers)),
            })
            .collect();
        fctl_domain::schedule::login_runner(&runners, tried).map(str::to_owned)
    }

    /// Sends a sign-in whose runner, `from`, found its driver not ready
    /// (`error`) on to the next of its runners that can run it: the runner
    /// it went to, or `None` when none can.
    fn pass_login_on(
        &self,
        job_id: &LoginJobId,
        from: &str,
        row: &LoginRow,
        error: &str,
    ) -> Option<String> {
        let runners: Vec<String> = serde_json::from_str(row.runners.as_deref()?).ok()?;
        let user: fctl_proto::session::UserRef = serde_json::from_str(row.user.as_deref()?).ok()?;
        let mut tried: Vec<String> = row
            .tried
            .as_deref()
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_default();
        tried.push(from.to_owned());
        let first_error = row.first_error.as_deref().unwrap_or(error);
        loop {
            let ids: Vec<&str> = tried.iter().map(String::as_str).collect();
            let next = self.login_runner(&runners, &ids)?;
            let _ = self.sql.exec(
                "UPDATE logins SET runner_id = ?, tried = ?, first_error = ? WHERE job_id = ?",
                Some(vec![
                    sv(&next),
                    sv(&serde_json::to_string(&tried).unwrap_or_default()),
                    sv(first_error),
                    sv(job_id.as_str()),
                ]),
            );
            if self.send_runner(
                &next,
                &FleetToHost::ClaudeLoginStart {
                    job_id: job_id.clone(),
                    user: user.clone(),
                },
            ) {
                return Some(next);
            }
            // Gone since: the one after it.
            tried.push(next);
        }
    }

    fn login_row(&self, job_id: &str) -> Option<LoginRow> {
        self.sql
            .exec(
                "SELECT job_id, runner_id, user_id, runners, user, tried, first_error FROM logins WHERE job_id = ?",
                Some(vec![sv(job_id)]),
            )
            .and_then(|c| c.to_array::<LoginRow>())
            .ok()?
            .into_iter()
            .next()
    }

    fn login_code(&self, b: LoginCode) -> std::result::Result<serde_json::Value, ApiError> {
        let row = self
            .login_row(b.job_id.as_str())
            .ok_or_else(|| ApiError::not_found("Sign-in"))?;
        let runner = row.runner_id.ok_or_else(|| {
            ApiError::new(
                ErrorCode::Unavailable,
                "The sign-in lost its runner; start again",
            )
        })?;
        if !self.send_runner(
            &runner,
            &FleetToHost::ClaudeLoginCode {
                job_id: b.job_id,
                code: b.code,
            },
        ) {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "The runner went offline; start the sign-in again",
            ));
        }
        Ok(serde_json::json!({ "ok": true }))
    }

    async fn on_login_update(
        &self,
        runner_id: &str,
        job_id: &LoginJobId,
        update: ClaudeLoginUpdate,
        now: i64,
    ) {
        // Only from the runner the sign-in was sent to.
        let Some(row) = self
            .login_row(job_id.as_str())
            .filter(|r| r.runner_id.as_deref() == Some(runner_id))
        else {
            return;
        };
        let Ok(db) = self.env.d1("DB") else { return };
        // The runner the job is on, as people see it.
        let mut on = row.runner_id.clone();
        let state = match update {
            ClaudeLoginUpdate::Starting => ClaudeLoginState::Starting,
            // The host may be another member's: only Claude's own page is
            // shown and opened as the place to approve the sign-in.
            ClaudeLoginUpdate::AwaitingCode { url }
                if fctl_domain::remote_control::is_login_url(&url) =>
            {
                ClaudeLoginState::AwaitingCode { url }
            }
            ClaudeLoginUpdate::AwaitingCode { .. } => ClaudeLoginState::Failed {
                error: "The runner sent a sign-in link that isn't on claude.ai. Start the sign-in again, or connect a long-lived token instead.".into(),
            },
            ClaudeLoginUpdate::Verifying => ClaudeLoginState::Verifying,
            // Its runner's driver isn't ready (Docker stopped since its host
            // last said, say): it goes on to the next of its runners that
            // can run it, and stays starting meanwhile. When none can, it
            // fails with the first such runner's reason. Hosts that don't
            // say why fail it as before.
            ClaudeLoginUpdate::Failed {
                error,
                unready: Some(true),
            } => match self.pass_login_on(job_id, runner_id, &row, &error) {
                Some(next) => {
                    on = Some(next);
                    ClaudeLoginState::Starting
                }
                None => ClaudeLoginState::Failed {
                    error: row.first_error.clone().unwrap_or(error),
                },
            },
            ClaudeLoginUpdate::Failed { error, .. } => ClaudeLoginState::Failed { error },
            ClaudeLoginUpdate::Succeeded { bundle } => {
                match self.store_login(&db, &row.user_id, *bundle, now).await {
                    Ok(credential_id) => ClaudeLoginState::Succeeded { credential_id },
                    Err(e) => ClaudeLoginState::Failed { error: e.0.message },
                }
            }
        };
        if matches!(
            state,
            ClaudeLoginState::Succeeded { .. } | ClaudeLoginState::Failed { .. }
        ) {
            let _ = self.sql.exec(
                "DELETE FROM logins WHERE job_id = ?",
                Some(vec![sv(job_id.as_str())]),
            );
        }
        let text = serde_json::to_string(&state).unwrap_or_default();
        if let Ok(q) = crate::db::q(
            &db,
            "UPDATE claude_login_jobs SET state = ?, runner_id = ?, updated_at = ? WHERE id = ?",
            &[
                crate::db::s(&text),
                crate::db::os(on.as_deref()),
                crate::db::n(now),
                crate::db::s(job_id.as_str()),
            ],
        ) {
            let _ = q.run().await;
        }
        let job: Option<crate::api::claude::JobRow> = match crate::db::q(
            &db,
            &format!("{} WHERE j.id = ?", crate::api::claude::JOB_SELECT),
            &[crate::db::s(job_id.as_str())],
        ) {
            Ok(q) => q.first().await.ok().flatten(),
            Err(_) => None,
        };
        if let Some(job) = job {
            self.feed_login(&row.user_id, job.to_job());
        }
    }

    async fn store_login(
        &self,
        db: &worker::D1Database,
        user_id: &str,
        bundle: fctl_proto::runner::ClaudeOauthBundle,
        now: i64,
    ) -> crate::error::AppResult<fctl_proto::CredentialId> {
        let cfg = crate::config::Config::from_env(&self.env);
        let keys = crypto::keys(&cfg)?;
        let id = fctl_domain::ids::credential_id(now);
        let secret = crate::model::CredentialSecret {
            access_token: bundle.access_token,
            refresh_token: Some(bundle.refresh_token),
            expires_at: bundle.expires_at,
        };
        let sealed = keys.seal_json(
            &crate::model::CredentialRow::aad(id.as_str(), user_id),
            &secret,
        )?;
        let account = bundle
            .account
            .as_ref()
            .and_then(|a| serde_json::to_string(a).ok());
        let email = bundle.account.as_ref().and_then(|a| a.email.clone());
        crate::db::q(
            db,
            "INSERT INTO claude_credentials (id, user_id, kind, label, secret_enc, scopes, account_email, subscription_type, rate_limit_tier, account, status, expires_at, created_at, updated_at) \
             VALUES (?, ?, 'oauth', ?, ?, ?, ?, ?, ?, ?, 'active', ?, ?, ?)",
            &[
                crate::db::s(id.as_str()),
                crate::db::s(user_id),
                crate::db::s("Claude login"),
                crate::db::s(&sealed),
                crate::db::s(&bundle.scopes.join(" ")),
                crate::db::os(email.as_deref()),
                crate::db::os(bundle.subscription_type.as_deref()),
                crate::db::os(bundle.rate_limit_tier.as_deref()),
                crate::db::os(account.as_deref()),
                crate::db::on(secret.expires_at),
                crate::db::n(now),
                crate::db::n(now),
            ],
        )?
        .run()
        .await?;
        crate::db::q(
            db,
            "UPDATE users SET default_credential_id = ? WHERE id = ?",
            &[crate::db::s(id.as_str()), crate::db::s(user_id)],
        )?
        .run()
        .await?;
        crate::autopilots::owner_moved(&self.env, db, user_id, now).await;
        // They hear of it, as of a token they connect (`api::claude`): best
        // effort, since the connection is made, whatever the email does.
        if let Some(mail) = cfg.email.clone() {
            #[derive(Deserialize)]
            struct Email {
                email: String,
            }
            let person: Option<Email> = match crate::db::q(
                db,
                "SELECT email FROM users WHERE id = ?",
                &[crate::db::s(user_id)],
            ) {
                Ok(q) => q.first().await.ok().flatten(),
                Err(_) => None,
            };
            if let Some(person) = person {
                let instance = crate::instance::name(db, &cfg)
                    .await
                    .unwrap_or_else(|_| cfg.instance_name.clone());
                let (subject, text) = crate::api::claude::connected_notice(
                    &instance,
                    &person.email,
                    &cfg,
                    crate::api::claude::Connected::Login,
                );
                self.state.wait_until(async move {
                    let _ = crate::email::send(&mail, &person.email, &subject, &text).await;
                });
            }
        }
        Ok(id)
    }

    // ───────────────────────────── feed ─────────────────────────────

    /// The feeds with who they are for. Those whose access wasn't checked
    /// for [`FEED_STALE_MS`] close instead: their person may have lost it
    /// meanwhile.
    fn feed_sockets(&self) -> Vec<(WebSocket, FeedIdentity)> {
        let now = now_ms();
        self.state
            .get_websockets_with_tag(TAG_FEED)
            .into_iter()
            .filter_map(|ws| {
                let ident = ws.deserialize_attachment::<FeedIdentity>().ok().flatten()?;
                if now - ident.checked_at.unwrap_or_default() > FEED_STALE_MS {
                    let _ = ws.close(Some(CLOSE_RECHECK), Some("checking your access again"));
                    return None;
                }
                Some((ws, ident))
            })
            .collect()
    }

    /// Checks again who an open feed is for, as the Worker did when it
    /// opened: its token still signs its person in, and it shows what they
    /// see now (`crate::workspaces::feed_identity`). A feed whose token no
    /// longer works closes; one whose view changed is told, as when their
    /// workspaces change. A check D1 doesn't answer is left for the next.
    async fn recheck_feed(&self, ws: &WebSocket, ident: FeedIdentity, now: i64) {
        // Opened through an older Worker: through this one, it says.
        let Some(token_id) = ident.token_id.clone() else {
            let _ = ws.close(Some(CLOSE_RECHECK), Some("checking your access again"));
            return;
        };
        let Ok(db) = self.env.d1("DB") else { return };
        // Limited tokens open no feed (`fctl_domain::limits::allows`).
        let user = match crate::auth::by_token_id(&db, &token_id, now).await {
            Ok(Some(h)) if h.user.id == ident.user_id && h.limits.is_none() => {
                Some((h.user, h.settings))
            }
            Ok(_) => None,
            Err(e) => {
                worker::console_error!("checking a feed: {}", e.0.message);
                return;
            }
        };
        let Some((user, settings)) = user else {
            let _ = ws.close(Some(CLOSE_NO_ACCESS), Some("signed out"));
            return;
        };
        let mut fresh = match crate::workspaces::feed_identity(&db, &user, &settings).await {
            Ok(i) => i,
            Err(e) => {
                worker::console_error!("feed identity: {}", e.0.message);
                return;
            }
        };
        fresh.token_id = Some(token_id);
        fresh.checked_at = Some(now);
        let _ = ws.serialize_attachment(&fresh);
        if !fresh.same_view(&ident) {
            for text in self.view_changed(&fresh).await {
                let _ = ws.send_with_str(&text);
            }
        }
    }

    /// What tells a feed what its person now sees: the runners, and that
    /// their workspaces changed, after which the app fetches them again.
    async fn view_changed(&self, ident: &FeedIdentity) -> Vec<String> {
        let runners = self.runners_for(ident).await.unwrap_or_default();
        [
            serde_json::to_string(&FeedServer::Hello {
                runners,
                server_time: now_ms(),
            }),
            serde_json::to_string(&FeedServer::Workspaces),
        ]
        .into_iter()
        .filter_map(std::result::Result::ok)
        .collect()
    }

    fn feed_session(&self, s: &fctl_proto::session::Session) {
        let workspace = s.workspace.as_ref().map(|w| w.id.as_str());
        for (ws, ident) in self.feed_sockets() {
            if ident.sees(s.project_id.as_str(), workspace) {
                let mut copy = s.clone();
                copy.role = None;
                if let Ok(text) = serde_json::to_string(&FeedServer::Session {
                    session: Box::new(copy),
                }) {
                    let _ = ws.send_with_str(&text);
                }
            }
        }
    }

    fn feed_activity(&self, a: Activity) {
        let workspace = a.workspace_id.clone();
        let msg = FeedServer::Activity {
            session_id: a.session_id,
            project_id: a.project_id,
            kind: a.kind,
            weight: a.weight,
        };
        let Ok(text) = serde_json::to_string(&msg) else {
            return;
        };
        let project = match &msg {
            FeedServer::Activity { project_id, .. } => project_id.0.clone(),
            _ => String::new(),
        };
        for (ws, ident) in self.feed_sockets() {
            if ident.sees(&project, workspace.as_deref()) {
                let _ = ws.send_with_str(&text);
            }
        }
    }

    async fn feed_runner(&self, runner_id: &str) {
        self.feed_runners(&[runner_id]).await;
    }

    /// Shows these runners as they are now to the feeds that see them.
    async fn feed_runners(&self, runner_ids: &[&str]) {
        let Ok(rows) = self.runner_rows().await else {
            return;
        };
        let live = self.live_runners();
        let sockets = self.feed_sockets();
        for row in rows.iter().filter(|r| runner_ids.contains(&r.id.as_str())) {
            for (ws, ident) in &sockets {
                let view = feed_view(ident);
                if !row.visible_to(&view) {
                    continue;
                }
                if let Ok(text) = serde_json::to_string(&FeedServer::Runner {
                    runner: Box::new(row.to_runner(&live, &view)),
                }) {
                    let _ = ws.send_with_str(&text);
                }
            }
        }
    }

    /// What a session that waits says: for one that asks for labels, the
    /// pool that has them and why it can't take the session, where that
    /// explains it, and whether any runner takes it after a while; for
    /// one that no runner of its workspace takes, why
    /// ([`Self::no_runner_takes`]); otherwise what `wait` says.
    fn why_waits(&self, want: &spec::SessionWants, labels: &[String], wait: &Wait) -> String {
        let pooled = (!labels.is_empty())
            .then(|| self.pool_for(want, labels))
            .flatten()
            .and_then(|pool| {
                fctl_domain::pools::waiting_for(
                    &fctl_domain::pools::Named {
                        name: &pool.name,
                        runners: pool.runners,
                        starting: pool.starting,
                        max_runners: pool.max_runners,
                    },
                    wait,
                )
            });
        let reason = match (pooled, wait) {
            (Some(reason), _) => reason,
            (None, Wait::Workspace) => self.no_runner_takes(want),
            (None, wait) => wait.reason(),
        };
        match want.fallback_minutes {
            Some(m) if !labels.is_empty() => format!(
                "{}. Any runner takes it once it has waited {}.",
                reason.trim_end_matches('.'),
                fctl_domain::enrollment::minutes(m)
            ),
            _ => reason,
        }
    }

    /// The pool a session whose project asks for `labels` waits for: of its
    /// workspace's pools that have them, and run its person's sessions, the
    /// one with the fewest other labels, then the oldest.
    fn pool_for(
        &self,
        want: &spec::SessionWants,
        labels: &[String],
    ) -> Option<crate::pools::NamedPool> {
        let pools = self.named_pools.borrow();
        let fits: Vec<&crate::pools::NamedPool> = pools
            .iter()
            .filter(|p| p.workspace_id == want.workspace_id)
            .filter(|p| p.owner.is_none() || p.owner == want.person)
            .collect();
        let i = fctl_domain::pools::first_with(
            labels,
            fits.iter().map(|p| (p.labels.as_slice(), p.created_at)),
        )?;
        fits.get(i).map(|p| (*p).clone())
    }

    /// Why a session waits that no online runner takes
    /// ([`Wait::Workspace`]), by the runners, online or not, of its
    /// workspace (as of the last dispatch).
    fn no_runner_takes(&self, want: &spec::SessionWants) -> String {
        let candidates = self.candidates();
        if want.on_runners {
            // Only its person's runners take it, and of those only the
            // ones that keep their token.
            let online: Vec<&Candidate> =
                candidates.iter().filter(|c| c.serves.takes(want)).collect();
            let wait = if !online.is_empty() {
                TokenWait::NoToken {
                    old: online.iter().any(|c| c.claude_token.is_none()),
                }
            } else if self
                .runner_workspaces
                .borrow()
                .values()
                .any(|s| s.takes(want))
            {
                TokenWait::Offline
            } else {
                TokenWait::NoRunner
            };
            return wait.reason(&want.person_name);
        }
        let others_online = candidates
            .iter()
            .any(|c| c.serves.runs(&want.workspace_id) && !c.serves.takes(want));
        let runners = self.runner_workspaces.borrow();
        fctl_domain::schedule::no_runner_takes(
            want.own_runners.then_some(want.person_name.as_str()),
            runners.values().any(|s| s.takes(want)),
            runners.values().any(|s| s.runs(&want.workspace_id)),
            others_online,
            self.waiting_workspaces
                .borrow()
                .contains(&want.workspace_id),
        )
    }

    /// Reads which workspaces each runner serves, and for whom, for
    /// scheduling.
    async fn load_runner_workspaces(&self, db: &worker::D1Database) {
        #[derive(Deserialize)]
        struct R {
            runner_id: String,
            workspace_id: String,
            #[serde(deserialize_with = "crate::db::int_bool", default)]
            personal: bool,
            owner: Option<String>,
            #[serde(default)]
            pool_labels: Option<String>,
            #[serde(default)]
            pool_placement: Option<String>,
        }
        let rows: Vec<R> = match crate::db::q(
            db,
            concat!(
                "SELECT rw.runner_id, rw.workspace_id, rw.personal, r.created_by AS owner, \
                 et.labels AS pool_labels, et.placement AS pool_placement \
                 FROM runner_workspaces rw JOIN runners r ON r.id = rw.runner_id \
                 LEFT JOIN enrollment_tokens et ON et.id = r.enrollment_id WHERE r.enabled = 1 AND ",
                crate::serves!()
            ),
            &[],
        ) {
            Ok(q) => match q.all().await {
                Ok(r) => r,
                Err(e) => {
                    worker::console_error!("reading runners' workspaces: {}", e.0.message);
                    return;
                }
            },
            Err(_) => return,
        };
        let mut map: std::collections::HashMap<String, Serves> = std::collections::HashMap::new();
        for r in rows {
            let serves = map.entry(r.runner_id).or_default();
            serves.owner = r.owner;
            serves.workspaces.push((r.workspace_id, r.personal));
            serves.pool_labels = crate::model::pool_labels(r.pool_labels.as_deref());
            serves.packed =
                r.pool_placement.as_deref().and_then(Placement::parse) == Some(Placement::Packed);
        }
        *self.runner_workspaces.borrow_mut() = map;
        self.load_named_pools(db).await;
        #[derive(Deserialize)]
        struct W {
            workspace_id: String,
        }
        let waiting: Vec<W> = match crate::db::q(
            db,
            "SELECT DISTINCT workspace_id FROM runners WHERE pending_until IS NOT NULL AND workspace_id IS NOT NULL \
             AND created_by IS NULL",
            &[],
        ) {
            Ok(q) => q.all().await.unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        *self.waiting_workspaces.borrow_mut() =
            waiting.into_iter().map(|w| w.workspace_id).collect();
    }

    /// Reads the pools with labels that may still run sessions: those whose
    /// token still enrolls, or that have runners. A session that asks for
    /// their labels names one as it waits.
    async fn load_named_pools(&self, db: &worker::D1Database) {
        match crate::pools::named(db, now_ms()).await {
            Ok(pools) => *self.named_pools.borrow_mut() = pools,
            Err(e) => worker::console_error!("reading pools: {}", e.0.message),
        }
    }

    /// A pool's labels, placement or name changed: its runners carry them
    /// at once, feeds show them, and sessions that wait for its labels may
    /// start now.
    async fn pool_changed(&self, token_id: &str) {
        let Ok(db) = self.env.d1("DB") else { return };
        let runners = crate::pools::runners_of(&db, token_id)
            .await
            .unwrap_or_default();
        self.load_runner_workspaces(&db).await;
        let ids: Vec<&str> = runners.iter().map(String::as_str).collect();
        self.feed_runners(&ids).await;
        self.dispatch().await;
    }

    /// People's workspaces changed: the sessions that run on their Claude
    /// subscription where they may no longer run them stop, their feeds
    /// show what they now may, with the runners of their workspaces, and
    /// they fetch their workspaces again.
    async fn workspaces_changed(&self, user_ids: &[String]) {
        let Ok(db) = self.env.d1("DB") else { return };
        self.stop_unlent(&db, user_ids).await;
        let settings = match crate::instance::settings(&db).await {
            Ok(s) => s,
            Err(e) => {
                worker::console_error!("instance settings: {}", e.0.message);
                return;
            }
        };
        for user_id in user_ids {
            let sockets = self.state.get_websockets_with_tag(&feed_user_tag(user_id));
            if sockets.is_empty() {
                continue;
            }
            let Ok(Some(person)) = user_row(&db, user_id).await else {
                continue;
            };
            for ws in sockets {
                // Each keeps the token it was opened with, checked as before,
                // and sees what its sign-in opens: a workspace's own sign-in
                // requirement may close it to one of their browsers and not
                // another.
                let old = ws.deserialize_attachment::<FeedIdentity>().ok().flatten();
                let token_id = old.as_ref().and_then(|o| o.token_id.clone());
                let mut user = person.clone();
                if let Some(t) = &token_id {
                    match crate::auth::by_token_id(&db, t, now_ms()).await {
                        Ok(Some(h)) if h.user.id == *user_id => {
                            user.request_sign_in = h.user.request_sign_in;
                        }
                        Ok(_) => {
                            let _ = ws.close(Some(CLOSE_NO_ACCESS), Some("signed out"));
                            continue;
                        }
                        Err(e) => {
                            worker::console_error!("checking a feed: {}", e.0.message);
                            continue;
                        }
                    }
                }
                let mut ident = match crate::workspaces::feed_identity(&db, &user, &settings).await
                {
                    Ok(i) => i,
                    Err(e) => {
                        worker::console_error!("feed identity: {}", e.0.message);
                        continue;
                    }
                };
                let messages = self.view_changed(&ident).await;
                ident.token_id = token_id;
                ident.checked_at = old.and_then(|o| o.checked_at);
                let _ = ws.serialize_attachment(&ident);
                for text in &messages {
                    let _ = ws.send_with_str(text);
                }
            }
        }
    }

    /// Stops the active sessions that run on the Claude subscription of
    /// `user_ids` where its person may no longer run them
    /// (`spec::credential_serves`): they lost their role in its project,
    /// its share, or its workspace's two-factor requirement closed it to
    /// them. Their tokens get no refresh there anyway; this stops the
    /// agents at once, and a resume runs them on the resumer's.
    async fn stop_unlent(&self, db: &worker::D1Database, user_ids: &[String]) {
        #[derive(Deserialize)]
        struct Lent {
            id: String,
            credential_id: String,
            #[serde(default)]
            runner_id: Option<String>,
        }
        let Ok(users) = serde_json::to_string(user_ids) else {
            return;
        };
        let lent: Vec<Lent> = match crate::db::q(
            db,
            "SELECT s.id AS id, s.credential_id AS credential_id, s.runner_id AS runner_id FROM sessions s \
             JOIN claude_credentials c ON c.id = s.credential_id \
             WHERE c.user_id IN (SELECT value FROM json_each(?)) \
             AND s.status IN ('queued','provisioning','preparing','running','idle','paused')",
            &[crate::db::s(&users)],
        ) {
            Ok(stmt) => stmt.all().await.unwrap_or_default(),
            Err(_) => return,
        };
        for l in lent {
            match spec::credential_serves(db, &l.credential_id, &l.id).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    worker::console_error!("checking whose session {} runs: {}", l.id, e.0.message);
                    continue;
                }
            }
            let stopped = self
                .stop(Stop {
                    session_id: SessionId(l.id.clone()),
                    reason: StopReason::User,
                    destroy: false,
                })
                .await;
            if let Err(e) = stopped {
                worker::console_error!("stopping session {}: {}", l.id, e.message);
            }
            // As for a runner that no longer runs it (`unserved`): a host
            // that ignores the stop keeps no uplink to it, and opens no
            // other (`spec::check_runs`). It reports the end on its own
            // connection.
            if let Some(runner_id) = &l.runner_id {
                self.close_uplink(&l.id, runner_id).await;
            }
        }
    }

    fn feed_usage(&self, u: ClaudeUsage) {
        let Ok(text) = serde_json::to_string(&FeedServer::ClaudeUsage {
            credential_id: u.credential_id,
            usage: u.usage,
        }) else {
            return;
        };
        for (ws, ident) in self.feed_sockets() {
            if ident.user_id == u.user_id {
                let _ = ws.send_with_str(&text);
            }
        }
    }

    fn feed_login(&self, user_id: &str, job: ClaudeLoginJob) {
        let Ok(text) = serde_json::to_string(&FeedServer::ClaudeLogin { job: Box::new(job) })
        else {
            return;
        };
        for (ws, ident) in self.feed_sockets() {
            if ident.user_id == user_id {
                let _ = ws.send_with_str(&text);
            }
        }
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    /// An online runner of `wsp_1` with one slot, `active` of it taken.
    fn runner(id: &str, active: u32, snapshots: bool, bucket: Option<&str>) -> Candidate {
        Candidate {
            id: id.into(),
            name: id.into(),
            capacity: 1,
            active,
            labels: Vec::new(),
            sandbox: None,
            draining: false,
            low_disk: false,
            image: None,
            allowed_images: None,
            allowed_builds: None,
            reviews: false,
            unready: None,
            claude_token: None,
            serves: Serves {
                owner: Some("usr_owner".into()),
                workspaces: vec![("wsp_1".into(), false)],
                pool_labels: Vec::new(),
                packed: false,
            },
            packed: false,
            snapshots,
            snapshot_bucket: bucket.and_then(|b| fctl_domain::snapshots::Bucket::parse(b).ok()),
            first: false,
        }
    }

    /// A resume of a session of `wsp_1` with a snapshot, at `location`
    /// when it is in a bucket.
    fn resume(location: Option<&str>) -> spec::SessionWants {
        spec::SessionWants {
            workspace_id: "wsp_1".into(),
            person: Some("usr_owner".into()),
            snapshot: true,
            snapshot_location: location.map(str::to_owned),
            ..Default::default()
        }
    }

    fn picked(
        runners: &[Candidate],
        want: &spec::SessionWants,
        wait: bool,
    ) -> std::result::Result<String, Wait> {
        pick_runner(runners, want, &[], None, wait).map(|(id, _)| id)
    }

    #[wasm_bindgen_test]
    fn a_resume_waits_a_while_for_a_runner_with_its_snapshots_bucket() {
        let want = resume(Some("s3://acme/fctl/ses_1/snp_1"));
        let busy = [
            runner("rnr_bucket", 1, true, Some("s3://acme/fctl")),
            runner("rnr_other", 0, true, Some("s3://other/fctl")),
            runner("rnr_none", 0, true, None),
        ];
        // The runner with its bucket is busy: it waits for it, while it
        // waits for its sandbox's runner...
        assert_eq!(picked(&busy, &want, true), Err(Wait::Busy));
        // ...then starts on another, from its branch.
        assert!(picked(&busy, &want, false).is_ok_and(|id| id != "rnr_bucket"));
        // With room there, it goes there.
        let room = [
            runner("rnr_other", 0, true, Some("s3://other/fctl")),
            runner("rnr_bucket", 0, true, Some("s3://acme/fctl")),
        ];
        assert_eq!(picked(&room, &want, true).as_deref(), Ok("rnr_bucket"));
        // With no runner online that has its bucket, it doesn't wait.
        let none = [runner("rnr_other", 0, true, Some("s3://other/fctl"))];
        assert_eq!(picked(&none, &want, true).as_deref(), Ok("rnr_other"));
    }

    /// Runners on one bucket under different prefixes read only their own
    /// snapshots: a resume waits for one under its snapshot's.
    #[wasm_bindgen_test]
    fn a_resume_waits_for_a_runner_under_its_snapshots_prefix() {
        let want = resume(Some("s3://acme/team-a/ses_1/snp_1"));
        let busy = [
            runner("rnr_a", 1, true, Some("s3://acme/team-a")),
            runner("rnr_b", 0, true, Some("s3://acme/team-b")),
        ];
        assert_eq!(picked(&busy, &want, true), Err(Wait::Busy));
        let room = [
            runner("rnr_b", 0, true, Some("s3://acme/team-b")),
            runner("rnr_a", 0, true, Some("s3://acme/team-a")),
        ];
        assert_eq!(picked(&room, &want, true).as_deref(), Ok("rnr_a"));
    }

    /// A session that studio couldn't start (an image it can't pull, say)
    /// goes to another runner, busy or not, and fails once none other
    /// could run it.
    #[wasm_bindgen_test]
    fn a_session_goes_to_the_runners_that_didnt_fail_to_start_it() {
        let want = spec::SessionWants {
            workspace_id: "wsp_1".into(),
            person: Some("usr_owner".into()),
            ..Default::default()
        };
        let studio = Tried {
            runner_id: "rnr_studio".into(),
            name: "studio".into(),
            reason: "ghcr.io/acme/agent:1 is not on this host and can't be pulled".into(),
        };
        let tried = std::slice::from_ref(&studio);
        let runners = |laptop_busy: u32| {
            vec![
                runner("rnr_studio", 0, false, None),
                runner("rnr_laptop", laptop_busy, false, None),
            ]
        };
        let pick = |runners: Vec<Candidate>, tried: &[Tried]| {
            pick_runner(&untried(runners, tried), &want, &[], None, false).map(|(id, _)| id)
        };
        // Free, studio would take it first; it goes to laptop instead.
        assert_eq!(pick(runners(1), &[]).as_deref(), Ok("rnr_studio"));
        assert_eq!(pick(runners(0), tried).as_deref(), Ok("rnr_laptop"));
        // While laptop is busy, it waits for laptop.
        let busy = pick(runners(1), tried);
        assert_eq!(busy, Err(Wait::Busy));
        assert!(!busy.is_err_and(|w| w.rules_out(false)));
        // With no other runner online, it fails.
        let alone = pick(vec![runner("rnr_studio", 0, false, None)], tried);
        assert!(alone.is_err_and(|w| w.rules_out(false)));
        // Nor does one of another workspace take it.
        let mut elsewhere = runner("rnr_other", 0, false, None);
        elsewhere.serves.workspaces = vec![("wsp_2".into(), false)];
        let other = pick(vec![runner("rnr_studio", 0, false, None), elsewhere], tried);
        assert!(other.is_err_and(|w| w.rules_out(false)));
    }

    #[wasm_bindgen_test]
    fn a_resume_waits_a_while_for_a_host_that_restores_snapshots() {
        let want = resume(None);
        let runners = [
            runner("rnr_new", 1, true, None),
            runner("rnr_old", 0, false, None),
        ];
        assert_eq!(picked(&runners, &want, true), Err(Wait::Busy));
        assert_eq!(picked(&runners, &want, false).as_deref(), Ok("rnr_old"));
        // A session with no snapshot starts where there is room.
        let fresh = spec::SessionWants {
            snapshot: false,
            ..want
        };
        assert_eq!(picked(&runners, &fresh, true).as_deref(), Ok("rnr_old"));
    }
}
