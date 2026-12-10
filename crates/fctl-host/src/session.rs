//! One task per session: sandbox, fctl-agent, and the bridge between the
//! agent and the session's uplink.

use crate::caches::{self, Spot};
use crate::claude_relay;
use crate::claude_token::{self, Secrets};
use crate::config::{HostConfig, Images};
use crate::driver::{AgentIo, DiskSpot, Driver, Sandbox, SandboxSpec, Socket, sandbox_name};
use crate::files;
use crate::liveness::{Check, Health, Reach, Reached, Retry};
use crate::uplink::Uplink;
use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fctl_domain::disk;
use fctl_domain::image::ImageWant;
use fctl_domain::size::{self, Want};
use fctl_proto::agent::{
    AgentConfig, AgentToHost, ClaudeRelay, FEATURE_CHECKPOINTS, FEATURE_CLAUDE_RELAY, HostToAgent,
    MAX_FRAME_BYTES, SandboxCache,
};
use fctl_proto::api::{AgentAnswer, AgentCall};
use fctl_proto::event::{LogLevel, LogLine, LogSource, Notice, NoticeLevel, PublishedFile};
use fctl_proto::microvm::SandboxSuspended;
use fctl_proto::runner::{
    CLAUDE_STAND_IN, ClaudeCredential, CredentialKind, DriverInfo, GithubCredential, SandboxLimits,
    SandboxSize, SessionSpec, StopReason,
};
use fctl_proto::session::SessionStatus;
use fctl_proto::uplink::{
    AgentUnreachable, Delivery, DeliveryKind, FEATURE_ATTACHMENTS, FEATURE_SETTINGS, SandboxPaused,
    SessionState, UplinkDown, UplinkUp,
};
use fctl_proto::{ApiError, DeliveryId, ErrorCode, Millis, RunnerId, SessionId};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// What every session task shares.
pub struct HostCtx {
    pub cfg: HostConfig,
    pub driver: Driver,
    pub token: String,
    pub runner_id: Mutex<Option<RunnerId>>,
    /// What this host gives each sandbox, as last measured.
    pub sandbox: Mutex<SandboxLimits>,
    /// The drivers this host could use, as last probed.
    pub drivers: Mutex<Vec<DriverInfo>>,
    /// Where the disk that sandboxes take is measured, as last probed.
    pub disk_spot: Mutex<DiskSpot>,
    /// Held while an image builds: one build at a time.
    pub builds: tokio::sync::Mutex<()>,
    /// One per image being built: sessions that need the same one wait for
    /// the session that builds it.
    pub build_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Held while `builds.json` changes.
    pub build_record: Mutex<()>,
    /// The free disk (MiB) where sandboxes are, as last measured: sessions
    /// pause their sandboxes while it is nearly full
    /// (`fctl_domain::disk::holds`). `None` until measured, and while it
    /// can't be.
    pub disk: tokio::sync::watch::Sender<Option<u64>>,
    /// What relays Claude's connections for the sessions whose Claude
    /// tokens stay out of their sandboxes: made the first time one needs it.
    pub claude_relay: Mutex<Option<Arc<claude_relay::Relay>>>,
    /// Where its certificate authority is kept: [`claude_relay::FILE`] in
    /// the directory of `host.toml`.
    pub claude_relay_ca: PathBuf,
    /// A bucket of the organization's own that it keeps its sessions'
    /// snapshots in (`[snapshots]` in host.toml), if it has one.
    pub snapshot_store: Option<Arc<crate::s3::Store>>,
}

impl HostCtx {
    /// Before [`refresh_facts`](Self::refresh_facts): sandboxes sized by
    /// this machine, no drivers probed, and the disk measured in the data
    /// directory.
    pub fn new(cfg: HostConfig, driver: Driver, token: String) -> Self {
        let sandbox = cfg.sandbox_limits(crate::driver::machine());
        let disk_spot = DiskSpot::Dir(cfg.data_dir());
        Self {
            cfg,
            driver,
            token,
            runner_id: Mutex::new(None),
            sandbox: Mutex::new(sandbox),
            drivers: Mutex::new(Vec::new()),
            disk_spot: Mutex::new(disk_spot),
            builds: tokio::sync::Mutex::new(()),
            build_locks: Mutex::new(HashMap::new()),
            build_record: Mutex::new(()),
            disk: tokio::sync::watch::channel(None).0,
            claude_relay: Mutex::new(None),
            claude_relay_ca: crate::config::config_dir().join(claude_relay::FILE),
            snapshot_store: None,
        }
    }

    /// What relays Claude's connections, made the first time a session
    /// needs it: the host's certificate authority, kept for the next start.
    pub fn claude_relay(&self) -> Result<Arc<claude_relay::Relay>> {
        let mut relay = self
            .claude_relay
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(r) = relay.as_ref() {
            return Ok(r.clone());
        }
        let made = Arc::new(claude_relay::Relay {
            authority: claude_relay::Authority::load_or_make(&self.claude_relay_ca)?,
            upstream: claude_relay::Upstream::anthropic(),
        });
        *relay = Some(made.clone());
        Ok(made)
    }

    /// The lock of the build of `tag`, shared by the sessions that need it.
    pub fn build_lock(&self, tag: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .build_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        locks.entry(tag.to_owned()).or_default().clone()
    }

    /// The images and builds this host's sessions may start from.
    pub fn images(&self) -> Images {
        self.cfg.images(self.driver.builds_images())
    }

    pub fn runner_id(&self) -> RunnerId {
        self.runner_id
            .lock()
            .ok()
            .and_then(|r| r.clone())
            .unwrap_or_else(|| RunnerId("rnr_unknown".into()))
    }

    pub fn sandbox_limits(&self) -> SandboxLimits {
        *self.sandbox.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Why the driver this host uses isn't ready, as last probed; `None`
    /// when it is, or hasn't been probed.
    pub fn driver_problem(&self) -> Option<String> {
        let name = self.driver.name();
        self.drivers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|d| d.name == name && !d.available)
            .map(|d| d.detail.clone().unwrap_or_else(|| "not available".into()))
    }

    pub fn drivers(&self) -> Vec<DriverInfo> {
        self.drivers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether the drivers differ from `said`, what the control plane last
    /// heard of them.
    pub fn drivers_differ(&self, said: &[DriverInfo]) -> bool {
        *self.drivers.lock().unwrap_or_else(PoisonError::into_inner) != said
    }

    /// Probes the driver this host uses again, now, and notes what it found
    /// for the next heartbeat: why it isn't ready, or `None` when it is. A
    /// sandbox it failed to make may have failed for that: Docker stopped
    /// since the last probe, say.
    pub async fn recheck_driver(&self) -> Option<String> {
        let mut info = self.driver.probe().await;
        // Sandboxes that lost their network, which the host couldn't bring
        // back (`driver::network`), only it knows of.
        if info.available
            && let Some(why) = self.network_down().await
        {
            info.available = false;
            info.detail = Some(why);
        }
        let why = (!info.available).then(|| {
            info.detail
                .clone()
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| "not available".into())
        });
        let mut drivers = self.drivers.lock().unwrap_or_else(PoisonError::into_inner);
        match drivers.iter_mut().find(|d| d.name == info.name) {
            Some(d) => *d = info,
            None => drivers.push(info),
        }
        why
    }

    /// Probes the drivers and measures what sandboxes run on again (Docker's
    /// VM may have been resized), and finds where their disk is. The
    /// runner's hello reports what this found last, so the control
    /// connection never waits on a runtime; a Docker daemon that doesn't
    /// answer leaves the limits and the disk's place as they were. First it
    /// starts Apple's `container` service when that is the driver and it
    /// isn't running (the Mac restarted, say), which may take minutes: when
    /// the host starts, it connects only after that, as it would take no
    /// sessions before.
    pub async fn refresh_facts(&self) {
        self.driver.start_service().await;
        let data_dir = self.cfg.data_dir();
        let (mut drivers, size, spot) = tokio::join!(
            Driver::probe_all(&self.cfg),
            self.driver.measure(),
            self.driver.disk_spot(&data_dir)
        );
        // The lambda driver only the host that uses it probes.
        if !drivers.iter().any(|d| d.name == self.driver.name()) {
            drivers.push(self.driver.probe().await);
        }
        // What holds up the driver this host uses only it knows: a VM that
        // doesn't answer, which the host doesn't stop (`driver::stuck`), or
        // sandboxes that lost their network, which it couldn't bring back
        // (`driver::network`).
        if let Some(why) = self.driver.held_up().await
            && let Some(d) = drivers.iter_mut().find(|d| d.name == self.driver.name())
        {
            d.available = false;
            d.detail = Some(why);
        }
        if let Some(d) = drivers.iter_mut().find(|d| d.name == self.driver.name())
            && d.available
            && let Some(why) = self.network_down().await
        {
            d.available = false;
            d.detail = Some(why);
        }
        *self.drivers.lock().unwrap_or_else(PoisonError::into_inner) = drivers;
        if let Some(size) = size {
            // A microVM is of its image's size, whatever a session asks for.
            let limits = match self.driver.sizes_itself() {
                true => SandboxLimits {
                    default: size,
                    max: size,
                },
                false => self.cfg.sandbox_limits(size),
            };
            *self.sandbox.lock().unwrap_or_else(PoisonError::into_inner) = limits;
        }
        if let Some(spot) = spot {
            *self
                .disk_spot
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = spot;
        }
    }

    /// Why the driver's sandboxes don't reach the network, which the host
    /// couldn't bring back (`driver::network`): it looks again now and then,
    /// with the host's fctl-agent for sandboxes where that is here already.
    async fn network_down(&self) -> Option<String> {
        let agent = crate::agentbin::linux_agent_here(&self.cfg);
        self.driver
            .network_down(agent.as_deref(), &self.cfg.own_images())
            .await
    }

    pub fn disk_spot(&self) -> DiskSpot {
        self.disk_spot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Free MiB where sandboxes keep their files, or `None` when it can't be
    /// measured. Inside the Docker VM this starts a container of the host's
    /// image.
    pub async fn disk_free_mb(&self) -> Option<u64> {
        let images = self.cfg.own_images();
        self.driver.disk_free_mb(&self.disk_spot(), &images).await
    }

    /// The CPUs and memory a session's sandbox gets on this host.
    pub fn sandbox_size(&self, spec: &SessionSpec) -> SandboxSize {
        Want::of(&spec.project.settings).on(&self.sandbox_limits())
    }

    /// Where a session's sandbox finds its project's package caches here:
    /// none when the project doesn't share them, or for a review session,
    /// whose pull request could steer its agent to leave things there for
    /// the project's other sessions; why not, when the project shares them
    /// and this host keeps none.
    pub fn cache_of(&self, spec: &SessionSpec) -> std::result::Result<Option<Spot>, String> {
        if !spec.project.settings.package_caches || spec.review.is_some() {
            return Ok(None);
        }
        let without = "so this session's package managers download what they need";
        if self.cfg.max_cache_mb().is_none() {
            return Err(format!(
                "{} keeps no package caches (max_cache_gb = 0 in its host.toml), {without}",
                self.cfg.name
            ));
        }
        let project = spec.project.id.as_str();
        if !caches::valid(project) {
            return Err(format!(
                "The project's id, {project}, can't name its package caches, {without}"
            ));
        }
        match self.driver.cache_spot(project, &self.cfg.data_dir()) {
            Some(spot) => Ok(Some(spot)),
            None => Err(format!(
                "{} keeps no package caches with the {} driver, {without}",
                self.cfg.name,
                self.driver.name()
            )),
        }
    }

    pub fn uplink_url(&self, session: &SessionId) -> String {
        format!(
            "{}/api/v1/runner/sessions/{}/uplink",
            self.cfg.server.trim_end_matches('/'),
            session
        )
    }
}

pub enum Start {
    New(Box<SessionSpec>),
    /// A sandbox found running after a host restart.
    Recover(SessionId),
}

pub enum SessionCmd {
    Stop {
        reason: StopReason,
        destroy: bool,
    },
    /// A newer run of this session waits to start: skip the final status.
    Superseded,
    /// Let the session's suspended microVM go to make room for a new
    /// session's, its session stopping (`driver::lambda`): nothing, unless
    /// its sandbox is suspended with its snapshot saved.
    LetGo,
    Credentials {
        request_id: Option<String>,
        claude: Option<ClaudeCredential>,
        github: Option<GithubCredential>,
        github_read: Option<GithubCredential>,
        error: Option<String>,
    },
}

/// The request id of the Claude credential a session found running after
/// a restart asks for, which no agent request waits for.
const RECOVERED_CREDENTIALS: &str = "host-recovered";

pub enum SessionEvent {
    CredentialRequest {
        session_id: SessionId,
        request_id: String,
        kind: CredentialKind,
    },
    /// The run ended.
    Ended {
        session_id: SessionId,
        status: SessionStatus,
        reason: Option<String>,
        run_id: Option<String>,
    },
    /// The run never started: its sandbox couldn't be made or started here
    /// (`reason` says why), and the control plane queues it again. For the
    /// driver, which isn't ready (`unready`), it comes back here once it
    /// is; for anything else, it starts on another runner that can run it,
    /// or fails when there is none.
    HandedBack {
        session_id: SessionId,
        reason: String,
        unready: bool,
    },
}

/// How a run ended, as [`run`] says it.
#[derive(Debug, PartialEq)]
enum Ran {
    /// It ran, or tried to, and ended: how and why.
    Ended(SessionStatus, Option<String>),
    /// It never started here ([`SessionEvent::HandedBack`]).
    HandedBack { reason: String, unready: bool },
}

#[derive(Clone)]
pub struct Report {
    pub status: SessionStatus,
    pub agent_seq: u64,
    /// Since when its sandbox, a microVM, has been suspended.
    pub suspended_since: Option<Millis>,
}

pub struct SessionHandle {
    pub tx: mpsc::UnboundedSender<SessionCmd>,
    pub report: Arc<Mutex<Report>>,
}

pub fn spawn(
    ctx: Arc<HostCtx>,
    start: Start,
    events: mpsc::UnboundedSender<SessionEvent>,
) -> SessionHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    let report = Arc::new(Mutex::new(Report {
        status: SessionStatus::Provisioning,
        agent_seq: 0,
        suspended_since: None,
    }));
    let r = report.clone();
    tokio::spawn(async move {
        let (id, run_id) = match &start {
            Start::New(spec) => (spec.session_id.clone(), spec.run_id.clone()),
            Start::Recover(id) => (id.clone(), None),
        };
        let event = match run(ctx, start, rx, events.clone(), r).await {
            Ran::Ended(status, reason) => SessionEvent::Ended {
                session_id: id,
                status,
                reason,
                run_id,
            },
            Ran::HandedBack { reason, unready } => SessionEvent::HandedBack {
                session_id: id,
                reason,
                unready,
            },
        };
        let _ = events.send(event);
    });
    SessionHandle { tx, report }
}

/// A framed connection to fctl-agent. Dropping it kills the exec that
/// carries it.
struct AgentLink {
    /// Frames for the agent, each with what hears once it is written, if
    /// anything waits for that ([`crate::snapshots::Paced`]).
    tx: mpsc::UnboundedSender<(HostToAgent, Option<tokio::sync::oneshot::Sender<()>>)>,
    rx: mpsc::UnboundedReceiver<AgentToHost>,
    health: Health,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    _child: Option<tokio::process::Child>,
}

impl Drop for AgentLink {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl AgentLink {
    /// Frames from the agent go without `secrets`: Claude tokens, which
    /// must not reach the control plane in what it sends there.
    fn open(io: AgentIo, sandbox: &str, secrets: Secrets) -> Self {
        let (tx, mut out_rx) =
            mpsc::unbounded_channel::<(HostToAgent, Option<tokio::sync::oneshot::Sender<()>>)>();
        let (in_tx, rx) = mpsc::unbounded_channel::<AgentToHost>();
        let mut tasks = Vec::new();
        let mut child = io.child;
        // Why an exec failed: the runtime's errors, or fctl-agent's.
        if let Some(stderr) = child.as_mut().and_then(|c| c.stderr.take()) {
            let sandbox = sandbox.to_owned();
            tasks.push(tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        tracing::warn!("attaching to {sandbox}: {}", line.trim());
                    }
                }
            }));
        }
        let mut writer = io.writer;
        tasks.push(tokio::spawn(async move {
            while let Some((msg, written)) = out_rx.recv().await {
                let Ok(mut line) = serde_json::to_string(&msg) else {
                    continue;
                };
                line.push('\n');
                if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err()
                {
                    break;
                }
                if let Some(w) = written {
                    let _ = w.send(());
                }
            }
        }));
        let reader = io.reader;
        tasks.push(tokio::spawn(async move {
            let mut reader = BufReader::with_capacity(256 * 1024, reader);
            let mut line = String::new();
            loop {
                line.clear();
                // What runs in the sandbox can write to the link: a line
                // without an end mustn't fill the host's memory, where other
                // sessions run.
                let mut frame = (&mut reader).take(MAX_FRAME_BYTES as u64 + 1);
                match frame.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) if n > MAX_FRAME_BYTES => break,
                    Ok(_) => {}
                }
                if line.trim().is_empty() {
                    continue;
                }
                let line = secrets.redact_frame(&line);
                match serde_json::from_str::<AgentToHost>(line.trim()) {
                    Ok(m) => {
                        if in_tx.send(m).is_err() {
                            break;
                        }
                    }
                    Err(e) => tracing::warn!("malformed frame from fctl-agent: {e}"),
                }
            }
        }));
        Self {
            tx,
            rx,
            health: Health::new(Instant::now()),
            tasks,
            _child: child,
        }
    }

    fn send(&self, msg: HostToAgent) {
        let _ = self.tx.send((msg, None));
    }

    /// Sends a frame whose sender waits until it is written.
    fn send_paced(&self, p: crate::snapshots::Paced) {
        let _ = self.tx.send((p.frame, p.written));
    }
}

fn state(status: SessionStatus, reason: &str) -> SessionState {
    SessionState {
        status,
        reason: Some(reason.to_owned()),
        resume_at: None,
        branch: None,
        model: None,
        effort: None,
        claude_session_id: None,
        remote_control: None,
        stats: None,
        title: None,
        description: None,
        context: None,
    }
}

/// A delivery from the control plane: messages wait for their files (in
/// order), interrupts go straight to the agent.
fn route(
    delivery: Delivery,
    jobs: &mpsc::UnboundedSender<files::Job>,
    link: Option<&AgentLink>,
    queued: &mut Vec<HostToAgent>,
) {
    if matches!(delivery.kind, DeliveryKind::Message { .. }) {
        let _ = jobs.send(files::Job::Deliver(delivery));
        return;
    }
    match link {
        Some(l) => l.send(HostToAgent::Deliver { delivery }),
        None => queued.push(HostToAgent::Deliver { delivery }),
    }
}

/// A change of model or effort level (`DeliveryKind::Settings`): an agent
/// that starts again in this run (`agent_config`) starts Claude on it.
fn follow_settings(spec: &mut SessionSpec, delivery: &Delivery) {
    if let DeliveryKind::Settings { model, effort, .. } = &delivery.kind {
        if let Some(m) = model {
            spec.model = Some(m.clone());
        }
        if let Some(e) = effort {
            spec.effort = Some(e.clone());
        }
    }
}

/// Takes the changes of model or effort level out of what waits for an
/// agent that said hello without them, which couldn't read them, and
/// returns their ids.
fn refuse_settings(
    unconfirmed: &mut Vec<Delivery>,
    queued: &mut Vec<HostToAgent>,
) -> Vec<DeliveryId> {
    let mut refused: Vec<DeliveryId> = unconfirmed
        .iter()
        .filter(|d| d.kind.is_settings())
        .map(|d| d.id.clone())
        .collect();
    unconfirmed.retain(|d| !d.kind.is_settings());
    queued.retain(|f| match f {
        HostToAgent::Deliver { delivery } if delivery.kind.is_settings() => {
            if !refused.contains(&delivery.id) {
                refused.push(delivery.id.clone());
            }
            false
        }
        _ => true,
    });
    refused
}

/// What the control plane hears of a change of model or effort level that
/// the agent in the sandbox can't make.
fn older_agent(delivery_id: DeliveryId) -> UplinkUp {
    UplinkUp::Delivered {
        delivery_id,
        ok: false,
        error: Some(
            "The agent in this sandbox started on an older fctl and can't change the model or the effort level while Claude runs. Stop and resume the session, then change them again.".into(),
        ),
    }
}

/// Sends the deliveries the agent hasn't confirmed over a new link, but
/// not those already waiting for one.
fn resend(
    unconfirmed: &[Delivery],
    jobs: &mpsc::UnboundedSender<files::Job>,
    link: &AgentLink,
    queued: &mut Vec<HostToAgent>,
) {
    let waiting = |d: &Delivery| {
        queued
            .iter()
            .any(|f| matches!(f, HostToAgent::Deliver { delivery } if delivery.id == d.id))
    };
    let again: Vec<Delivery> = unconfirmed
        .iter()
        .filter(|d| !waiting(d))
        .cloned()
        .collect();
    for d in again {
        route(d, jobs, Some(link), queued);
    }
}

/// Keeps `delivery` until the agent confirms it (the latest copy of each).
fn remember(unconfirmed: &mut Vec<Delivery>, delivery: &Delivery) {
    match unconfirmed.iter_mut().find(|d| d.id == delivery.id) {
        Some(d) => *d = delivery.clone(),
        None => unconfirmed.push(delivery.clone()),
    }
}

/// Sends a frame to the agent. An agent older than attachments gets its
/// messages without their files, and the transcript says so.
fn to_agent(l: &AgentLink, frame: HostToAgent, agent_files: bool, uplink: &Uplink) {
    if !agent_files {
        match &frame {
            HostToAgent::File { .. } => return,
            HostToAgent::Deliver {
                delivery:
                    Delivery {
                        kind: DeliveryKind::Message { attachments, .. },
                        ..
                    },
            } if !attachments.is_empty() => host_log(
                uplink,
                LogLevel::Warn,
                "The agent in this sandbox started on an older fctl and cannot take files, so it gets this message without its attachments. Stop and resume the session to update it.".into(),
            ),
            _ => {}
        }
    }
    l.send(frame);
}

/// What publishing a screenshot came to, for the agent that asked.
type Published = (String, std::result::Result<PublishedFile, ApiError>);

/// The most screenshots and calls one session's agent has the host send at
/// once. What runs in a sandbox can pose as its agent, and each holds up
/// to a frame's worth of memory on a host that runs other sessions too.
const MAX_IN_FLIGHT: usize = 8;

/// Why the host doesn't take another screenshot or call from a session's
/// agent now: it has [`MAX_IN_FLIGHT`] of them under way.
fn busy(in_flight: usize) -> Option<ApiError> {
    (in_flight >= MAX_IN_FLIGHT).then(|| {
        ApiError::new(
            ErrorCode::RateLimited,
            "The host is still sending this session's other screenshots and calls. Try again in a moment.",
        )
    })
}

/// Why the host doesn't upload a screenshot: its bytes (`data`, base64)
/// are more than the control plane takes, which fctl-agent checks too.
fn oversized(data: &str) -> Option<ApiError> {
    let most = 4 * (fctl_domain::published::MAX_BYTES as usize).div_ceil(3);
    (data.len() > most).then(|| {
        ApiError::validation(
            "file",
            format!(
                "Screenshots can be at most {}",
                fctl_domain::files::human_size(fctl_domain::published::MAX_BYTES)
            ),
        )
    })
}

/// Uploads a screenshot the agent publishes (`fctl publish`), retrying what
/// may pass, and hands the answer back for the agent.
fn publish(
    api: fctl_client::Api,
    session: SessionId,
    request_id: String,
    name: String,
    data: String,
    done: mpsc::UnboundedSender<Published>,
) {
    tokio::spawn(async move {
        let result = match STANDARD.decode(data.as_bytes()) {
            Ok(bytes) => upload(&api, &session, &name, bytes).await,
            Err(e) => Err(ApiError::bad_request(format!(
                "The screenshot's bytes are not base64: {e}"
            ))),
        };
        match &result {
            Ok(file) => tracing::info!("published {} for {session}", file.name),
            Err(e) => tracing::warn!("publishing {name} for {session}: {}", e.message),
        }
        let _ = done.send((request_id, result));
    });
}

async fn upload(
    api: &fctl_client::Api,
    session: &SessionId,
    name: &str,
    bytes: Vec<u8>,
) -> std::result::Result<PublishedFile, ApiError> {
    let mut delay = Duration::from_secs(1);
    let mut attempt = 1;
    loop {
        match api
            .runner_publish(session.as_str(), name, bytes.clone())
            .await
        {
            Ok(file) => return Ok(file),
            Err(e) if e.is_transient() && attempt < 3 => {
                tracing::warn!("publishing {name} for {session} (attempt {attempt}): {e}");
                tokio::time::sleep(delay).await;
                delay *= 3;
                attempt += 1;
            }
            Err(e) => {
                return Err(e.api().cloned().unwrap_or_else(|| {
                    ApiError::new(
                        ErrorCode::Unavailable,
                        format!("The host could not reach the control plane: {e}"),
                    )
                }));
            }
        }
    }
}

/// What the control plane answered an agent's call, for the agent that
/// asked.
type Answered = (String, std::result::Result<AgentAnswer, ApiError>);

/// Sends what the agent asks about its project (`fctl memory`, `fctl
/// retro`) to the control plane, and hands the answer back for the agent.
fn call(
    api: fctl_client::Api,
    session: SessionId,
    request_id: String,
    call: AgentCall,
    done: mpsc::UnboundedSender<Answered>,
) {
    tokio::spawn(async move {
        let result = ask(&api, &session, &call).await;
        if let Err(e) = &result {
            tracing::warn!("a call of the agent of {session}: {}", e.message);
        }
        let _ = done.send((request_id, result));
    });
}

/// Retries what may pass, where asking twice changes nothing: reading the
/// memory, the session's retrospectives, a review's threads or the
/// project's tickets, marking a note stale, updating a retrospective,
/// resolving a review thread and putting a review's summary in its pull
/// request's description, which takes the place of the one there. A
/// new note, retrospective or review that may have reached the control
/// plane isn't sent again, so that none is kept or posted twice; the agent
/// hears what went wrong and can ask again.
async fn ask(
    api: &fctl_client::Api,
    session: &SessionId,
    call: &AgentCall,
) -> std::result::Result<AgentAnswer, ApiError> {
    if let AgentCall::ApiBytes {
        method,
        path,
        body,
        content_type,
    } = call
    {
        return relay_file(
            api,
            session,
            method,
            path,
            body.as_deref(),
            content_type.as_deref(),
        )
        .await;
    }
    let again = match call {
        AgentCall::Memories { .. }
        | AgentCall::MarkStale { .. }
        | AgentCall::Retrospectives
        | AgentCall::UpdateRetrospective { .. }
        | AgentCall::ResolveThread { .. }
        | AgentCall::ReviewThreads
        | AgentCall::SummarizePullRequest { .. } => true,
        // What reads the tracker, or Slack; a request this host doesn't
        // know may write.
        AgentCall::Ticket { request } => {
            serde_json::from_value::<fctl_proto::tickets::TicketRequest>(request.clone())
                .is_ok_and(|r| r.reads())
        }
        AgentCall::Slack { request } => {
            serde_json::from_value::<fctl_proto::slack::SlackRequest>(request.clone())
                .is_ok_and(|r| r.reads())
        }
        // An autopilot's reads of the API.
        AgentCall::Api { method, .. } => method.eq_ignore_ascii_case("GET"),
        _ => false,
    };
    let mut delay = Duration::from_secs(1);
    let mut attempt = 1;
    loop {
        match api.runner_call(session.as_str(), call).await {
            Ok(answer) => return Ok(answer),
            Err(e) if again && e.is_transient() && attempt < 3 => {
                tracing::warn!("a call of the agent of {session} (attempt {attempt}): {e}");
                tokio::time::sleep(delay).await;
                delay *= 3;
                attempt += 1;
            }
            Err(e) => {
                return Err(e.api().cloned().unwrap_or_else(|| {
                    ApiError::new(
                        ErrorCode::Unavailable,
                        format!("The host could not reach the control plane: {e}"),
                    )
                }));
            }
        }
    }
}

/// How long the host tries an autopilot's file for, every try included:
/// fctl-agent tells the autopilot to try again after two minutes
/// (`CALL_TIMEOUT`), and a try still going then would upload or download
/// it a second time, for nobody.
const RELAY_FILE_WITHIN: Duration = Duration::from_secs(110);

/// The least time left worth another try of a file.
const RELAY_FILE_AGAIN_WITH: Duration = Duration::from_secs(15);

/// An autopilot's upload or download of a file (`AgentCall::ApiBytes`):
/// the host sends the file to the control plane as it is, rather than in
/// JSON, and hands the answer back in base64, retrying what may pass while
/// fctl-agent still waits ([`RELAY_FILE_WITHIN`]). An upload sent twice
/// leaves one unsent, which the control plane deletes after a day.
async fn relay_file(
    api: &fctl_client::Api,
    session: &SessionId,
    method: &str,
    path: &str,
    body: Option<&str>,
    content_type: Option<&str>,
) -> std::result::Result<AgentAnswer, ApiError> {
    let bytes = match body {
        Some(data) => {
            let most = 4 * (fctl_domain::files::MAX_FILE_BYTES as usize).div_ceil(3);
            if data.len() > most {
                return Err(ApiError::validation(
                    "file",
                    format!(
                        "Files can be at most {}",
                        fctl_domain::files::human_size(fctl_domain::files::MAX_FILE_BYTES)
                    ),
                ));
            }
            Some(STANDARD.decode(data.as_bytes()).map_err(|e| {
                ApiError::bad_request(format!("The file's bytes are not base64: {e}"))
            })?)
        }
        None => None,
    };
    let deadline = Instant::now() + RELAY_FILE_WITHIN;
    let mut delay = Duration::from_secs(1);
    let mut attempt = 1;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match api
            .runner_relay(
                session.as_str(),
                method,
                path,
                bytes.clone(),
                content_type,
                left,
            )
            .await
        {
            Ok((status, content_type, data)) => {
                return Ok(AgentAnswer::ApiBytes {
                    status,
                    content_type,
                    body: STANDARD.encode(&data),
                });
            }
            Err(e)
                if e.is_transient()
                    && attempt < 3
                    && again_within(deadline, delay, Instant::now()) =>
            {
                tracing::warn!("a file of the agent of {session} (attempt {attempt}): {e}");
                tokio::time::sleep(delay).await;
                delay *= 3;
                attempt += 1;
            }
            Err(e) => {
                return Err(e.api().cloned().unwrap_or_else(|| {
                    ApiError::new(
                        ErrorCode::Unavailable,
                        format!("The host could not reach the control plane: {e}"),
                    )
                }));
            }
        }
    }
}

/// Whether another try of a file, after waiting `delay` from `now`, still
/// has [`RELAY_FILE_AGAIN_WITH`] before `deadline`.
fn again_within(deadline: Instant, delay: Duration, now: Instant) -> bool {
    deadline.saturating_duration_since(now + delay) >= RELAY_FILE_AGAIN_WITH
}

/// How long a sandbox that stayed paused as it was resumed waits before the
/// host tries again.
const RESUME_AGAIN_AFTER: Duration = Duration::from_secs(10);

/// The most bytes of snapshot this run's agent may hand over: its spec's,
/// where it asks for one; and, for a run the host recovered after a
/// restart, whose spec it no longer has, as much as any instance allows
/// (the control plane refuses what the session's own doesn't keep).
/// `None`: it saves none.
fn snapshot_limit(spec: Option<&SessionSpec>) -> Option<u64> {
    match spec {
        Some(s) => s.snapshot.as_ref().filter(|s| s.save).map(|s| s.max_bytes),
        None => Some(u64::from(fctl_proto::api::MAX_SNAPSHOT_MB) * 1024 * 1024),
    }
}

/// Whether a run's sandbox goes as the run ends rather than stops: a review
/// agent's, with a driver that would keep it suspended for the session's
/// next run (AWS Lambda's microVMs, which wait so for the runner's
/// `terminate_after_minutes`). Nothing runs a review again: its agent
/// takes no messages, and a new commit starts a new review. Other drivers'
/// stopped sandboxes cost no compute, and the host's expiry removes them; a
/// run the host recovered after a restart has no spec here, and is kept.
fn lets_go(suspends: bool, spec: Option<&SessionSpec>) -> bool {
    suspends && spec.is_some_and(|s| s.review.is_some())
}

/// Whether this run's spec asks its agent to save a snapshot as it stops:
/// not known, so not said, for a run the host recovered after a restart.
fn saves_by_spec(spec: Option<&SessionSpec>) -> bool {
    spec.and_then(|s| s.snapshot.as_ref())
        .is_some_and(|s| s.save)
}

fn host_log(uplink: &Uplink, level: LogLevel, text: String) {
    uplink.log(LogLine {
        source: LogSource::Host,
        level,
        text,
    });
}

/// Tells the session's viewers whether the host reaches the agent, and
/// whether it holds the sandbox paused, which each such message says.
fn report_reach(uplink: &Uplink, reached: Reached, paused: Option<&SandboxPaused>) {
    let unreachable = match reached {
        Reached::Not { since, reason } => Some(AgentUnreachable {
            since: wall_ms(since),
            reason,
        }),
        Reached::Again => None,
    };
    uplink.send(UplinkUp::AgentLink {
        unreachable,
        paused: paused.cloned(),
        suspended: None,
    });
}

/// What the host says as it suspended a session's microVM, and as it
/// resumed it.
fn suspended_words(after_secs: u32) -> String {
    format!(
        "Suspended its microVM after {} with nothing running. Anything for the agent resumes it as it was, in a second or two",
        fctl_domain::microvm::span(u64::from(after_secs))
    )
}

fn resumed_words(took: Duration, suspended_for_ms: Millis) -> String {
    format!(
        "Resumed its microVM in {:.1} s, after {} suspended",
        took.as_secs_f64(),
        fctl_domain::microvm::span(u64::try_from(suspended_for_ms / 1000).unwrap_or(0))
    )
}

/// A checkpoint the host asked of the agent before it suspends the sandbox.
struct Checkpoint {
    id: String,
    asked: Instant,
    /// What the agent answered: whether it saved a snapshot.
    saved: Option<bool>,
}

/// `t` as milliseconds since the Unix epoch.
fn wall_ms(t: Instant) -> Millis {
    let ago = Instant::now().saturating_duration_since(t).as_millis();
    crate::expiry::now_ms() - i64::try_from(ago).unwrap_or(i64::MAX)
}

/// Why a session couldn't start, as its status says: a full disk by name,
/// ahead of what went wrong.
fn failure(runner: &str, e: &anyhow::Error) -> String {
    if disk::out_of_space(e.as_ref()) {
        format!("Runner {runner} ran out of disk: {e:#}")
    } else {
        format!("{e:#}")
    }
}

/// Why a session ended whose sandbox the host stopped on `runner`, its VM
/// having stopped answering (`driver::stuck`).
fn stopped_stuck(runner: &str) -> String {
    format!(
        "This session's sandbox stopped answering, so runner {runner}'s host stopped it: with Apple's `container`, one sandbox that doesn't answer holds up every other on the runner. Resume the session to start it again, with its files."
    )
}

/// `with 800 MiB free`, or nothing for a disk not measured yet.
fn with_free(free_mb: Option<u64>) -> String {
    free_mb.map_or_else(String::new, |f| format!(", with {} free", size::memory(f)))
}

/// What the session's viewers hear of a sandbox the host paused.
fn paused_for(free_mb: Option<u64>) -> SandboxPaused {
    SandboxPaused {
        since: crate::expiry::now_ms(),
        reason: format!("it is nearly out of disk{}", with_free(free_mb)),
    }
}

/// What the transcript says as the host pauses the sandbox.
fn paused_notice(runner: &str, free_mb: Option<u64>) -> Notice {
    Notice::new(
        NoticeLevel::Warn,
        "sandbox_paused",
        format!(
            "Runner {runner} is nearly out of disk{}, so its host paused this session's sandbox, where what the agent writes would be lost. The sandbox keeps what it holds, and the agent carries on where it was once there is room.",
            with_free(free_mb)
        ),
    )
}

/// What the transcript says as the host resumes the sandbox: it has room
/// again, or the session stops.
fn resumed_notice(runner: &str, free_mb: Option<u64>, stopping: bool) -> Notice {
    let message = if stopping {
        format!("Runner {runner} resumed this session's sandbox to stop it.")
    } else {
        format!(
            "Runner {runner} has room on its disk again{}, so its host resumed this session's sandbox.",
            with_free(free_mb)
        )
    };
    Notice::new(NoticeLevel::Info, "sandbox_resumed", message)
}

/// What the transcript says as the host starts fctl-agent again while its
/// disk is below its floor, which may be why the agent stopped answering.
/// Nothing with room.
fn restart_notice(runner: &str, free_mb: Option<u64>, min_free_mb: Option<u64>) -> Option<Notice> {
    let free = size::memory(free_mb?);
    let what = match disk::room(free_mb, min_free_mb)? {
        fctl_proto::runner::DiskRoom::Out => format!(
            "fctl-agent stopped answering in the sandbox, perhaps because runner {runner} is nearly out of disk, with {free} free"
        ),
        fctl_proto::runner::DiskRoom::Low => format!(
            "fctl-agent stopped answering in the sandbox while runner {runner} is low on disk, with {free} free, below the {} its host keeps free",
            size::memory(min_free_mb?)
        ),
    };
    Some(Notice::new(
        NoticeLevel::Warn,
        "agent_restarted",
        format!("{what}. Its host is starting it again."),
    ))
}

/// What the transcript says when starting fctl-agent again failed for want
/// of disk.
fn start_failed_notice(runner: &str, e: &anyhow::Error) -> Notice {
    Notice::new(
        NoticeLevel::Error,
        "agent_restarted",
        format!(
            "Its host couldn't start fctl-agent in the sandbox again: runner {runner} ran out of disk ({e:#}). It tries again."
        ),
    )
}

/// Makes the session's sandbox, or starts the one it has, and starts
/// fctl-agent there: the sandbox, and where the agent finds the project's
/// package caches.
async fn prepare(
    ctx: &HostCtx,
    spec: &SessionSpec,
    uplink: &Uplink,
) -> Result<(Sandbox, Option<SandboxCache>)> {
    let name = sandbox_name(spec.session_id.as_str());
    let log_uplink = |line: String| host_log(uplink, LogLevel::Info, line);
    // A sandbox that could send around what keeps it off cloud metadata
    // services goes before anything goes by its being here, as the image
    // below does: the run makes a new one, its project's build too.
    if ctx.driver.retire_raw_sandbox(&name).await? {
        log_uplink(format!(
            "Starting in a new sandbox: {name} was made with raw sockets, with which it could reach the cloud's metadata service, so Claude starts a new conversation on the session's branch"
        ));
    }
    let want = ImageWant::of(&spec.project.settings, spec.project.repo.as_ref());
    let (image, fallback_image) = match want {
        // A sandbox that is here already keeps the image it was made from.
        ImageWant::Build(_)
            if ctx.driver.builds_images() && !ctx.driver.sandbox_exists(&name).await? =>
        {
            uplink.state(state(
                SessionStatus::Provisioning,
                &format!("Getting the sandbox image ready on {}", ctx.cfg.name),
            ));
            (crate::build::image(ctx, spec, &log_uplink).await?, None)
        }
        // The control plane checked the reference; the host takes none that
        // its runtime could read as anything else (`-…`, a flag).
        ImageWant::Image(image) => match fctl_domain::image::ImageRef::parse(&image) {
            Some(_) if !image.starts_with('-') => (image, None),
            _ => anyhow::bail!("The project's image isn't an image reference: {image}"),
        },
        _ => (ctx.cfg.image(), ctx.cfg.fallback_image()),
    };
    let size = ctx.sandbox_size(spec);
    let cache = match ctx.cache_of(spec) {
        Ok(cache) => cache,
        Err(why) => {
            log_uplink(why);
            None
        }
    };
    // Apple's `container` mounts a directory that must be there, also for
    // a sandbox made with the caches of a project that no longer shares
    // them, and the process driver's agents use it directly. Without it,
    // the session runs without caches.
    let make = |spot: &Spot| {
        match spot {
        Spot::Dir(dir) => std::fs::create_dir_all(dir).map_err(|e| {
            format!(
                "Making the package caches' directory {} failed ({e}), so this session's package managers download what they need",
                dir.display()
            )
        }),
        Spot::Volume(_) => Ok(()),
    }
    };
    let data = ctx.cfg.data_dir();
    let mounted = caches::load(&caches::path(&data))
        .sandboxes
        .get(&name)
        .and_then(|project| ctx.driver.cache_spot(project, &data));
    if let Some(Err(why)) = mounted.as_ref().map(make) {
        tracing::warn!("{why}");
    }
    let cache = cache.filter(|spot| match make(spot) {
        Ok(()) => true,
        Err(why) => {
            log_uplink(why);
            false
        }
    });
    let for_agent = cache.as_ref().map(|spot| SandboxCache {
        dir: ctx.driver.cache_in_sandbox(spot),
        max_mb: ctx.cfg.max_cache_mb(),
    });
    let sspec = SandboxSpec {
        name,
        image,
        fallback_image,
        cpus: size.cpus,
        memory_mb: size.memory_mb,
        cache,
    };
    let sb = ctx.driver.ensure(&sspec, &log_uplink).await?;
    if ctx.driver.needs_linux_agent() {
        let bin = crate::agentbin::linux_agent(&ctx.cfg)
            .await
            .context("getting fctl-agent for the sandbox")?;
        ctx.driver.install_agent(&sb, &bin).await?;
        // Before anything of the session's runs: a run that can't be kept
        // off them doesn't start.
        ctx.driver
            .keep_off_metadata(&sb, &bin)
            .await
            .context(KEEP_OFF_FAILED)?;
        // A sandbox of Apple's `container` that lost the network would fail
        // to clone: the host brings it back, or the session waits
        // (`driver::network`).
        let images: Vec<String> = std::iter::once(sspec.image.clone())
            .chain(sspec.fallback_image.clone())
            .chain(ctx.cfg.own_images())
            .collect();
        ctx.driver
            .ready_network(&sb, &bin, &images, &log_uplink)
            .await?;
    }
    ctx.driver.start_agent(&sb).await?;
    Ok((sb, for_agent))
}

/// Why a run doesn't start when its sandbox can't be kept off cloud
/// metadata services ([`crate::driver::Driver::keep_off_metadata`]), and
/// the way round it for a runner that should let it reach them.
const KEEP_OFF_FAILED: &str = "Couldn't keep the sandbox off the cloud's metadata service, which hands out the runner's own credentials (allow_cloud_metadata = true in the runner's host.toml lets sandboxes reach it)";

/// Why this host takes no session now: `studio's docker driver isn't ready:
/// the Docker daemon isn't running`.
pub fn not_ready(ctx: &HostCtx, why: &str) -> String {
    format!(
        "{}'s {} driver isn't ready: {why}",
        ctx.cfg.name,
        ctx.driver.name()
    )
}

/// Whether someone asked to stop the session, of what came for it so far.
fn stop_asked(cmds: &mut mpsc::UnboundedReceiver<SessionCmd>) -> bool {
    let mut asked = false;
    while let Ok(cmd) = cmds.try_recv() {
        asked |= matches!(cmd, SessionCmd::Stop { .. });
    }
    asked
}

/// Starts fctl-agent in a sandbox that has one, perhaps of an older host,
/// which may not run as root (`serve --user`): this host's goes in first.
/// One that runs keeps running.
async fn start_again(ctx: &HostCtx, sb: &Sandbox, uplink: &Uplink) -> Result<()> {
    if ctx.driver.needs_linux_agent() {
        match crate::agentbin::linux_agent(&ctx.cfg).await {
            Ok(bin) => {
                if let Err(e) = ctx.driver.install_agent(sb, &bin).await {
                    tracing::warn!("putting this host's fctl-agent in {}: {e:#}", sb.name);
                }
                // A sandbox from before hosts kept sandboxes off cloud
                // metadata services is kept off them from now on. Its run
                // is under way: it carries on, and the session hears why
                // it may reach them, which its next run won't.
                if let Err(e) = ctx.driver.keep_off_metadata(sb, &bin).await {
                    tracing::warn!("{} may reach cloud metadata services: {e:#}", sb.name);
                    host_log(
                        uplink,
                        LogLevel::Warn,
                        format!(
                            "This sandbox may reach the cloud's metadata service, which hands out the runner's own credentials, until the session's next run, which keeps it off it or doesn't start: {e:#}"
                        ),
                    );
                }
            }
            Err(e) => tracing::warn!(
                "putting this host's fctl-agent in {}: getting fctl-agent for the sandbox: {e:#}",
                sb.name
            ),
        }
    }
    ctx.driver.start_agent(sb).await
}

async fn run(
    ctx: Arc<HostCtx>,
    start: Start,
    mut cmds: mpsc::UnboundedReceiver<SessionCmd>,
    events: mpsc::UnboundedSender<SessionEvent>,
    report: Arc<Mutex<Report>>,
) -> Ran {
    let (session_id, mut spec) = match start {
        Start::New(spec) => (spec.session_id.clone(), Some(spec)),
        Start::Recover(id) => (id, None),
    };
    // A bucket of the host's own keeps snapshots up to its own limit, not
    // the control plane's.
    if let (Some(store), Some(snapshot)) = (
        &ctx.snapshot_store,
        spec.as_mut().and_then(|s| s.snapshot.as_mut()),
    ) {
        snapshot.max_bytes = store.max_bytes;
    }
    // The Claude tokens its agent has: the one it starts with, those it
    // gets later, and the one this host keeps (a session found running
    // after a restart may have it), kept out of what the agent sends.
    let secrets = Secrets::default();
    if let Some(spec) = &spec {
        secrets.add(&spec.credentials.claude.access_token);
    }
    if let Ok(Some(kept)) = claude_token::load(&ctx.cfg.claude_token()) {
        secrets.add(&kept.token);
    }
    // A session found running after this host restarted: its agent has a
    // Claude token this host no longer knows. It asks for the one the
    // session runs on now, which the agent takes as its own too, so that
    // what it prints of it stays redacted (as any Claude token does by its
    // shape: `claude_token::redact_shapes`).
    if spec.is_none() {
        let _ = events.send(SessionEvent::CredentialRequest {
            session_id: session_id.clone(),
            request_id: RECOVERED_CREDENTIALS.into(),
            kind: CredentialKind::Claude,
        });
    }
    // Claude streams what it writes in pieces, which may split a token.
    let mut streaming = claude_token::StreamRedactor::default();
    let (uplink, mut down) = Uplink::start(
        ctx.uplink_url(&session_id),
        ctx.token.clone(),
        ctx.runner_id(),
    );
    let api = fctl_client::Api::new(&ctx.cfg.server, Some(ctx.token.clone()));
    let (jobs, mut ready) = files::start(api.clone(), session_id.clone());
    let (published_tx, mut published_rx) = mpsc::unbounded_channel::<Published>();
    let (answered_tx, mut answered_rx) = mpsc::unbounded_channel::<Answered>();
    // A snapshot the agent hands over as it stops, and its upload, which
    // ends before the run is said to have; and the parts of one fetched
    // for an agent that restores it.
    let mut spool: Option<crate::snapshots::Spool> = None;
    // Whether any of a snapshot came, and whether the stop's deadline cut
    // the run off before its agent said it had ended.
    let mut snapshot_came = false;
    let mut forced = false;
    // When the stop began, which bounds how long parts may keep it waiting.
    let mut stop_since: Option<Instant> = None;
    let mut upload: Option<tokio::task::JoinHandle<Result<(), crate::snapshots::NotSaved>>> = None;
    // A snapshot's parts on their way to the agent, one at a time, and one
    // that waits for a link while there is none.
    let (snapshot_tx, mut snapshot_rx) = mpsc::unbounded_channel::<crate::snapshots::Paced>();
    let mut paced_waiting: Vec<crate::snapshots::Paced> = Vec::new();
    // Screenshots and calls under way (`MAX_IN_FLIGHT`).
    let mut in_flight: usize = 0;
    let set_report = |status: SessionStatus, seq: Option<u64>| {
        if let Ok(mut r) = report.lock() {
            r.status = status;
            if let Some(s) = seq {
                r.agent_seq = r.agent_seq.max(s);
            }
        }
    };
    let set_suspended = |since: Option<Millis>| {
        if let Ok(mut r) = report.lock() {
            r.suspended_since = since;
        }
    };
    let reported_seq = || report.lock().map(|r| r.agent_seq).unwrap_or(u64::MAX);
    // A session's sandbox the host suspends as it waits with nothing
    // running, a microVM (`driver::lambda`): not a review agent's, which
    // stops as soon as its review is posted.
    let microvms = ctx
        .driver
        .lambda()
        .filter(|_| spec.as_ref().is_none_or(|s| s.review.is_none()));
    // Whether the sandbox goes as the run ends, whatever the stop asked: a
    // review agent's microVM, which would otherwise wait suspended for a
    // run that never comes ([`lets_go`]).
    let lets_go = lets_go(ctx.driver.suspends(), spec.as_deref());
    // The sandbox, while the host holds it suspended.
    let mut suspended: Option<SandboxSuspended> = None;
    // Where the agent finds the project's package caches.
    let mut cache = None;
    // A sandbox found paused as the host restarted.
    let mut found_paused = false;
    let sb = match &spec {
        Some(spec) => {
            uplink.state(state(
                SessionStatus::Provisioning,
                &format!("Creating the sandbox on {}", ctx.cfg.name),
            ));
            // A stop calls off the preparation: a runtime that hangs may
            // keep it waiting until its commands time out.
            let preparing = prepare(&ctx, spec, &uplink);
            tokio::pin!(preparing);
            let mut listening = true;
            let prepared = loop {
                tokio::select! {
                    r = &mut preparing => break Ok(r),
                    c = cmds.recv(), if listening => match c {
                        Some(SessionCmd::Stop { destroy, .. }) => break Err(destroy),
                        // Nothing else is for an agent that isn't there yet.
                        Some(_) => {}
                        None => listening = false,
                    },
                }
            };
            match prepared {
                Ok(Ok((sb, for_agent))) => {
                    cache = for_agent;
                    sb
                }
                Ok(Err(e)) => {
                    // Its VM stopped answering as it was readied, and the
                    // host stopped it (`driver::stuck`).
                    let msg = match ctx
                        .driver
                        .stopped_as_stuck(&sandbox_name(session_id.as_str()))
                    {
                        true => stopped_stuck(&ctx.cfg.name),
                        false => failure(&ctx.cfg.name, &e),
                    };
                    // The session goes back to the control plane's queue
                    // rather than fail, unless someone stopped it meanwhile.
                    // The driver may have stopped being ready since the host
                    // last probed it (Docker quit, say): the session starts
                    // once a runner can start it, back here once the driver
                    // is ready. So does one whose sandbox can't start for
                    // now, Apple's `container` having lost the network
                    // (`driver::network`). Anything else that kept it from
                    // starting here (an image this runner can't pull, a
                    // sandbox that doesn't start) may not keep another
                    // runner from it: the control plane starts it there, or
                    // fails it when no other runner can run it.
                    let down = e
                        .downcast_ref::<crate::driver::network::Down>()
                        .map(|d| d.0.clone());
                    let unready = ctx.recheck_driver().await.or(down);
                    if stop_asked(&mut cmds) {
                        host_log(&uplink, LogLevel::Error, msg.clone());
                        uplink.state(state(SessionStatus::Failed, &msg));
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        return Ran::Ended(SessionStatus::Failed, Some(msg));
                    }
                    // A sandbox it made or started stops: another runner
                    // may start the session, and one that ran here would
                    // keep its share of the machine. Should it come back
                    // here, it starts again.
                    let sb = ctx.driver.handle(&sandbox_name(session_id.as_str()));
                    let (stopped, removed) = ctx.driver.finish(&sb, lets_go).await;
                    if let Err(e) = stopped.and(removed) {
                        tracing::debug!("stopping {}: {e:#}", sb.name);
                    }
                    let back = match unready {
                        Some(why) => {
                            let reason = not_ready(&ctx, &why);
                            tracing::warn!("{session_id} goes back to the queue: {reason} ({msg})");
                            host_log(
                                &uplink,
                                LogLevel::Warn,
                                format!(
                                    "{reason}, so the session waits for a runner that can start it"
                                ),
                            );
                            Ran::HandedBack {
                                reason,
                                unready: true,
                            }
                        }
                        None => {
                            tracing::warn!(
                                "{session_id} goes back to the queue, for another runner: {msg}"
                            );
                            host_log(
                                &uplink,
                                LogLevel::Warn,
                                format!("Couldn't start the session on {}: {msg}", ctx.cfg.name),
                            );
                            Ran::HandedBack {
                                reason: msg,
                                unready: false,
                            }
                        }
                    };
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    return back;
                }
                Err(destroy) => {
                    let sb = ctx.driver.handle(&sandbox_name(session_id.as_str()));
                    let (stopped, removed) = ctx.driver.finish(&sb, destroy || lets_go).await;
                    if let Err(e) = stopped {
                        tracing::warn!("stopping {}: {e:#}", sb.name);
                    }
                    if let Err(e) = removed {
                        tracing::warn!("removing {}: {e:#}", sb.name);
                    }
                    let msg = "Stopped before it started".to_owned();
                    uplink.state(state(SessionStatus::Stopped, &msg));
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    return Ran::Ended(SessionStatus::Stopped, Some(msg));
                }
            }
        }
        None => {
            let sb = ctx.driver.handle(&sandbox_name(session_id.as_str()));
            // Suspended as it waited with nothing running: it stays so
            // until something comes for the agent, which runs on as it was.
            let found_suspended = microvms.and_then(|d| d.suspended(&sb.name));
            if let (Some(d), Some(since)) = (microvms, found_suspended) {
                tracing::info!("{} is suspended since {since}", sb.name);
                let s = SandboxSuspended {
                    since,
                    until: d
                        .settings()
                        .map(|st| fctl_domain::microvm::terminate_at(since, &st)),
                    microvm: d.microvm_id(&sb.name),
                };
                uplink.send(UplinkUp::AgentLink {
                    unreachable: None,
                    paused: None,
                    suspended: Some(s.clone()),
                });
                set_suspended(Some(since));
                set_report(SessionStatus::Idle, None);
                suspended = Some(s);
            }
            // Paused while the disk was nearly full: it stays so until the
            // disk has room, and its agent runs on once it resumes.
            if suspended.is_some() {
            } else if ctx.driver.pauses() && ctx.driver.paused(&sb).await {
                tracing::info!("{} is paused until there is room on the disk", sb.name);
                found_paused = true;
            } else if let Err(e) = start_again(&ctx, &sb, &uplink).await {
                tracing::warn!("restarting fctl-agent in {}: {e:#}", sb.name);
            }
            sb
        }
    };

    let mut acked: u64 = 0;
    let mut welcomed = false;
    let mut link: Option<AgentLink> = None;
    // Frames for the agent while none is attached, in order.
    let mut queued: Vec<HostToAgent> = Vec::new();
    // Whether the attached agent takes `File` frames.
    let mut agent_files = false;
    // Whether the attached agent changes the model and effort level Claude
    // works at; until it says hello, it may.
    let mut agent_settings = true;
    let mut exited: Option<(SessionStatus, Option<String>)> = None;
    let mut stop: Option<(bool, Instant)> = None;
    let mut superseded = false;
    // A fresh agent for a resumed session numbers its events after the ones
    // the control plane has, so it waits for the uplink's Welcome.
    let mut configure_when_welcomed = false;
    // Whether the attached agent relays Claude's connections to the host
    // when asked to ([`FEATURE_CLAUDE_RELAY`]).
    let mut agent_relays = false;
    // Whether its Claude has the stand-in, and the host the token, which
    // it puts in on Claude's connections ([`claude_relay`]): from the
    // configuration it gave the agent, or the agent's hello after a
    // restart, when the host asks the control plane for the token again.
    let mut relaying = false;
    let claude_token = claude_relay::Token::default();
    let mut token_asked: u64 = 0;
    // Whether the host has asked the control plane for the session's
    // Claude token and waits for it: a session found running after a
    // restart asks at once.
    let mut token_wanted = spec.is_none();
    let channels = Arc::new(AtomicUsize::new(0));
    // When the host last said that Claude has as many connections as it
    // relays: once a minute at most.
    let mut cap_told: Option<Instant> = None;
    // Whether the agent has said hello since the host started, and so
    // whether its Claude has the stand-in. Until then, a Claude token the
    // host asked for after a restart waits here rather than go to an agent
    // whose Claude may have the stand-in.
    let mut hello_seen = false;
    let mut held_creds: Option<HeldCredentials> = None;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    // Attaching runs in a task of its own, so that a runtime that hangs
    // doesn't hold up the session; after a failure it waits, and starts
    // fctl-agent again first in case it is gone (harmless when it isn't).
    // It gives why starting it failed, if it did, and the link.
    let mut attaching: Option<tokio::task::JoinHandle<(Option<anyhow::Error>, Result<AgentIo>)>> =
        None;
    let mut attach_at = Some(Instant::now());
    let mut restart_agent = false;
    let mut retry = Retry::default();
    // Deliveries the agent hasn't confirmed. Frames sent over a link that
    // died may have died with it, so a new link gets these again (the agent
    // ignores the ones it has).
    let mut unconfirmed: Vec<Delivery> = Vec::new();
    let mut said_hello = false;
    // Whether the agent can be reached, for the session's viewers.
    let mut reach = Reach::default();
    reach.down(
        Instant::now(),
        Instant::now(),
        "no answer from fctl-agent yet",
    );
    let gave_up = || {
        let msg = "fctl-agent stopped responding in the sandbox".to_owned();
        uplink.state(state(SessionStatus::Failed, &msg));
        (SessionStatus::Failed, Some(msg))
    };
    // The host stopped the sandbox, whose VM stopped answering, and the
    // agent with it.
    let stuck = || {
        let msg = stopped_stuck(&ctx.cfg.name);
        uplink.state(state(SessionStatus::Failed, &msg));
        (SessionStatus::Failed, Some(msg))
    };
    // The free disk where sandboxes are, which pauses the sandbox while it
    // is nearly full (`disk::holds`): looked at once before anything else.
    let mut free_disk = ctx.disk.subscribe();
    free_disk.mark_changed();
    let mut measuring = true;
    // The sandbox, while the host holds it paused for want of disk.
    let mut held: Option<SandboxPaused> = None;
    if found_paused {
        let p = paused_for(*free_disk.borrow());
        uplink.send(UplinkUp::AgentLink {
            unreachable: None,
            paused: Some(p.clone()),
            suspended: None,
        });
        held = Some(p);
    }
    // Pausing failed while the disk is nearly full: tried once.
    let mut pause_failed = false;
    // Resuming failed, and the sandbox is still paused: tried again then.
    let mut resume_again_at: Option<Instant> = None;
    // Whether the transcript said why the host starts fctl-agent again,
    // since the agent last said hello.
    let mut told_restart = false;
    // When the agent last said that the session waits with nothing
    // running, and whether it saves a snapshot when asked to: the host
    // suspends a microVM after the settings' while.
    let mut quiet_since: Option<Instant> = None;
    let mut agent_checkpoints = false;
    let mut checkpoint: Option<Checkpoint> = None;
    // The agent saved its snapshot as the host last suspended the sandbox:
    // a microVM let go of then loses nothing.
    let mut checkpointed = spec.is_none() && microvms.is_some_and(|d| d.checkpointed(&sb.name));
    // Why the session stopped, where the host stopped it for its microVM
    // rather than the agent saying.
    let mut ending_reason: Option<String> = None;
    // Suspending (true) or resuming the sandbox, in a task of its own: what
    // came of it, and since when.
    let mut changing: Option<tokio::task::JoinHandle<(bool, Result<()>, Instant)>> = None;

    let outcome = loop {
        // Something for the agent comes while its microVM is suspended: it
        // resumes, and the host attaches once it has.
        if let Some(d) = microvms
            && suspended.is_some()
            && changing.is_none()
            && (!queued.is_empty() || !unconfirmed.is_empty())
        {
            let (d, sb) = (d.clone(), sb.clone());
            changing = Some(tokio::spawn(async move {
                let at = Instant::now();
                (false, d.resume(&sb).await, at)
            }));
        }
        if link.is_none()
            && attaching.is_none()
            && exited.is_none()
            && held.is_none()
            && suspended.is_none()
            && changing.is_none()
            && attach_at.is_some_and(|at| Instant::now() >= at)
        {
            attach_at = None;
            let restart = std::mem::take(&mut restart_agent);
            if restart
                && !told_restart
                && let Some(n) = restart_notice(
                    &ctx.cfg.name,
                    *free_disk.borrow(),
                    ctx.cfg.min_free_disk_mb(),
                )
            {
                uplink.send(UplinkUp::Notice { notice: n });
                told_restart = true;
            }
            let (ctx, sb, up) = (ctx.clone(), sb.clone(), uplink.clone());
            attaching = Some(tokio::spawn(async move {
                let started = if restart {
                    start_again(&ctx, &sb, &up).await.err()
                } else {
                    None
                };
                if let Some(e) = &started {
                    tracing::warn!("starting fctl-agent in {}: {e:#}", sb.name);
                }
                (started, ctx.driver.attach(&sb).await)
            }));
        }
        tokio::select! {
            r = async { match attaching.as_mut() { Some(a) => a.await, None => std::future::pending().await } } => {
                attaching = None;
                let (started, attached) = match r {
                    Ok((started, attached)) => (started, attached),
                    Err(e) => (None, Err(anyhow::Error::from(e))),
                };
                if let Some(e) = started
                    && !told_restart
                    && disk::out_of_space(e.as_ref())
                {
                    uplink.send(UplinkUp::Notice { notice: start_failed_notice(&ctx.cfg.name, &e) });
                    told_restart = true;
                }
                match attached {
                    Ok(io) => link = Some(AgentLink::open(io, &sb.name, secrets.clone())),
                    Err(e) => {
                        tracing::warn!("attaching to {}: {e:#}", sb.name);
                        reach.down(Instant::now(), Instant::now(), format!("{e:#}"));
                        let Some(wait) = retry.failed(Instant::now()) else { break gave_up() };
                        attach_at = Some(Instant::now() + wait);
                        restart_agent = true;
                    }
                }
            }
            msg = async { match link.as_mut() { Some(l) => l.rx.recv().await, None => std::future::pending().await } } => {
                let Some(msg) = msg else {
                    let closed = link.take();
                    let answered = closed.as_ref().is_some_and(|l| l.health.answered());
                    if let Some(done) = exited.clone() {
                        break done;
                    }
                    if stop.is_some() {
                        break (SessionStatus::Stopped, Some("Stopped".into()));
                    }
                    if answered {
                        tracing::info!("the link to fctl-agent in {} closed; attaching again", sb.name);
                        let heard = closed.as_ref().map_or_else(Instant::now, |l| l.health.last_heard());
                        reach.down(heard, Instant::now(), "the link to fctl-agent closed");
                        attach_at = Some(Instant::now() + Duration::from_millis(500));
                    } else {
                        tracing::warn!("attaching to {}: the link closed before fctl-agent said hello", sb.name);
                        reach.down(Instant::now(), Instant::now(), "the link closed before fctl-agent said hello");
                        let Some(wait) = retry.failed(Instant::now()) else { break gave_up() };
                        attach_at = Some(Instant::now() + wait);
                        restart_agent = true;
                    }
                    continue;
                };
                let Some(l) = link.as_mut() else { continue };
                l.health.heard(Instant::now());
                let l = &*l;
                match msg {
                    AgentToHost::Hello(h) => {
                        retry.reset();
                        told_restart = false;
                        if let Some(r) = reach.up() {
                            report_reach(&uplink, r, held.as_ref());
                        }
                        tracing::info!(
                            "attached to fctl-agent {} in {} (journal at agent_seq {})",
                            h.version,
                            sb.name,
                            h.agent_seq
                        );
                        set_report(h.status, Some(h.agent_seq));
                        agent_files = h.features.iter().any(|f| f == FEATURE_ATTACHMENTS);
                        agent_settings = h.features.iter().any(|f| f == FEATURE_SETTINGS);
                        agent_relays = h.features.iter().any(|f| f == FEATURE_CLAUDE_RELAY);
                        agent_checkpoints = h.features.iter().any(|f| f == FEATURE_CHECKPOINTS);
                        hello_seen = true;
                        if h.configured && h.claude_relay {
                            relaying = true;
                        }
                        if let Some(HeldCredentials { request_id, mut claude, github, github_read, error }) = held_creds.take() {
                            // No request of the agent's waits for it: a token
                            // it can't have just stays here.
                            if let Some(why) = for_agent(relaying, keeps_nothing_out(&ctx), &claude_token, &mut claude) {
                                tracing::info!("{session_id}: {why}");
                            }
                            l.send(HostToAgent::Credentials { request_id, claude, github, github_read, error });
                        }
                        // A host that restarted has no token for it yet.
                        if relaying && !claude_token.known() && !token_wanted {
                            token_wanted = true;
                            token_asked += 1;
                            let _ = events.send(SessionEvent::CredentialRequest {
                                session_id: session_id.clone(),
                                request_id: format!("{RELAY_REQUEST}{token_asked}"),
                                kind: CredentialKind::Claude,
                            });
                        }
                        if !h.configured {
                            match &spec {
                                Some(spec) if spec.resume && !welcomed => configure_when_welcomed = true,
                                Some(spec) => {
                                    let relay = match relay_for(&ctx, spec, agent_relays, &claude_token, &uplink) {
                                        Ok(relay) => relay,
                                        Err(msg) => {
                                            uplink.state(state(SessionStatus::Failed, &msg));
                                            break (SessionStatus::Failed, Some(msg));
                                        }
                                    };
                                    relaying = relay.is_some();
                                    let _ = jobs.send(files::Job::Configure(Box::new(agent_config(&ctx, &sb, spec, acked, cache.clone(), relay))));
                                }
                                None => {
                                    let msg = "The sandbox lost the session's state when the host restarted. Resume the session to continue.".to_owned();
                                    uplink.state(state(SessionStatus::Stopped, &msg));
                                    break (SessionStatus::Stopped, Some(msg));
                                }
                            }
                        }
                        if !agent_settings {
                            for id in refuse_settings(&mut unconfirmed, &mut queued) {
                                uplink.send(older_agent(id));
                            }
                        }
                        if welcomed {
                            l.send(HostToAgent::Replay { after_agent_seq: acked });
                            if said_hello {
                                resend(&unconfirmed, &jobs, l, &mut queued);
                            }
                            for frame in queued.drain(..) {
                                to_agent(l, frame, agent_files, &uplink);
                            }
                            for p in paced_waiting.drain(..) {
                                l.send_paced(p);
                            }
                        }
                        said_hello = true;
                    }
                    AgentToHost::Events { events: evs } => {
                        set_report(report.lock().map(|r| r.status).unwrap_or(SessionStatus::Running), evs.last().map(|e| e.agent_seq));
                        uplink.events(evs);
                    }
                    AgentToHost::Stream { event } => {
                        for event in streaming.apply(&secrets, event) {
                            uplink.send(UplinkUp::Stream { event });
                        }
                    }
                    AgentToHost::State { state: st, quiet } => {
                        set_report(st.status, None);
                        uplink.state(st);
                        if let Some(q) = quiet {
                            quiet_since = if q { quiet_since.or(Some(Instant::now())) } else { None };
                        }
                    }
                    AgentToHost::Checkpointed { id, saved, error } => {
                        match checkpoint.as_mut().filter(|c| c.id == id) {
                            // At work again: the next quiet while counts.
                            Some(_) if error.is_some() && !saved => {
                                tracing::info!("{session_id}: no checkpoint: {}", error.unwrap_or_default());
                                checkpoint = None;
                                quiet_since = None;
                            }
                            Some(c) => c.saved = Some(saved),
                            None => tracing::debug!("{session_id}: an answer to a checkpoint it didn't ask for"),
                        }
                    }
                    AgentToHost::Log { line } => uplink.log(line),
                    AgentToHost::Diff { files } => uplink.diffs(files),
                    AgentToHost::Delivered { delivery_id, ok, error } => {
                        unconfirmed.retain(|d| d.id != delivery_id);
                        uplink.send(UplinkUp::Delivered { delivery_id, ok, error });
                    }
                    AgentToHost::CredentialRequest { request_id, kind } => {
                        let _ = events.send(SessionEvent::CredentialRequest { session_id: session_id.clone(), request_id, kind });
                    }
                    AgentToHost::Publish { request_id, name, data } => {
                        if let Some(error) = busy(in_flight).or_else(|| oversized(&data)) {
                            l.send(HostToAgent::Published { request_id, file: None, error: Some(error) });
                        } else {
                            in_flight += 1;
                            publish(api.clone(), session_id.clone(), request_id, name, data, published_tx.clone());
                        }
                    }
                    AgentToHost::Call { request_id, call: c } => {
                        if let Some(error) = busy(in_flight) {
                            l.send(HostToAgent::Answer { request_id, answer: None, error: Some(error) });
                        } else {
                            in_flight += 1;
                            call(api.clone(), session_id.clone(), request_id, c, answered_tx.clone());
                        }
                    }
                    AgentToHost::SnapshotPart { id, n, data, saved } => {
                        // Only a run that may save one sends a snapshot,
                        // within the size it allows.
                        let max_bytes = snapshot_limit(spec.as_deref());
                        if n == 0 {
                            if let Some(old) = spool.take() {
                                old.discard();
                            }
                            match max_bytes {
                                Some(max) => match crate::snapshots::Spool::start(&ctx.cfg.data_dir(), &session_id, &id, max) {
                                    Ok(s) => spool = Some(s),
                                    Err(e) => tracing::warn!("{session_id}: spooling its snapshot: {e}"),
                                },
                                None => tracing::warn!("{session_id}: its agent sent a snapshot its spec doesn't ask for; ignoring it"),
                            }
                        }
                        if let Some(mut s) = spool.take_if(|s| s.id == id) {
                            match s.add(n, &data) {
                                Err(e) => {
                                    tracing::warn!("{session_id}: its snapshot: {e}");
                                    host_log(&uplink, LogLevel::Warn, format!("The session's snapshot wasn't saved: {e}."));
                                    s.discard();
                                }
                                Ok(()) => {
                                    snapshot_came = true;
                                    // A stop waits while its parts come.
                                    if let Some((destroy, deadline)) = stop {
                                        let most = stop_since.unwrap_or_else(Instant::now) + crate::snapshots::STOP_MOST;
                                        stop = Some((destroy, deadline.max(Instant::now() + crate::snapshots::STOP_PER_PART).min(most)));
                                    }
                                    match saved {
                                        Some(saved) => {
                                            upload = Some(crate::snapshots::upload(api.clone(), session_id.clone(), s, saved, ctx.snapshot_store.clone()));
                                        }
                                        None => spool = Some(s),
                                    }
                                }
                            }
                        }
                    }
                    AgentToHost::SnapshotWanted { id } => {
                        let wanted = spec
                            .as_ref()
                            .and_then(|s| s.snapshot.as_ref())
                            .and_then(|s| s.restore.as_ref())
                            .filter(|r| r.id == id)
                            .cloned();
                        match wanted {
                            Some(r) => crate::snapshots::fetch(api.clone(), session_id.clone(), r, ctx.snapshot_store.clone(), ctx.cfg.data_dir(), snapshot_tx.clone()),
                            None => l.send(HostToAgent::SnapshotMissing {
                                id,
                                why: "this runner's host doesn't know it: it restarted since the session started here".into(),
                            }),
                        }
                    }
                    AgentToHost::Exited { status, reason } => {
                        set_report(status, None);
                        exited = Some((status, reason));
                    }
                    AgentToHost::ClaudeConnection { id } => {
                        // The token the host asked for didn't come: again.
                        if relaying && !claude_token.known() && !token_wanted {
                            token_wanted = true;
                            token_asked += 1;
                            let _ = events.send(SessionEvent::CredentialRequest {
                                session_id: session_id.clone(),
                                request_id: format!("{RELAY_REQUEST}{token_asked}"),
                                kind: CredentialKind::Claude,
                            });
                        }
                        if !relaying {
                            tracing::warn!("{session_id}: fctl-agent asked for a Claude connection, though the host doesn't relay for it");
                        } else if channels.load(Ordering::Relaxed) >= MAX_CLAUDE_CONNECTIONS {
                            if cap_told.is_none_or(|at: Instant| at.elapsed() >= Duration::from_secs(60)) {
                                cap_told = Some(Instant::now());
                                tracing::warn!("{session_id}: Claude has {MAX_CLAUDE_CONNECTIONS} connections open; more wait for one to close");
                            }
                        } else {
                            match ctx.claude_relay() {
                                Ok(relay) => {
                                    // Counted now, so that a burst stops at the cap.
                                    channels.fetch_add(1, Ordering::Relaxed);
                                    tokio::spawn(claude_connection(ctx.clone(), sb.clone(), id, relay, claude_token.clone(), channels.clone()));
                                }
                                Err(e) => tracing::warn!("{session_id}: no relay for Claude's connections: {e:#}"),
                            }
                        }
                    }
                    AgentToHost::Pong => {}
                }
            }
            d = down.recv() => {
                let Some(d) = d else { break (SessionStatus::Failed, Some("uplink task ended".into())) };
                match d {
                    UplinkDown::Welcome { acked_agent_seq, pending } => {
                        acked = acked_agent_seq;
                        welcomed = true;
                        if configure_when_welcomed
                            && let (Some(spec), Some(_)) = (&spec, &link)
                        {
                            configure_when_welcomed = false;
                            let relay = match relay_for(&ctx, spec, agent_relays, &claude_token, &uplink) {
                                Ok(relay) => relay,
                                Err(msg) => {
                                    uplink.state(state(SessionStatus::Failed, &msg));
                                    break (SessionStatus::Failed, Some(msg));
                                }
                            };
                            relaying = relay.is_some();
                            let _ = jobs.send(files::Job::Configure(Box::new(agent_config(&ctx, &sb, spec, acked, cache.clone(), relay))));
                        }
                        if let Some(l) = &link {
                            l.send(HostToAgent::Replay { after_agent_seq: acked });
                        }
                        for p in pending {
                            if let Some(s) = spec.as_mut() {
                                follow_settings(s, &p);
                            }
                            if p.kind.is_settings() && !agent_settings {
                                uplink.send(older_agent(p.id));
                                continue;
                            }
                            remember(&mut unconfirmed, &p);
                            route(p, &jobs, link.as_ref(), &mut queued);
                        }
                    }
                    UplinkDown::Ack { agent_seq } => {
                        acked = acked.max(agent_seq);
                        if let Some(l) = &link {
                            l.send(HostToAgent::Ack { agent_seq });
                        }
                    }
                    UplinkDown::Deliver { delivery } => {
                        if let Some(s) = spec.as_mut() {
                            follow_settings(s, &delivery);
                        }
                        if delivery.kind.is_settings() && !agent_settings {
                            uplink.send(older_agent(delivery.id));
                        } else {
                            remember(&mut unconfirmed, &delivery);
                            route(delivery, &jobs, link.as_ref(), &mut queued);
                        }
                    }
                    UplinkDown::Pong => {}
                }
            }
            Some(r) = ready.recv() => match r {
                files::Ready::File(frame) => match &link {
                    Some(l) => to_agent(l, *frame, agent_files, &uplink),
                    None => queued.push(*frame),
                },
                files::Ready::Failed(att, why) => host_log(
                    &uplink,
                    LogLevel::Warn,
                    format!("Could not fetch {} for the agent: {why}", att.name),
                ),
                // Without an agent the next one's hello configures it again.
                files::Ready::Job(files::Job::Configure(config)) => {
                    if let Some(l) = &link {
                        l.send(HostToAgent::Configure { config });
                    }
                }
                files::Ready::Job(files::Job::Deliver(delivery)) => match &link {
                    Some(l) => to_agent(l, HostToAgent::Deliver { delivery }, agent_files, &uplink),
                    None => queued.push(HostToAgent::Deliver { delivery }),
                },
            },
            Some(p) = snapshot_rx.recv() => match &link {
                Some(l) => l.send_paced(p),
                None => paced_waiting.push(p),
            },
            Some((request_id, result)) = published_rx.recv() => {
                in_flight = in_flight.saturating_sub(1);
                let (file, error) = match result {
                    Ok(file) => (Some(file), None),
                    Err(e) => (None, Some(e)),
                };
                let frame = HostToAgent::Published { request_id, file, error };
                match &link {
                    Some(l) => l.send(frame),
                    None => queued.push(frame),
                }
            }
            Some((request_id, result)) = answered_rx.recv() => {
                in_flight = in_flight.saturating_sub(1);
                let (answer, error) = match result {
                    Ok(answer) => (Some(answer), None),
                    Err(e) => (None, Some(e)),
                };
                let frame = HostToAgent::Answer { request_id, answer, error };
                match &link {
                    Some(l) => l.send(frame),
                    None => queued.push(frame),
                }
            }
            changed = free_disk.changed(), if measuring => {
                if changed.is_err() {
                    measuring = false;
                    continue;
                }
                let free = *free_disk.borrow_and_update();
                // A session that stops wants its sandbox to run, room or not.
                let hold = stop.is_none() && disk::holds(held.is_some(), free, ctx.cfg.min_free_disk_mb());
                if !hold {
                    pause_failed = false;
                }
                match (&held, hold) {
                    (None, true)
                        if ctx.driver.pauses()
                            && stop.is_none()
                            && exited.is_none()
                            && !pause_failed =>
                    {
                        let paused = match ctx.driver.pause(&sb).await {
                            Ok(()) => Ok(()),
                            // Firecracker may have paused it before its
                            // answer failed to come.
                            Err(e) if ctx.driver.paused(&sb).await => {
                                tracing::warn!("pausing {}: {e:#}, but it is paused", sb.name);
                                Ok(())
                            }
                            Err(e) => Err(e),
                        };
                        match paused {
                            Ok(()) => {
                                let p = paused_for(free);
                                tracing::warn!("paused {}: {}", sb.name, p.reason);
                                uplink.send(UplinkUp::AgentLink { unreachable: None, paused: Some(p.clone()), suspended: None });
                                uplink.send(UplinkUp::Notice { notice: paused_notice(&ctx.cfg.name, free) });
                                held = Some(p);
                                // The viewers hear of the pause now, not of the link.
                                reach.told_nothing(Instant::now());
                                // An attach under way waits for the sandbox.
                                if let Some(a) = attaching.take() {
                                    a.abort();
                                    attach_at = Some(Instant::now());
                                }
                            }
                            Err(e) => {
                                pause_failed = true;
                                tracing::warn!("pausing {}: {e:#}", sb.name);
                                host_log(&uplink, LogLevel::Warn, format!("Runner {} is nearly out of disk, but its host couldn't pause this session's sandbox: {e:#}", ctx.cfg.name));
                            }
                        }
                    }
                    (Some(_), false) => {
                        let notice = resumed_notice(&ctx.cfg.name, free, stop.is_some());
                        if resume(&ctx, &sb, &uplink, notice).await {
                            held = None;
                            reach.told_nothing(Instant::now());
                            if let Some(l) = link.as_mut() {
                                l.health.heard(Instant::now());
                            }
                        } else {
                            resume_again_at = Some(Instant::now() + RESUME_AGAIN_AFTER);
                        }
                    }
                    _ => {}
                }
            }
            r = async { match changing.as_mut() { Some(c) => c.await, None => std::future::pending().await } } => {
                changing = None;
                let Some(d) = microvms else { continue };
                let (suspending, result, at) = match r {
                    Ok(r) => r,
                    Err(e) => (suspended.is_none(), Err(anyhow::Error::from(e)), Instant::now()),
                };
                match (suspending, result) {
                    (true, Ok(())) => {
                        let since = crate::expiry::now_ms();
                        let settings = d.settings();
                        let s = SandboxSuspended {
                            since,
                            until: settings.as_ref().map(|st| fctl_domain::microvm::terminate_at(since, st)),
                            microvm: d.microvm_id(&sb.name),
                        };
                        tracing::info!("suspended {}", sb.name);
                        uplink.send(UplinkUp::AgentLink { unreachable: None, paused: None, suspended: Some(s.clone()) });
                        if let Some(st) = &settings {
                            host_log(&uplink, LogLevel::Info, suspended_words(st.suspend_after_secs));
                        }
                        set_suspended(Some(since));
                        reach.told_nothing(Instant::now());
                        suspended = Some(s);
                    }
                    (true, Err(e)) => {
                        tracing::warn!("suspending {}: {e:#}", sb.name);
                        host_log(&uplink, LogLevel::Warn, format!("Its host couldn't suspend its microVM, which runs on: {e:#}"));
                        quiet_since = None;
                        attach_at = Some(Instant::now());
                    }
                    (false, Ok(())) => {
                        let since = suspended.take().map_or(0, |s| crate::expiry::now_ms() - s.since);
                        tracing::info!("resumed {} in {:?}", sb.name, at.elapsed());
                        uplink.send(UplinkUp::AgentLink { unreachable: None, paused: None, suspended: None });
                        host_log(&uplink, LogLevel::Info, resumed_words(at.elapsed(), since));
                        set_suspended(None);
                        reach.told_nothing(Instant::now());
                        quiet_since = None;
                        checkpointed = false;
                        attach_at = Some(Instant::now());
                    }
                    (false, Err(e)) => {
                        // Gone, or it won't resume: what came for the agent
                        // waits for the session's next run, in a new one.
                        tracing::warn!("resuming {}: {e:#}", sb.name);
                        let _ = d.remove(&sb).await;
                        break (
                            SessionStatus::Stopped,
                            Some(fctl_domain::microvm::unresumed_reason(&format!("{e:#}"), checkpointed)),
                        );
                    }
                }
            }
            c = cmds.recv() => match c {
                Some(SessionCmd::LetGo) => {
                    if let Some(d) = microvms
                        && suspended.is_some()
                        && changing.is_none()
                        && checkpointed
                    {
                        tracing::info!("letting {} go to make room", sb.name);
                        let _ = d.remove(&sb).await;
                        break (SessionStatus::Stopped, Some(fctl_domain::microvm::evicted_reason()));
                    }
                }
                // Its microVM suspended with its snapshot saved: it goes, and
                // the session's next run carries on in a new one. One without
                // a snapshot resumes, so that its agent stops as it would.
                Some(SessionCmd::Stop { reason, destroy }) if microvms.is_some() && suspended.is_some() && changing.is_none() && checkpointed => {
                    let _ = (reason, destroy);
                    if let Some(d) = microvms {
                        let _ = d.remove(&sb).await;
                    }
                    let why = match reason {
                        StopReason::User => "Stopped",
                        StopReason::Idle => "Stopped after being idle",
                        StopReason::Deleted => "Stopped because the session was deleted",
                        StopReason::Shutdown => "Stopped because the host is shutting down",
                    };
                    break (SessionStatus::Stopped, Some(why.to_owned()));
                }
                Some(SessionCmd::Stop { reason, destroy }) => {
                    // The agent stops what it does, and the sandbox writes
                    // out its disk, only once it runs: one that stays paused
                    // is resumed again until it does, or until the deadline
                    // stops it, which resumes it first.
                    if held.is_some() {
                        if resume(&ctx, &sb, &uplink, resumed_notice(&ctx.cfg.name, None, true)).await {
                            held = None;
                            resume_again_at = None;
                            reach.told_nothing(Instant::now());
                            if let Some(l) = link.as_mut() {
                                l.health.heard(Instant::now());
                            }
                        } else {
                            resume_again_at = Some(Instant::now() + RESUME_AGAIN_AFTER);
                        }
                    }
                    if stop.is_none() {
                        // Without a link, the agent gets it once the host
                        // attaches again, or its sandbox stops at the
                        // deadline: later for one that saves a snapshot.
                        // A run recovered after a restart, whose spec the
                        // host no longer has, may save one too. The wait
                        // only holds an agent that doesn't end by itself.
                        let wait = if snapshot_limit(spec.as_deref()).is_some() { crate::snapshots::STOP_SAVING } else { Duration::from_secs(60) };
                        stop = Some((destroy, Instant::now() + wait));
                        stop_since = Some(Instant::now());
                        let frame = HostToAgent::Stop { reason, grace_ms: 30_000 };
                        match &link {
                            Some(l) => l.send(frame),
                            None => queued.push(frame),
                        }
                    }
                }
                Some(SessionCmd::Superseded) => superseded = true,
                Some(SessionCmd::Credentials { request_id, mut claude, github, github_read, error }) => {
                    if let Some(c) = &claude {
                        secrets.add(&c.access_token);
                    }
                    let ours = request_id.as_deref().is_some_and(|r| r.starts_with(RELAY_REQUEST));
                    if ours || request_id.as_deref() == Some(RECOVERED_CREDENTIALS) {
                        token_wanted = false;
                    }
                    if !hello_seen && request_id.as_deref() == Some(RECOVERED_CREDENTIALS) {
                        held_creds = Some(HeldCredentials { request_id, claude, github, github_read, error });
                    } else {
                        // The token stays here: the agent gets the stand-in,
                        // or none.
                        let withheld = for_agent(relaying, keeps_nothing_out(&ctx), &claude_token, &mut claude);
                        if ours {
                            // The host asked for itself, after a restart.
                            if let Some(e) = &error {
                                host_log(&uplink, LogLevel::Warn, format!("Claude can't reach the Anthropic API until this runner gets the session's Claude token again: {e}"));
                            }
                        } else if let Some(l) = &link {
                            let error = error.or(withheld);
                            l.send(HostToAgent::Credentials { request_id, claude, github, github_read, error });
                        }
                    }
                }
                None => break (SessionStatus::Stopped, Some("host shutting down".into())),
            },
            _ = tick.tick() => {
                if let Some((_, deadline)) = stop
                    && Instant::now() > deadline {
                        forced = exited.is_none();
                        break exited.clone().unwrap_or((SessionStatus::Stopped, Some("Stopped (forced)".into())));
                    }
                // Its VM stopped answering, and the host stopped it, for
                // this session's commands or another's (`driver::stuck`).
                if ctx.driver.stopped_as_stuck(&sb.name) {
                    tracing::warn!("{session_id} ends: the host stopped {}, whose VM stopped answering", sb.name);
                    break match (exited.clone(), stop) {
                        (Some(done), _) => done,
                        (None, Some(_)) => (SessionStatus::Stopped, Some("Stopped".into())),
                        (None, None) => stuck(),
                    };
                }
                if exited.is_some() && link.is_none()
                    && let Some(done) = exited.clone() {
                        break done;
                    }
                // A sandbox that stayed paused as it was resumed: the disk
                // is looked at again, which resumes it if there is room.
                if resume_again_at.is_some_and(|at| Instant::now() >= at) {
                    resume_again_at = None;
                    free_disk.mark_changed();
                }
                if let Some(d) = microvms {
                    let now = crate::expiry::now_ms();
                    let settings = d.settings();
                    let ends = d.ends_at(&sb.name);
                    let nears_end = ends.is_some_and(|e| e - now <= fctl_domain::microvm::ENDING_MS);
                    // Suspended: it goes once its while is up, or as Lambda's
                    // end for it nears; with its snapshot saved, at once,
                    // otherwise once its agent has stopped and saved one.
                    if let Some(sus) = &suspended {
                        let due = sus.until.is_some_and(|u| now >= u);
                        if changing.is_none() && (due || nears_end) {
                            // Its snapshot: saved, or saved as its agent stops now.
                            let kept = checkpointed || saves_by_spec(spec.as_deref());
                            let why = match (due, &settings) {
                                (true, Some(st)) => fctl_domain::microvm::let_go_reason(st, kept),
                                _ => fctl_domain::microvm::ending_reason(kept),
                            };
                            if checkpointed || !saves_by_spec(spec.as_deref()) {
                                tracing::info!("letting {} go: {why}", sb.name);
                                let _ = d.remove(&sb).await;
                                break (SessionStatus::Stopped, Some(why));
                            }
                            if stop.is_none() {
                                stop = Some((true, Instant::now() + crate::snapshots::STOP_SAVING));
                                stop_since = Some(Instant::now());
                                ending_reason = Some(why);
                                queued.push(HostToAgent::Stop { reason: StopReason::Idle, grace_ms: 30_000 });
                            }
                        }
                        continue;
                    }
                    // Waited with nothing running for the settings' while:
                    // the agent saves the session's snapshot, then the host
                    // suspends the microVM.
                    if let Some(st) = &settings
                        && changing.is_none()
                        && stop.is_none()
                        && exited.is_none()
                        && held.is_none()
                    {
                        let quiet_for = Duration::from_secs(st.suspend_after_secs.into());
                        match &checkpoint {
                            None if agent_checkpoints
                                && welcomed
                                && said_hello
                                && link.is_some()
                                && quiet_since.is_some_and(|t| t.elapsed() >= quiet_for)
                                && unconfirmed.is_empty()
                                && queued.is_empty()
                                && in_flight == 0
                                && spool.is_none()
                                && upload.as_ref().is_none_or(|u| u.is_finished())
                                && acked >= reported_seq() =>
                            {
                                // The upload of a checkpoint that ran out of
                                // time (or whose answer never came), done
                                // since: it holds off no more.
                                if let Some(up) = upload.take() {
                                    match up.await {
                                        Ok(Ok(())) => {}
                                        Ok(Err(e)) => tracing::warn!("{session_id}: its snapshot's upload: {}", e.why),
                                        Err(e) => tracing::warn!("{session_id}: its snapshot's upload: {e}"),
                                    }
                                }
                                let id = fctl_domain::ids::new_id("ckp", now);
                                if let Some(l) = &link {
                                    l.send(HostToAgent::Checkpoint { id: id.clone() });
                                }
                                checkpoint = Some(Checkpoint { id, asked: Instant::now(), saved: None });
                            }
                            Some(c) if c.saved.is_some() && spool.is_none() && upload.as_ref().is_none_or(|u| u.is_finished()) => {
                                let mut saved = c.saved == Some(true);
                                if let Some(up) = upload.take() {
                                    match up.await {
                                        Ok(Ok(())) => {}
                                        Ok(Err(e)) => {
                                            saved = false;
                                            host_log(&uplink, LogLevel::Warn, format!("The session's snapshot wasn't saved as its microVM suspended: {}. Its agent saves one as the session stops", e.why));
                                        }
                                        Err(e) => {
                                            saved = false;
                                            tracing::warn!("{session_id}: its snapshot's upload: {e}");
                                        }
                                    }
                                }
                                checkpoint = None;
                                checkpointed = saved;
                                d.set_checkpointed(&sb.name, saved);
                                // What came meanwhile keeps it running.
                                if quiet_since.is_some() && unconfirmed.is_empty() && queued.is_empty() {
                                    link = None;
                                    if let Some(a) = attaching.take() {
                                        a.abort();
                                    }
                                    let (d, sb) = (d.clone(), sb.clone());
                                    changing = Some(tokio::spawn(async move {
                                        let at = Instant::now();
                                        (true, d.suspend(&sb).await, at)
                                    }));
                                    continue;
                                }
                            }
                            Some(c) if c.asked.elapsed() > Duration::from_secs(5 * 60) => {
                                tracing::warn!("{session_id}: its agent never answered the checkpoint");
                                checkpoint = None;
                                quiet_since = None;
                            }
                            _ => {}
                        }
                    }
                    // At work as Lambda's end for its microVM nears: the
                    // agent stops, saving its work, and a message carries the
                    // session on in a new one.
                    if stop.is_none() && exited.is_none() && changing.is_none() && nears_end {
                        stop = Some((true, Instant::now() + crate::snapshots::STOP_SAVING));
                        stop_since = Some(Instant::now());
                        ending_reason = Some(fctl_domain::microvm::ending_reason(saves_by_spec(spec.as_deref())));
                        let frame = HostToAgent::Stop { reason: StopReason::Shutdown, grace_ms: 30_000 };
                        match &link {
                            Some(l) => l.send(frame),
                            None => queued.push(frame),
                        }
                    }
                }
                // A link that goes quiet is replaced. A paused sandbox's
                // says nothing, and the viewers know why.
                if held.is_some() || suspended.is_some() || changing.is_some() {
                    continue;
                }
                if let Some(l) = link.as_mut() {
                    match l.health.check(Instant::now()) {
                        Check::Fine => {}
                        Check::Ping => l.send(HostToAgent::Ping),
                        Check::Dead(why) => {
                            reach.down(l.health.last_heard(), Instant::now(), why);
                            let wait = retry.stalled();
                            tracing::warn!(
                                "{}: {why}; attaching again in {} s",
                                sb.name,
                                wait.as_secs()
                            );
                            link = None;
                            attach_at = Some(Instant::now() + wait);
                            restart_agent = true;
                        }
                    }
                }
                if let Some(r) = reach.check(Instant::now()) {
                    report_reach(&uplink, r, held.as_ref());
                }
            }
        }
    };
    if let Some(a) = attaching.take() {
        a.abort();
    }

    // Give the uplink a moment to deliver the agent's last events.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    // The snapshot the agent saved is the session's before its run ends,
    // so that a resume elsewhere finds it.
    if let Some(up) = upload.take() {
        let failed = match tokio::time::timeout(crate::snapshots::UPLOAD_LIMIT, up).await {
            Ok(Ok(Ok(()))) => None,
            Ok(Ok(Err(e))) => Some((e.why, e.maybe_kept)),
            Ok(Err(e)) => Some((e.to_string(), false)),
            Err(_) => {
                tracing::warn!("{session_id}: its snapshot's upload ran out of time");
                Some(("its upload ran out of time".into(), false))
            }
        };
        if let Some((why, maybe_kept)) = failed {
            // The control plane may have kept one whose commit got no answer.
            let text = if maybe_kept {
                format!(
                    "The session's snapshot may not have been saved: {why}. If it wasn't, a resume on another runner starts from the task and the branch."
                )
            } else {
                format!(
                    "The session's snapshot wasn't saved: {why}. A resume on another runner starts from the task and the branch."
                )
            };
            uplink.send(UplinkUp::Notice {
                notice: Notice::new(NoticeLevel::Warn, "snapshot_not_saved", text),
            });
        }
    }
    // Cut off by the stop's deadline before any of it came, from an agent
    // that would have saved one.
    if forced && !snapshot_came && saves_by_spec(spec.as_deref()) {
        uplink.send(UplinkUp::Notice {
            notice: Notice::new(
                NoticeLevel::Warn,
                "snapshot_not_saved",
                "The session's snapshot wasn't saved: the run ended before its agent saved one. A resume on another runner starts from the task and the branch.",
            ),
        });
    }
    // Its agent hadn't sent all of it when the run ended.
    if let Some(s) = spool.take() {
        s.discard();
        uplink.send(UplinkUp::Notice {
            notice: Notice::new(
                NoticeLevel::Warn,
                "snapshot_not_saved",
                "The session's snapshot wasn't saved: its agent hadn't sent all of it when the run ended. A resume on another runner starts from the task and the branch.",
            ),
        });
    }
    let destroy = stop.map(|(d, _)| d).unwrap_or(false) || lets_go;
    // Stopped for its microVM: the host's reason is the session's.
    let outcome = match (ending_reason, outcome) {
        (Some(why), (SessionStatus::Stopped, _)) => (SessionStatus::Stopped, Some(why)),
        (_, outcome) => outcome,
    };
    let (stopped, removed) = ctx.driver.finish(&sb, destroy).await;
    if let Err(e) = stopped {
        tracing::warn!("stopping {}: {e:#}", sb.name);
    }
    if let Err(e) = removed {
        tracing::warn!("removing {}: {e:#}", sb.name);
    }
    let (status, reason) = outcome;
    // Drain a late Superseded so the next run's status is not overwritten.
    while let Ok(c) = cmds.try_recv() {
        if matches!(c, SessionCmd::Superseded) {
            superseded = true;
        }
    }
    if !superseded {
        uplink.state(state(status, reason.as_deref().unwrap_or("Stopped")));
    }
    set_report(status, None);
    tokio::time::sleep(Duration::from_millis(500)).await;
    Ran::Ended(status, reason)
}

/// Resumes the sandbox the host held paused, and says so. False while it
/// stays paused: resuming failed, and the host tries again. One that isn't
/// paused after a failure (its VM may have resumed before the answer failed
/// to come, or stopped) is no longer held, and the agent's link says which;
/// only one that resumed is said to have resumed.
async fn resume(ctx: &HostCtx, sb: &Sandbox, uplink: &Uplink, notice: Notice) -> bool {
    let resumed = match ctx.driver.resume(sb).await {
        Ok(()) => {
            tracing::info!("resumed {}", sb.name);
            true
        }
        Err(e) if ctx.driver.paused(sb).await => {
            tracing::warn!("resuming {}: {e:#}; trying again", sb.name);
            return false;
        }
        Err(e) => {
            tracing::warn!("resuming {}: {e:#}, but it isn't paused", sb.name);
            false
        }
    };
    uplink.send(UplinkUp::AgentLink {
        unreachable: None,
        paused: None,
        suspended: None,
    });
    if resumed {
        uplink.send(UplinkUp::Notice { notice });
    }
    true
}

/// How the session's agent reaches the Anthropic API: through this host,
/// which keeps the token, when its owner asked for that
/// ([`ClaudeCredential::stand_in`]); `token` then holds it. An agent that
/// can't is refused, rather than given the token.
fn relay_for(
    ctx: &HostCtx,
    spec: &SessionSpec,
    agent_relays: bool,
    token: &claude_relay::Token,
    uplink: &Uplink,
) -> Result<Option<ClaudeRelay>, String> {
    let cred = &spec.credentials.claude;
    if !cred.stand_in {
        return Ok(None);
    }
    if keeps_nothing_out(ctx) {
        host_log(
            uplink,
            LogLevel::Info,
            format!(
                "Claude gets the Claude token its owner keeps out of sandboxes: {}'s process driver runs it without one",
                ctx.cfg.name
            ),
        );
        return Ok(None);
    }
    if !agent_relays {
        return Err(
            "The fctl-agent in this sandbox is too old to keep the Claude token out of it, as its owner asked in Settings → Claude. Resume the session to start it again.".to_owned(),
        );
    }
    let relay = ctx.claude_relay().map_err(|e| {
        format!(
            "{} couldn't keep the Claude token out of the sandbox, as its owner asked in Settings → Claude: {e:#}",
            ctx.cfg.name
        )
    })?;
    token.set(&cred.access_token);
    Ok(Some(ClaudeRelay {
        ca: relay.authority.pem().to_owned(),
    }))
}

/// Request ids of the host's own requests for a session's Claude token.
const RELAY_REQUEST: &str = "relay-";

/// Credentials that wait for the agent's hello ([`RECOVERED_CREDENTIALS`]).
struct HeldCredentials {
    request_id: Option<String>,
    claude: Option<ClaudeCredential>,
    github: Option<GithubCredential>,
    github_read: Option<GithubCredential>,
    error: Option<String>,
}

/// What the agent gets of a Claude credential, and why it gets none when it
/// doesn't. Where the host relays for the session ([`claude_relay`]), the
/// session's connections get the token and the agent the stand-in. Where the
/// credential's owner keeps it out of sandboxes but the host doesn't relay
/// (the session started before they did, or after a restart its agent says
/// it doesn't relay), the agent gets none: the control plane's flag decides
/// whether a sandbox gets the token, never what the sandbox says. `exempt`:
/// the host gives it all the same ([`keeps_nothing_out`]).
fn for_agent(
    relaying: bool,
    exempt: bool,
    token: &claude_relay::Token,
    claude: &mut Option<ClaudeCredential>,
) -> Option<String> {
    let c = claude.as_mut()?;
    if relaying {
        token.set(&c.access_token);
        c.access_token = CLAUDE_STAND_IN.to_owned();
        return None;
    }
    if c.stand_in && !exempt {
        *claude = None;
        return Some(
            "Its owner keeps their Claude token out of sandboxes, and this sandbox's Claude doesn't reach the Anthropic API through the runner: resume the session to start Claude with a stand-in".into(),
        );
    }
    None
}

/// Whether this host gives Claude its token although its owner keeps it out
/// of sandboxes: the process driver keeps nothing out of the agent's reach,
/// as it runs as the host's user, who can read the host's memory, and
/// fctl-agent's proxy would listen where the machine's other users reach it.
/// Debug builds relay all the same, for `cargo xtask dev`.
fn keeps_nothing_out(ctx: &HostCtx) -> bool {
    matches!(ctx.driver, Driver::Process(_)) && !cfg!(debug_assertions)
}

/// Most of Claude's connections the host relays for one session at a time.
const MAX_CLAUDE_CONNECTIONS: usize = 32;

/// Relays one of Claude's connections to the Anthropic API, `id`: a channel
/// to the sandbox's relay socket, on which the host answers it. `channels`
/// counted it as it was asked for; it goes down as it ends.
async fn claude_connection(
    ctx: Arc<HostCtx>,
    sb: Sandbox,
    id: String,
    relay: Arc<claude_relay::Relay>,
    token: claude_relay::Token,
    channels: Arc<AtomicUsize>,
) {
    let served = async {
        let tls = relay.authority.server()?;
        let AgentIo {
            reader,
            mut writer,
            child,
        } = ctx.driver.attach_to(&sb, Socket::Relay).await?;
        writer.write_all(format!("{id}\n").as_bytes()).await?;
        writer.flush().await?;
        let served = claude_relay::serve(
            tokio::io::join(reader, writer),
            tls,
            token,
            relay.upstream.clone(),
        )
        .await;
        // The exec that carried it goes with it.
        drop(child);
        served
    };
    if let Err(e) = served.await {
        tracing::debug!("Claude's connection {id} in {}: {e:#}", sb.name);
    }
    channels.fetch_sub(1, Ordering::Relaxed);
}

fn agent_config(
    ctx: &HostCtx,
    sb: &Sandbox,
    spec: &SessionSpec,
    first_agent_seq: u64,
    cache: Option<SandboxCache>,
    claude_relay: Option<ClaudeRelay>,
) -> AgentConfig {
    let process = matches!(ctx.driver, Driver::Process(_));
    let sandbox = ctx.driver.enforces_size().then(|| ctx.sandbox_size(spec));
    let mut spec = spec.clone();
    // The agent never gets the token the host keeps.
    if claude_relay.is_some() {
        spec.credentials.claude.access_token = CLAUDE_STAND_IN.to_owned();
    }
    AgentConfig {
        spec,
        workdir: ctx.driver.workdir(sb),
        home: ctx.driver.home(sb),
        claude_bin: if process {
            ctx.cfg.claude_bin.clone()
        } else {
            None
        },
        claude_args: ctx.cfg.claude_args.clone(),
        env: Default::default(),
        push_on_commit: ctx.cfg.push_on_commit,
        first_agent_seq: (first_agent_seq > 0).then_some(first_agent_seq),
        sandbox,
        cache,
        diffs: true,
        claude_relay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run's spec may let its agent save a snapshot of some size; one the
    /// host recovered after a restart has no spec here, and may save as
    /// much as any instance allows.
    #[test]
    fn a_run_saves_snapshots_as_its_spec_allows() -> anyhow::Result<()> {
        let spec = |snapshot: serde_json::Value| -> anyhow::Result<SessionSpec> {
            Ok(serde_json::from_value(serde_json::json!({
                "session_id": "ses_test", "number": 1, "title": "Test",
                "project": {"id": "prj_test", "slug": "w", "name": "W", "default_branch": "main", "settings": {}},
                "branch": "fctl/1-test", "base_branch": "main",
                "author": {"id": "usr_test", "name": "Ada"},
                "claude_session_id": "00000000-0000-0000-0000-000000000000",
                "resume": false, "secrets": {},
                "credentials": {"claude": {"id": "crd_test", "kind": "setup_token", "access_token": "t", "scopes": []}},
                "git_author": {"name": "fctl", "email": "fctl@example.com"}, "co_authors": [],
                "web_url": "https://fctl.test/s/ses_test", "idle_timeout_secs": 600,
                "snapshot": snapshot,
            }))?)
        };
        let saves = spec(serde_json::json!({"key": "a2V5", "save": true, "max_bytes": 1000}))?;
        assert_eq!(snapshot_limit(Some(&saves)), Some(1000));
        let restores = spec(serde_json::json!({"key": "a2V5", "save": false, "max_bytes": 1000}))?;
        assert_eq!(snapshot_limit(Some(&restores)), None);
        assert_eq!(snapshot_limit(Some(&spec(serde_json::Value::Null)?)), None);
        assert_eq!(snapshot_limit(None), Some(2048 * 1024 * 1024));
        // Only a spec that asks for one says a run saves; a recovered run's
        // isn't known.
        assert!(saves_by_spec(Some(&saves)));
        assert!(!saves_by_spec(Some(&restores)));
        assert!(!saves_by_spec(None));
        Ok(())
    }

    /// A review agent's microVM goes as its run ends; any other session's,
    /// and other drivers' sandboxes, are kept for the next run.
    #[test]
    fn only_a_review_agents_suspended_sandbox_goes_as_its_run_ends() -> Result<()> {
        let session = spec("ses_1")?;
        let mut review = spec("ses_2")?;
        review.review = Some(serde_json::from_value(serde_json::json!({
            "repo": { "owner": "acme", "name": "app" }, "number": 7,
            "url": "https://github.com/acme/app/pull/7", "title": "T",
            "head_sha": "abc", "head_ref": "feature", "base_ref": "main",
            "instructions": "Review it.",
        }))?);
        assert!(lets_go(true, Some(&review)));
        assert!(!lets_go(true, Some(&session)));
        assert!(!lets_go(true, None));
        assert!(!lets_go(false, Some(&review)));
        Ok(())
    }

    #[test]
    fn tries_a_file_again_only_while_fctl_agent_waits() {
        let start = Instant::now();
        let deadline = start + RELAY_FILE_WITHIN;
        let second = Duration::from_secs(1);
        // A quick failure is tried again.
        assert!(again_within(deadline, second, start + second));
        // A try that took most of the time leaves too little for another.
        assert!(!again_within(
            deadline,
            Duration::from_secs(3),
            start + Duration::from_secs(95)
        ));
        assert!(!again_within(deadline, second, start + RELAY_FILE_WITHIN));
        // Every try ends before fctl-agent gives up on the call (2 minutes).
        assert!(RELAY_FILE_WITHIN < Duration::from_secs(120));
    }

    fn credential(stand_in: bool) -> Option<ClaudeCredential> {
        Some(ClaudeCredential {
            id: fctl_proto::CredentialId("crd_1".into()),
            kind: fctl_proto::runner::ClaudeCredentialKind::SetupToken,
            access_token: "sk-ant-oat01-the-real-one".into(),
            scopes: vec![],
            expires_at: None,
            subscription_type: None,
            account: None,
            on_runners: false,
            stand_in,
        })
    }

    fn token_of(c: &Option<ClaudeCredential>) -> Option<&str> {
        c.as_ref().map(|c| c.access_token.as_str())
    }

    #[test]
    fn a_sandbox_gets_a_token_its_owner_keeps_out_only_as_the_stand_in() {
        let token = claude_relay::Token::default();
        // The host relays: the agent gets the stand-in, the relay the token.
        let mut c = credential(true);
        assert_eq!(for_agent(true, false, &token, &mut c), None);
        assert_eq!(token_of(&c), Some(CLAUDE_STAND_IN));
        assert!(token.known());
        // It doesn't (the session started before, or the agent says so after
        // a restart): the agent gets none, and hears why.
        let mut c = credential(true);
        let why = for_agent(false, false, &token, &mut c).unwrap_or_default();
        assert!(why.contains("resume the session"), "{why}");
        assert_eq!(c, None);
        // A driver that keeps nothing out gives it all the same, as does a
        // credential whose owner lets sandboxes have it.
        let mut c = credential(true);
        assert_eq!(for_agent(false, true, &token, &mut c), None);
        assert_eq!(token_of(&c), Some("sk-ant-oat01-the-real-one"));
        let mut c = credential(false);
        assert_eq!(for_agent(false, false, &token, &mut c), None);
        assert_eq!(token_of(&c), Some("sk-ant-oat01-the-real-one"));
        assert_eq!(for_agent(false, false, &token, &mut None), None);
    }

    /// A session of a project that sets nothing.
    fn spec(session_id: &str) -> Result<Box<SessionSpec>> {
        Ok(serde_json::from_value(serde_json::json!({
            "session_id": session_id,
            "number": 1,
            "title": "T",
            "project": {
                "id": "prj_1", "slug": "app", "name": "App",
                "repo": { "owner": "acme", "name": "app" },
                "default_branch": "main", "settings": {}
            },
            "branch": "fctl/1", "base_branch": "main",
            "author": { "id": "usr_1", "name": "Ada" },
            "claude_session_id": "00000000-0000-0000-0000-000000000000",
            "resume": false, "secrets": {},
            "credentials": {
                "claude": { "id": "crd_1", "kind": "oauth", "access_token": "a", "scopes": [] },
                "github": { "token": "ghs_w", "expires_at": 1 }
            },
            "git_author": { "name": "bot", "email": "bot@example.com" },
            "co_authors": [], "web_url": "https://fctl.test/s/ses_1", "idle_timeout_secs": 60
        }))?)
    }

    /// Starts a new run of `session_id` and waits for it to end: how, and
    /// why, or why it went back to the control plane.
    async fn run_to_end(ctx: &Arc<HostCtx>, session_id: &str) -> Result<Ran> {
        let (events, mut ended) = mpsc::unbounded_channel();
        let _handle = spawn(ctx.clone(), Start::New(spec(session_id)?), events);
        loop {
            let event = tokio::time::timeout(Duration::from_secs(60), ended.recv()).await?;
            match event.context("the run ended without saying so")? {
                SessionEvent::Ended { status, reason, .. } => {
                    return Ok(Ran::Ended(status, reason));
                }
                SessionEvent::HandedBack {
                    reason, unready, ..
                } => return Ok(Ran::HandedBack { reason, unready }),
                SessionEvent::CredentialRequest { .. } => {}
            }
        }
    }

    /// Why a run went back to the control plane, and whether for the
    /// driver, or how it ended instead.
    fn handed_back(ran: Ran) -> Result<(String, bool)> {
        match ran {
            Ran::HandedBack { reason, unready } => Ok((reason, unready)),
            ended => anyhow::bail!("it didn't go back to the control plane: {ended:?}"),
        }
    }

    #[tokio::test]
    async fn a_session_whose_driver_stopped_being_ready_goes_back_to_the_queue() -> Result<()> {
        use crate::driver::container::Flavor;
        use crate::driver::fake::FakeCli;
        let data = tempfile::tempdir()?;
        let cfg = HostConfig {
            name: "studio".into(),
            driver: "docker".into(),
            // Nothing answers there: the session's uplink tries in vain.
            server: "http://127.0.0.1:9".into(),
            data_dir: Some(data.path().to_owned()),
            ..HostConfig::default()
        };
        let cli = FakeCli::new(&[&cfg.image()], &[])?;
        let ctx = Arc::new(HostCtx::new(
            cfg,
            cli.host_driver(Flavor::Docker),
            "fctl_rt_test".into(),
        ));
        // When the host last probed it, Docker answered; then it stopped.
        *ctx.drivers.lock().unwrap_or_else(PoisonError::into_inner) =
            vec![ctx.driver.probe().await];
        assert_eq!(ctx.driver_problem(), None);
        cli.refuse(
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
        )?;
        let (reason, unready) = handed_back(run_to_end(&ctx, "ses_01DOWN").await?)?;
        assert!(unready);
        assert!(
            reason
                .starts_with("studio's docker driver isn't ready: the Docker daemon isn't running"),
            "{reason}"
        );
        // The next heartbeat says so.
        let why = ctx.driver_problem().unwrap_or_default();
        assert!(why.starts_with("the Docker daemon isn't running"), "{why}");
        // Docker answers again, but the sandbox can't be made for another
        // reason: that session goes back too, not for the driver, and the
        // control plane starts it on another runner, or fails it.
        cli.answer()?;
        cli.fail_runs()?;
        let (reason, unready) = handed_back(run_to_end(&ctx, "ses_01FULL").await?)?;
        assert!(!unready);
        assert!(reason.contains("no room for it"), "{reason}");
        assert_eq!(ctx.driver_problem(), None);
        Ok(())
    }

    #[tokio::test]
    async fn a_session_whose_image_cant_be_pulled_goes_to_another_runner() -> Result<()> {
        use crate::driver::container::Flavor;
        use crate::driver::fake::FakeCli;
        let data = tempfile::tempdir()?;
        let cfg = HostConfig {
            name: "studio".into(),
            driver: "docker".into(),
            // Nothing answers there: the session's uplink tries in vain.
            server: "http://127.0.0.1:9".into(),
            data_dir: Some(data.path().to_owned()),
            ..HostConfig::default()
        };
        // Its image isn't here, and its registry refuses this runner.
        let cli = FakeCli::new(&[], &[])?;
        let ctx = Arc::new(HostCtx::new(
            cfg,
            cli.host_driver(Flavor::Docker),
            "fctl_rt_test".into(),
        ));
        *ctx.drivers.lock().unwrap_or_else(PoisonError::into_inner) =
            vec![ctx.driver.probe().await];
        let (reason, unready) = handed_back(run_to_end(&ctx, "ses_01PULL").await?)?;
        assert!(!unready);
        assert!(
            reason.contains("is not on this host and can't be pulled"),
            "{reason}"
        );
        // Docker itself answers: nothing keeps the runner from other sessions.
        assert_eq!(ctx.driver_problem(), None);
        let calls = cli.calls();
        assert!(!calls.iter().any(|c| c.starts_with("run ")), "{calls:?}");
        Ok(())
    }

    #[tokio::test]
    async fn a_session_whose_sandbox_stopped_answering_ends_saying_why() -> Result<()> {
        use crate::driver::fake::StuckApple;
        let data = tempfile::tempdir()?;
        let agent = data.path().join("fctl-agent");
        std::fs::write(&agent, "")?;
        let cfg = HostConfig {
            name: "studio".into(),
            driver: "apple".into(),
            // Nothing answers there: the session's uplink tries in vain.
            server: "http://127.0.0.1:9".into(),
            data_dir: Some(data.path().to_owned()),
            agent_bin: Some(agent),
            ..HostConfig::default()
        };
        let apple = StuckApple::new(&[], &[])?;
        let ctx = Arc::new(HostCtx::new(
            cfg,
            Driver::Container(apple.driver()),
            "fctl_rt_test".into(),
        ));
        let (events, mut ended) = mpsc::unbounded_channel();
        let _handle = spawn(ctx.clone(), Start::New(spec("ses_01STUCK")?), events);
        // Its sandbox starts, and fctl-agent, which says nothing here: the
        // host attaches again and again, starting it again first.
        let name = sandbox_name("ses_01STUCK");
        let until = Instant::now() + Duration::from_secs(30);
        while !apple.runs(&name).unwrap_or(false) {
            anyhow::ensure!(Instant::now() < until, "{name} never started");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Then its VM stops answering: the next command in it runs out of
        // time, and the host stops it. The session ends, saying why.
        apple.freeze(&name)?;
        let (status, reason) = loop {
            let event = tokio::time::timeout(Duration::from_secs(60), ended.recv()).await?;
            match event.context("the run ended without saying so")? {
                SessionEvent::Ended { status, reason, .. } => break (status, reason),
                SessionEvent::HandedBack { reason, .. } => {
                    anyhow::bail!("it went back to the control plane: {reason}")
                }
                SessionEvent::CredentialRequest { .. } => {}
            }
        };
        assert_eq!(status, SessionStatus::Failed);
        assert_eq!(reason, Some(stopped_stuck("studio")));
        assert_eq!(
            stopped_stuck("studio"),
            "This session's sandbox stopped answering, so runner studio's host stopped it: with Apple's `container`, one sandbox that doesn't answer holds up every other on the runner. Resume the session to start it again, with its files."
        );
        assert!(!apple.runs(&name)?);
        Ok(())
    }

    #[tokio::test]
    async fn a_session_whose_sandboxes_lost_the_network_waits_for_it() -> Result<()> {
        use crate::driver::fake::StuckApple;
        let data = tempfile::tempdir()?;
        let agent = data.path().join("fctl-agent");
        std::fs::write(&agent, "")?;
        let cfg = HostConfig {
            name: "studio".into(),
            driver: "apple".into(),
            // Nothing answers there: the session's uplink tries in vain.
            server: "http://127.0.0.1:9".into(),
            data_dir: Some(data.path().to_owned()),
            agent_bin: Some(agent),
            ..HostConfig::default()
        };
        // This Mac reaches what sandboxes should, which answers here.
        let github = std::net::TcpListener::bind("127.0.0.1:0")?;
        let at = github.local_addr()?.to_string();
        let apple = StuckApple::new(&[], &[])?;
        apple.lose_network()?;
        let ctx = Arc::new(HostCtx::new(
            cfg,
            Driver::Container(apple.networked(
                &at,
                Duration::ZERO,
                crate::driver::network::RESTART_EVERY,
            )),
            "fctl_rt_test".into(),
        ));
        // Its sandbox doesn't reach it, nor does a fresh one, and restarting
        // Apple's `container` doesn't bring their network back: the session
        // goes back to the queue rather than fail, before fctl-agent starts.
        let (reason, unready) = handed_back(run_to_end(&ctx, "ses_01OFFLINE").await?)?;
        assert!(unready);
        assert!(
            reason.starts_with(
                "studio's apple driver isn't ready: its sandboxes don't reach 127.0.0.1, though this Mac does"
            ),
            "{reason}"
        );
        let calls = apple.calls()?;
        assert_eq!(
            calls.iter().filter(|c| c.as_str() == "system stop").count(),
            1
        );
        assert!(!calls.iter().any(|c| c.contains(" serve ")), "{calls:?}");
        // The next session that comes meanwhile goes back too, without
        // another restart, and its sandbox stops, for another runner may
        // start it.
        let (_, unready) = handed_back(run_to_end(&ctx, "ses_01OFFLINE2").await?)?;
        assert!(unready);
        let calls = apple.calls()?;
        assert_eq!(
            calls.iter().filter(|c| c.as_str() == "system stop").count(),
            1
        );
        let name = sandbox_name("ses_01OFFLINE2");
        assert!(calls.contains(&format!("stop -t 20 {name}")), "{calls:?}");
        assert!(!apple.runs(&name)?);
        // The next heartbeat says so, until the network comes back.
        assert!(ctx.driver_problem().is_some());
        apple.mend_network()?;
        assert_eq!(ctx.recheck_driver().await, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_vm_the_host_leaves_keeps_its_runner_from_taking_sessions() -> Result<()> {
        use crate::driver::fake::StuckApple;
        let data = tempfile::tempdir()?;
        let cfg = HostConfig {
            name: "studio".into(),
            driver: "apple".into(),
            server: "http://127.0.0.1:9".into(),
            data_dir: Some(data.path().to_owned()),
            ..HostConfig::default()
        };
        let (theirs, ours) = ("stuck-g1-dev", "fctl-ses-stuck-g2");
        let apple = StuckApple::new(&[theirs, ours], &[theirs])?;
        apple.held_by(theirs)?;
        let ctx = HostCtx::new(
            cfg,
            Driver::Container(apple.driver()),
            "fctl_rt_test".into(),
        );
        // A command in a sandbox of the host's waits on it, and runs out of
        // time: the host finds it stuck, and leaves it to its owner.
        assert!(
            ctx.driver
                .exec(&ctx.driver.handle(ours), "true")
                .await
                .is_err()
        );
        // The driver isn't ready meanwhile, as the runner's next heartbeat
        // says, whichever way the host probes it: fresh drivers for the
        // runner's hello, which know nothing of it…
        ctx.refresh_facts().await;
        let held = ctx.driver_problem().unwrap_or_default();
        assert!(
            held.starts_with(&format!(
                "{theirs}'s VM does not answer, which holds up every sandbox of Apple's `container`"
            )),
            "{held}"
        );
        // …or the one it uses.
        assert_eq!(ctx.recheck_driver().await.as_deref(), Some(held.as_str()));
        // Its owner stops it: the host looks again, and nothing holds the
        // driver up.
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(apple.helper(theirs)?),
            nix::sys::signal::Signal::SIGKILL,
        )?;
        let until = Instant::now() + Duration::from_secs(10);
        while apple.runs(theirs)? && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(ctx.recheck_driver().await, None);
        ctx.refresh_facts().await;
        assert!(
            !ctx.driver_problem()
                .unwrap_or_default()
                .contains("does not answer")
        );
        Ok(())
    }

    fn delivery(id: &str, kind: DeliveryKind) -> Delivery {
        Delivery {
            id: DeliveryId(id.into()),
            kind,
        }
    }

    fn settings(id: &str) -> Delivery {
        delivery(
            id,
            DeliveryKind::Settings {
                model: None,
                effort: Some("medium".into()),
                by: None,
            },
        )
    }

    #[tokio::test]
    async fn a_session_that_fails_for_a_full_disk_says_so() -> Result<()> {
        use crate::driver::container::Flavor;
        use crate::driver::fake::FakeCli;
        const IMAGE: &str = "ghcr.io/hyperstructure/sandbox:0.3.0";
        let spec = SandboxSpec {
            name: "fctl-ses-1".into(),
            image: IMAGE.into(),
            fallback_image: None,
            cpus: 2,
            memory_mb: 2048,
            cache: None,
        };
        let cli = FakeCli::new(&[IMAGE], &[])?;
        cli.full_disk()?;
        let Err(e) = cli.ensure(Flavor::Docker, &spec).await else {
            panic!("the sandbox was made on a full disk");
        };
        let said = failure("now", &e);
        assert!(
            said.starts_with("Runner now ran out of disk: starting fctl-ses-1: "),
            "{said}"
        );
        assert!(said.ends_with("no space left on device."), "{said}");
        // Other failures say only what went wrong.
        let other = FakeCli::new(&[IMAGE], &[])?;
        other.fail_runs()?;
        let Err(e) = other.ensure(Flavor::Docker, &spec).await else {
            panic!("the sandbox was made");
        };
        assert_eq!(failure("now", &e), format!("{e:#}"));
        Ok(())
    }

    #[test]
    fn the_transcript_says_why_the_sandbox_pauses_and_the_agent_starts_again() {
        let paused = paused_notice("now", Some(800));
        assert_eq!(
            (paused.level, paused.code.as_str()),
            (NoticeLevel::Warn, "sandbox_paused")
        );
        assert_eq!(
            paused.message,
            "Runner now is nearly out of disk, with 800 MiB free, so its host paused this session's sandbox, where what the agent writes would be lost. The sandbox keeps what it holds, and the agent carries on where it was once there is room."
        );
        assert_eq!(paused_for(None).reason, "it is nearly out of disk");
        assert_eq!(
            resumed_notice("now", Some(5 * 1024), false).message,
            "Runner now has room on its disk again, with 5 GiB free, so its host resumed this session's sandbox."
        );
        assert_eq!(
            resumed_notice("now", None, true).message,
            "Runner now resumed this session's sandbox to stop it."
        );
        let floor = Some(20 * 1024);
        // With room, a restart is no news here.
        assert_eq!(restart_notice("now", Some(30 * 1024), floor), None);
        assert_eq!(restart_notice("now", None, floor), None);
        let low = restart_notice("now", Some(12_595), floor).map(|n| n.message);
        assert_eq!(
            low.as_deref(),
            Some(
                "fctl-agent stopped answering in the sandbox while runner now is low on disk, with 12.3 GiB free, below the 20 GiB its host keeps free. Its host is starting it again."
            )
        );
        let out = restart_notice("now", Some(300), floor).map(|n| n.message);
        assert_eq!(
            out.as_deref(),
            Some(
                "fctl-agent stopped answering in the sandbox, perhaps because runner now is nearly out of disk, with 300 MiB free. Its host is starting it again."
            )
        );
        let full = anyhow::Error::from(std::io::Error::from_raw_os_error(28))
            .context("copying fctl-agent into the sandbox");
        assert_eq!(
            start_failed_notice("now", &full).message,
            "Its host couldn't start fctl-agent in the sandbox again: runner now ran out of disk (copying fctl-agent into the sandbox: No space left on device (os error 28)). It tries again."
        );
    }

    #[test]
    fn an_older_agent_gets_no_change_of_settings() {
        let interrupt = delivery("dlv_1", DeliveryKind::Interrupt { by: None });
        let mut unconfirmed = vec![interrupt.clone(), settings("dlv_2")];
        let mut queued = vec![
            HostToAgent::Deliver {
                delivery: settings("dlv_2"),
            },
            HostToAgent::Deliver {
                delivery: settings("dlv_3"),
            },
            HostToAgent::Deliver {
                delivery: interrupt.clone(),
            },
        ];
        let refused = refuse_settings(&mut unconfirmed, &mut queued);
        assert_eq!(
            refused,
            vec![DeliveryId("dlv_2".into()), DeliveryId("dlv_3".into())]
        );
        assert_eq!(unconfirmed, vec![interrupt.clone()]);
        assert_eq!(
            queued,
            vec![HostToAgent::Deliver {
                delivery: interrupt
            }]
        );
        let UplinkUp::Delivered { ok, error, .. } = older_agent(DeliveryId("dlv_2".into())) else {
            panic!("expected a delivery's outcome");
        };
        assert!(!ok);
        assert!(error.is_some_and(|e| e.contains("older fctl")));
    }
}
