//! The host daemon: the control connection to FleetObject and every session.
//!
//! Sessions outlive the control connection (each has its own uplink) and
//! outlive the daemon itself: agents keep running in their sandboxes, and a
//! restarted daemon finds and re-attaches to them.
//!
//! The control connection never waits on a driver. The hello reports what
//! the drivers said when last probed, and sweeping or cleaning up sandboxes
//! and measuring the disk run in tasks of their own (`Chore`), so
//! heartbeats and pongs keep flowing while a runtime hangs.
//!
//! A host that updates itself follows the version the control plane says
//! it runs in its welcome (`crate::update`), and restarts on the new fctl
//! once no session is being started or stopped here.
//!
//! A machine that retires once idle (`retire_idle_minutes`) drains, runs
//! its `retire_command` and leaves (`crate::retire`); one in a Kubernetes
//! pod keeps its pod's deletion cost at its number of sessions
//! (`crate::kube`).

use crate::caches;
use crate::claude_token;
use crate::config::HostConfig;
use crate::driver::{DiskSpot, Driver, SandboxInfo, sandbox_name, session_of, timed_out};
use crate::expiry::{self, Why};
use crate::kube;
use crate::login::{self, LoginCmd};
use crate::refresh;
use crate::retire;
use crate::session::{self, HostCtx, SessionCmd, SessionEvent, SessionHandle, Start};
use crate::sysinfo;
use crate::update;
use anyhow::Result;
use fctl_client::ws;
use fctl_domain::disk;
use fctl_domain::image::ImageWant;
use fctl_domain::size::{self, Want};
use fctl_domain::updates::Version;
use fctl_proto::runner::{
    ClaudeLoginUpdate, DriverInfo, FleetToHost, HostHeartbeat, HostHello, HostSessionReport,
    HostToFleet, SessionSpec, StopReason,
};
use fctl_proto::session::SessionStatus;
use fctl_proto::{LoginJobId, PROTOCOL_VERSION, SessionId};
use futures::StreamExt;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct Daemon {
    ctx: Arc<HostCtx>,
    sessions: HashMap<SessionId, SessionHandle>,
    /// request id → session waiting for a credential.
    pending_creds: HashMap<String, (SessionId, String)>,
    logins: HashMap<LoginJobId, mpsc::UnboundedSender<LoginCmd>>,
    events_tx: mpsc::UnboundedSender<SessionEvent>,
    events_rx: mpsc::UnboundedReceiver<SessionEvent>,
    login_tx: mpsc::UnboundedSender<HostToFleet>,
    login_rx: mpsc::UnboundedReceiver<HostToFleet>,
    chores_tx: mpsc::UnboundedSender<Chore>,
    chores_rx: mpsc::UnboundedReceiver<Chore>,
    /// Messages waiting for the control connection.
    outbox: VecDeque<HostToFleet>,
    /// Starts that wait for the previous run of the same session to finish,
    /// or for a chore on its sandbox.
    pending_starts: HashMap<SessionId, Box<SessionSpec>>,
    /// Sessions asked to let their suspended microVM go, to make room for
    /// another, with when the suspension they were asked in began: each is
    /// asked once a suspension, and the next start picks another. An ask
    /// ends with the session's run, or as it resumes (one that resumes as
    /// it is asked declines).
    letting_go: HashMap<SessionId, i64>,
    next_request: u64,
    /// When to remove expired stopped sandboxes (see `expiry`).
    sweep: tokio::time::Interval,
    /// Whether a sweep is under way.
    sweeping: bool,
    /// What the sweep removes, measures or empties next, one at a time,
    /// and why.
    removals: VecDeque<Removal>,
    /// Whether the sweep under way removed a sandbox.
    removed_some: bool,
    /// Whether a stopped sandbox or package caches may be left to remove:
    /// false from when a sweep plans until a session stops here, or the
    /// sweep leaves some for lack of need.
    removable: bool,
    /// Projects whose package caches a chore measures or empties: their
    /// sessions wait to start.
    clearing: HashSet<String>,
    /// Free disk (MiB) where sandboxes are, as last measured.
    disk_free_mb: Option<u64>,
    /// Sandboxes that chores stop or remove, with how many hold each.
    /// Sessions that start in one wait for it.
    busy: HashMap<String, u32>,
    /// How this host updates itself, when it does (`auto_update`).
    updates: Option<Updates>,
    /// A release downloaded to update to, which the host installs once no
    /// session is being started or stopped here.
    ready: Option<Ready>,
    /// What the update waits for, as the log last said.
    update_waits_for: Option<String>,
    /// How often an update that waits looks again.
    update_check: tokio::time::Interval,
    /// Why this host doesn't update itself, when it doesn't.
    manual: Option<String>,
    /// The newer version the control plane runs, as the log last said, for
    /// a host that doesn't update itself.
    said_behind: Option<Version>,
    /// The control plane's last welcome said the runner waits for an admin
    /// of its workspace to approve it.
    waiting_for_approval: bool,
    /// What keeps a Mac from sleeping while the host runs (`caffeinate`).
    awake: Option<std::process::Child>,
    /// The drivers as the control plane last heard of them, in the hello
    /// or a heartbeat since: a heartbeat says them again once they change.
    drivers_said: Vec<DriverInfo>,
    /// The capacity and microVMs the control plane last heard of.
    capacity_said: u32,
    microvms_said: u64,
    /// Since when nothing has run here, for a machine that retires once
    /// idle (`retire_idle_minutes`).
    idle: retire::Idle,
    /// Where a retirement under way is.
    retiring: Option<Retiring>,
    /// A retirement that stopped short drained the runner, which takes
    /// sessions again once the control plane hears so: until then, every
    /// heartbeat asks again. `undraining`: an ask is under way.
    owe_undrain: bool,
    undraining: bool,
    /// The Kubernetes pod this host runs in, whose deletion cost it keeps
    /// at its number of sessions: `None` outside one, with
    /// `pod_deletion_cost` off, and once the cluster refused.
    pod: Option<Arc<kube::Pod>>,
    /// The deletion cost it last set, whether it is setting one now, and,
    /// after a failure, when it tries again.
    pod_cost: Option<usize>,
    pod_setting: bool,
    pod_retry_at: Option<tokio::time::Instant>,
    /// A stop signal waits: from when the retire command runs until the
    /// runner has left and the machine is marked retired, as
    /// `systemctl poweroff` sends one as soon as it is under way.
    hold_stop: Arc<std::sync::atomic::AtomicBool>,
}

/// Where a retirement is (`crate::retire`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retiring {
    /// The runner drains: nothing more comes.
    Draining,
    /// The retire command runs, with what was drained.
    Running(retire::Drained),
}

/// A host that updates itself: where its fctl is, and the newer version
/// the control plane runs, which `update::follow` follows.
struct Updates {
    install: update::Install,
    to: watch::Sender<Option<Version>>,
    /// Whether `update::follow` runs.
    following: bool,
}

/// A release downloaded to update to.
struct Ready {
    release: update::Release,
    restart: update::Restart,
}

/// What the sweep removes, measures or empties.
enum Removal {
    Sandbox(String, Why),
    /// A project's package caches.
    Cache(String, caches::Why),
}

/// What a chore did with a project's package caches.
enum CacheDone {
    /// Measured them: they take this many MiB, no more than they may.
    Measured(u64),
    /// Emptied them, or removed them when `gone`, having found that they
    /// take this many MiB, when it measured them.
    Cleared { gone: bool, size_mb: Option<u64> },
}

/// What background work on sandboxes that no session runs in reports.
enum Chore {
    /// The sweep listed this host's sandboxes, and the projects whose
    /// package caches are here; and the disk's free MiB, when it measured
    /// it again after letting saved states go.
    Listed(Result<Vec<SandboxInfo>>, Vec<String>, Option<u64>),
    /// The sweep removed a sandbox, or failed to, and measured the disk
    /// again.
    Removed {
        name: String,
        why: Why,
        result: Result<()>,
        free_mb: Option<u64>,
    },
    /// The sweep measured or emptied a project's package caches, or failed
    /// to, and measured the disk again.
    Cache {
        project: String,
        why: caches::Why,
        result: Result<CacheDone>,
        free_mb: Option<u64>,
    },
    /// A sandbox the control plane asked to stop is stopped (and removed,
    /// when it asked for that).
    Stopped { name: String, ended: HostToFleet },
    /// The free disk (MiB) where sandboxes are, as measured now.
    Disk(Option<u64>),
    /// The release of the newer version the control plane runs is here,
    /// checked.
    Downloaded(Box<Ready>),
    /// The driver this host uses became ready, or stopped being: the
    /// control plane hears it at once (`serve`).
    Drivers,
    /// The runner drained for this machine to retire: what was drained,
    /// and how many sessions the control plane says it runs; or why not,
    /// with what was to be drained when the runner was known by then (the
    /// drain may have happened all the same).
    RetireDrained(Result<(retire::Drained, usize), (String, Option<retire::Drained>)>),
    /// The retire command ran: what it printed, or why it failed.
    RetireRan {
        result: Result<String, String>,
        drained: retire::Drained,
    },
    /// The runner takes sessions again after a retirement that stopped
    /// short, or the control plane didn't hear it.
    Undrained(Result<(), String>),
    /// The pod's deletion cost was set to this, or setting it failed, and
    /// whether it will fail every time.
    PodCost(usize, Result<(), (String, bool)>),
    /// The runner has left and the machine is marked retired: a stop
    /// signal that waited ends the host now.
    Left,
}

const SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);
/// How often the host probes its drivers and measures what sandboxes run on,
/// and the disk inside the Docker VM, where measuring starts a container.
const FACTS_EVERY: Duration = Duration::from_secs(5 * 60);
/// How often the host measures its free disk elsewhere.
const DISK_EVERY: Duration = Duration::from_secs(30);
/// How often below its floor: its sessions may fill the rest within
/// [`DISK_EVERY`].
const DISK_LOW_EVERY: Duration = Duration::from_secs(5);
const HEARTBEAT_EVERY: Duration = Duration::from_secs(15);
/// How often a host of microVMs looks for news of them between heartbeats.
const MICROVMS_EVERY: Duration = Duration::from_secs(2);
/// How often the host probes its drivers while the one it uses isn't ready.
const NOT_READY_EVERY: Duration = Duration::from_secs(30);
/// How often the host probes the driver it uses alone while it is ready,
/// between two probes of them all: a Docker that stops shows within a
/// minute.
const DRIVER_EVERY: Duration = Duration::from_secs(60);
/// How often an update that waits for a quiet moment looks again.
const UPDATE_CHECK_EVERY: Duration = Duration::from_secs(5);

impl Daemon {
    pub async fn new(cfg: HostConfig, token: String) -> Result<Self> {
        let data = cfg.data_dir();
        std::fs::create_dir_all(&data)?;
        // What image builds left behind when the host last stopped, and
        // snapshots it was handed and never uploaded.
        let _ = std::fs::remove_dir_all(data.join("builds"));
        let _ = std::fs::remove_dir_all(data.join("snapshots"));
        let driver = Driver::select(&cfg.driver, &cfg).await?;
        // A bucket it can't read the URL of stops it: snapshots meant for it
        // never go to the control plane by mistake.
        let store = crate::s3::Store::open(&cfg.snapshots).await?.map(Arc::new);
        if let Some(s) = &store {
            tracing::info!("keeping sessions' snapshots in {}", s.bucket.url());
        }
        let mut ctx = HostCtx::new(cfg, driver, token);
        ctx.snapshot_store = store;
        let ctx = Arc::new(ctx);
        ctx.refresh_facts().await;
        tracing::info!(
            "fctl host {VERSION} on {} using the {} driver, capacity {}, sandboxes {}",
            ctx.cfg.name,
            ctx.driver.name(),
            ctx.cfg.capacity,
            size::limits(&ctx.sandbox_limits())
        );
        if let Some(why) = ctx.driver_problem() {
            tracing::warn!(
                "the {} driver isn't ready: {why}; it takes no sessions until it is",
                ctx.driver.name()
            );
        }
        if let Some(floor) = ctx.cfg.min_free_disk_mb() {
            tracing::info!(
                "keeping {} of disk free at {} (min_free_disk_gb)",
                size::memory(floor),
                ctx.disk_spot()
            );
        }
        if let (Some(max), Some(_)) = (
            ctx.cfg.max_cache_mb(),
            ctx.driver.cache_spot("prj_0", &data),
        ) {
            let unused = match ctx.cfg.keep_caches_days {
                0 => "however long they go unused".to_owned(),
                days => format!("until {days} days after a session last started with them"),
            };
            tracing::info!(
                "keeping up to {} of package caches for each project that shares them, {unused} (max_cache_gb, keep_caches_days)",
                size::memory(max)
            );
        }
        let (updates, manual) = match updates_itself(&ctx.cfg) {
            Ok(install) => {
                tracing::info!(
                    "updating fctl in {} to the version the control plane runs, from {} (auto_update in host.toml)",
                    install.dir().display(),
                    update::base(&ctx.cfg.download_base)
                );
                let updates = Updates {
                    install,
                    to: watch::channel(None).0,
                    following: false,
                };
                (Some(updates), None)
            }
            Err(why) => {
                tracing::info!("not updating fctl by itself: {why}");
                (None, Some(why))
            }
        };
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (login_tx, login_rx) = mpsc::unbounded_channel();
        let (chores_tx, chores_rx) = mpsc::unbounded_channel();
        let mut update_check = tokio::time::interval(UPDATE_CHECK_EVERY);
        update_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        if ctx.cfg.retire_after().is_some() {
            tracing::info!(
                "retiring this machine once its runner has run nothing for {}{} (retire_idle_minutes in host.toml)",
                fctl_domain::enrollment::minutes(ctx.cfg.retire_idle_minutes),
                match &ctx.cfg.retire_command {
                    Some(c) => format!(", with `{c}`"),
                    None => String::new(),
                }
            );
        }
        let pod = ctx
            .cfg
            .kubernetes
            .pod_deletion_cost
            .then(kube::Pod::here)
            .flatten()
            .map(Arc::new);
        if let Some(pod) = &pod {
            tracing::info!(
                "in pod {}: keeping its {} at the number of sessions here",
                pod.name(),
                kube::DELETION_COST
            );
        }
        // A retirement a restart cut short: the runner takes sessions again,
        // unless someone else had drained it.
        let marker = retire::marker(&ctx.cfg.data_dir());
        let owe_undrain = match retire::marked(&marker) {
            Some(d) if !d.before => {
                tracing::info!(
                    "a retirement stopped short as the host restarted: the runner takes sessions again"
                );
                true
            }
            Some(_) => {
                retire::unmark(&marker);
                false
            }
            None => false,
        };
        Ok(Self {
            ctx,
            sessions: HashMap::new(),
            pending_creds: HashMap::new(),
            logins: HashMap::new(),
            events_tx,
            events_rx,
            login_tx,
            login_rx,
            chores_tx,
            chores_rx,
            outbox: VecDeque::new(),
            pending_starts: HashMap::new(),
            letting_go: HashMap::new(),
            next_request: 0,
            sweep: tokio::time::interval_at(tokio::time::Instant::now() + SWEEP_EVERY, SWEEP_EVERY),
            sweeping: false,
            removals: VecDeque::new(),
            removed_some: false,
            removable: true,
            clearing: HashSet::new(),
            disk_free_mb: None,
            busy: HashMap::new(),
            updates,
            ready: None,
            update_waits_for: None,
            update_check,
            manual,
            said_behind: None,
            waiting_for_approval: false,
            awake: None,
            drivers_said: Vec::new(),
            capacity_said: 0,
            microvms_said: 0,
            idle: retire::Idle::default(),
            retiring: None,
            owe_undrain,
            undraining: false,
            pod,
            pod_cost: None,
            pod_setting: false,
            pod_retry_at: None,
            hold_stop: Arc::default(),
        })
    }

    /// Pulls the host's sandbox image in the background, now and every
    /// [`refresh::REFRESH_EVERY`]: when it isn't here yet, so that the first
    /// session after an upgrade doesn't wait for it, and on the default
    /// image again, so that new sessions start from its newest build. Then
    /// it removes the images sessions no longer start from.
    fn refresh_image(&self) {
        if !self.ctx.driver.uses_images() {
            return;
        }
        let ctx = self.ctx.clone();
        tokio::spawn(async move {
            let mut every = tokio::time::interval(refresh::REFRESH_EVERY);
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                every.tick().await;
                refresh::refresh(&ctx.driver, &ctx.cfg).await;
                clean_up_images(&ctx).await;
            }
        });
    }

    /// Re-attaches to sandboxes that survived a restart. False when the
    /// runtime doesn't answer: the hello must not tell the control plane
    /// that sessions are gone (it would stop them) when they may still run.
    async fn recover(&mut self) -> bool {
        let listed = self.ctx.driver.list().await;
        if timed_out(&listed) {
            return false;
        }
        match listed {
            Ok(list) => {
                for sb in list.into_iter().filter(|s| s.running) {
                    // A builder that ran when the host stopped builds nothing
                    // now: it stops, keeping its cache.
                    if crate::driver::is_builder(&sb.name) {
                        tracing::info!("stopping {}, which built for no one", sb.name);
                        if let Err(e) = self
                            .ctx
                            .driver
                            .stop(&self.ctx.driver.handle(&sb.name))
                            .await
                        {
                            tracing::warn!("stopping {}: {e:#}", sb.name);
                        }
                        continue;
                    }
                    if let Some(id) = session_of(&sb.name).map(SessionId) {
                        tracing::info!("recovering {id} from {}", sb.name);
                        let h = session::spawn(
                            self.ctx.clone(),
                            Start::Recover(id.clone()),
                            self.events_tx.clone(),
                        );
                        self.sessions.insert(id, h);
                    }
                }
            }
            Err(e) => tracing::warn!("listing sandboxes: {e:#}"),
        }
        true
    }

    /// Starts removing session sandboxes that have been stopped for longer
    /// than `keep_stopped_hours` (0 keeps them) and package caches unused
    /// for longer than `keep_caches_days`, emptying caches past
    /// `max_cache_gb`, and while the disk is low emptying the other caches
    /// and removing the other stopped sandboxes, unless a sweep is under
    /// way.
    fn start_sweep(&mut self) {
        if self.sweeping {
            return;
        }
        self.sweeping = true;
        let (ctx, chores) = (self.ctx.clone(), self.chores_tx.clone());
        // While the disk is low, the VMs' saved states go first: their
        // sandboxes boot again from their disks, and lose no more. A host
        // that keeps none (`snapshots = false`) lets go of those it kept.
        let low = self.low_on_disk();
        let keeps_states = self.ctx.cfg.firecracker.snapshots;
        let in_use: HashSet<String> = self
            .sessions
            .keys()
            .chain(self.pending_starts.keys())
            .map(|id| sandbox_name(id.as_str()))
            .collect();
        tokio::spawn(async move {
            // What that freed counts before any sandbox goes for room.
            let mut measured = None;
            if low || !keeps_states {
                let freed = ctx.driver.drop_saved_states(&in_use).await;
                if freed > 0 {
                    if low {
                        tracing::info!(
                            "let go of the saved states of stopped sandboxes for room on the disk: {freed} MiB"
                        );
                    } else {
                        tracing::info!(
                            "let go of the saved states of stopped sandboxes, which snapshots = false keeps none of: {freed} MiB"
                        );
                    }
                    measured = ctx.disk_free_mb().await;
                }
            }
            let listed = ctx.driver.list().await;
            let caches = match &listed {
                Ok(_) => ctx
                    .driver
                    .caches(&ctx.cfg.data_dir())
                    .await
                    .unwrap_or_else(|e| {
                        tracing::warn!("listing the package caches: {e:#}");
                        Vec::new()
                    }),
                Err(_) => Vec::new(),
            };
            let _ = chores.send(Chore::Listed(listed, caches, measured));
        });
    }

    /// Plans what the sweep removes (see `expiry` and `caches`), and starts
    /// removing it. Package caches go first: emptied, they cost the next
    /// session downloads, where a removed sandbox costs Claude's
    /// conversation.
    fn sweep_listed(&mut self, list: Vec<SandboxInfo>, here: Vec<String>) {
        let hours = self.ctx.cfg.keep_stopped_hours;
        let in_use: HashSet<String> = self
            .sessions
            .keys()
            .chain(self.pending_starts.keys())
            .map(|id| sandbox_name(id.as_str()))
            .collect();
        let data = self.ctx.cfg.data_dir();
        let path = expiry::path(&data);
        let now = expiry::now_ms();
        let keep_ms = (hours > 0).then(|| i64::from(hours) * 3_600_000);
        let plan = {
            let _writing = expiry::writing();
            let plan = expiry::plan(&expiry::load(&path), &list, &in_use, now, keep_ms);
            if let Err(e) = expiry::save(&path, &plan.stopped) {
                tracing::warn!("saving {}: {e:#}", path.display());
            }
            plan
        };
        // A host that keeps no caches now removes those it kept.
        let keep_caches_ms = match self.ctx.cfg.max_cache_mb() {
            Some(_) => self.ctx.cfg.keep_caches_ms(),
            None => Some(0),
        };
        let cache_path = caches::path(&data);
        let cached = caches::plan(
            &caches::load(&cache_path),
            &here,
            &list,
            &in_use,
            now,
            keep_caches_ms,
        );
        if let Err(e) = caches::save(&cache_path, &cached.records) {
            tracing::warn!("saving {}: {e:#}", cache_path.display());
        }
        let cache = |why: caches::Why| move |project: String| Removal::Cache(project, why);
        let sandbox = |why: Why| move |name: String| Removal::Sandbox(name, why);
        self.removals = cached
            .unused
            .into_iter()
            .map(cache(caches::Why::Unused))
            .chain(cached.grown.into_iter().map(cache(caches::Why::Grown)))
            .chain(plan.expired.into_iter().map(sandbox(Why::Expired)))
            .chain(
                cached
                    .least_recent_first
                    .into_iter()
                    .map(cache(caches::Why::LowDisk)),
            )
            .chain(plan.oldest_first.into_iter().map(sandbox(Why::LowDisk)))
            .collect();
        // A session that stops from now on sets it again.
        self.removable = false;
        self.remove_next();
    }

    /// Removes the next sandbox the sweep planned, or measures or empties
    /// the next package caches, in the background, or ends the sweep. One
    /// at a time: a session that starts in a sandbox meanwhile keeps it, or
    /// with the caches waits for them, and each one measures the disk
    /// again, so that removing for a low disk stops once there is room.
    fn remove_next(&mut self) {
        while let Some(removal) = self.removals.pop_front() {
            let for_room = matches!(
                removal,
                Removal::Sandbox(_, Why::LowDisk) | Removal::Cache(_, caches::Why::LowDisk)
            );
            if for_room && !self.low_on_disk() {
                // The rest stay, for when the disk runs low again.
                self.removals.clear();
                self.removable = true;
                break;
            }
            let (name, why) = match removal {
                Removal::Sandbox(name, why) => (name, why),
                Removal::Cache(project, why) => {
                    if self.clear_cache(project, why) {
                        return;
                    }
                    continue;
                }
            };
            // A session started in it meanwhile, or a chore holds it: it
            // waits for the next sweep.
            if self.in_use(&name) || self.busy.contains_key(&name) {
                continue;
            }
            self.hold(&name);
            let (ctx, chores) = (self.ctx.clone(), self.chores_tx.clone());
            tokio::spawn(async move {
                let result = ctx.driver.remove(&ctx.driver.handle(&name)).await;
                let free_mb = ctx.disk_free_mb().await;
                let _ = chores.send(Chore::Removed {
                    name,
                    why,
                    result,
                    free_mb,
                });
            });
            return;
        }
        self.sweeping = false;
        if self.low_on_disk() && !self.removable {
            tracing::warn!(
                "no stopped sandbox or package caches are left to remove: taking no new sessions until there is room ({})",
                self.below()
            );
        }
        if std::mem::take(&mut self.removed_some) {
            // Images that only the removed sandboxes used can go too.
            let ctx = self.ctx.clone();
            tokio::spawn(async move { clean_up_images(&ctx).await });
        }
    }

    /// Measures or empties `project`'s package caches in the background,
    /// for the sweep: whether it does, which it doesn't while a session here
    /// uses them, or when they hold nothing to free for a low disk. A
    /// session that starts with them meanwhile waits.
    fn clear_cache(&mut self, project: String, why: caches::Why) -> bool {
        let data = self.ctx.cfg.data_dir();
        let records = caches::load(&caches::path(&data));
        if self.caches_in_use(&records).contains(&project) {
            return false;
        }
        // A sandbox here may mount them again: they stay, emptied.
        let keep = records.mounted(&project);
        // Emptied since their last use, they have nothing to free, and
        // stay while a sandbox may mount them.
        let empty = records.projects.get(&project).is_some_and(|r| r.empty());
        if empty && (why == caches::Why::LowDisk || keep) {
            return false;
        }
        let Some(spot) = self.ctx.driver.cache_spot(&project, &data) else {
            return false;
        };
        let max_mb = self.ctx.cfg.max_cache_mb();
        self.clearing.insert(project.clone());
        let (ctx, chores) = (self.ctx.clone(), self.chores_tx.clone());
        tokio::spawn(async move {
            let images = ctx.cfg.own_images();
            let result = match why {
                caches::Why::Grown => match ctx.driver.cache_size_mb(&spot, &images).await {
                    Ok(size) if max_mb.is_some_and(|max| size > max) => ctx
                        .driver
                        .clear_cache(&spot, keep, &images)
                        .await
                        .map(|gone| CacheDone::Cleared {
                            gone,
                            size_mb: Some(size),
                        }),
                    Ok(size) => Ok(CacheDone::Measured(size)),
                    Err(e) => Err(e),
                },
                caches::Why::Unused | caches::Why::LowDisk => ctx
                    .driver
                    .clear_cache(&spot, keep, &images)
                    .await
                    .map(|gone| CacheDone::Cleared {
                        gone,
                        size_mb: None,
                    }),
            };
            let free_mb = ctx.disk_free_mb().await;
            let _ = chores.send(Chore::Cache {
                project,
                why,
                result,
                free_mb,
            });
        });
        true
    }

    /// The projects whose package caches the sessions here use, and those
    /// of the sessions waiting to start.
    fn caches_in_use(&self, records: &caches::Records) -> HashSet<String> {
        let mut projects =
            records.projects_of(self.sessions.keys().map(|id| sandbox_name(id.as_str())));
        projects.extend(
            self.pending_starts
                .values()
                .filter(|spec| matches!(self.ctx.cache_of(spec), Ok(Some(_))))
                .map(|spec| spec.project.id.as_str().to_owned()),
        );
        projects
    }

    /// Records what a chore did with a project's package caches, and says
    /// so in the log.
    fn note_cache(&mut self, project: &str, why: caches::Why, done: CacheDone) {
        let path = caches::path(&self.ctx.cfg.data_dir());
        let mut records = caches::load(&path);
        let now = expiry::now_ms();
        let max = self.ctx.cfg.max_cache_mb().map(size::memory);
        match done {
            CacheDone::Measured(size_mb) => {
                tracing::info!(
                    "the package caches of {project} take {}",
                    size::memory(size_mb)
                );
                if let Some(r) = records.projects.get_mut(project) {
                    r.size_mb = Some(size_mb);
                    r.measured_at = Some(now);
                }
            }
            CacheDone::Cleared { gone, size_mb } => {
                let what = if gone { "removed" } else { "emptied" };
                match (why, size_mb, max) {
                    (caches::Why::Grown, Some(size), Some(max)) => tracing::info!(
                        "{what} the package caches of {project}: they took {}, more than the {max} a project's may (max_cache_gb)",
                        size::memory(size)
                    ),
                    (caches::Why::LowDisk, ..) => tracing::info!(
                        "{what} the package caches of {project} to make room on the disk ({})",
                        self.below()
                    ),
                    (_, _, None) => tracing::info!(
                        "{what} the package caches of {project}: this host keeps none (max_cache_gb = 0)"
                    ),
                    _ => tracing::info!(
                        "{what} the package caches of {project}: no session has started with them for {} days (keep_caches_days)",
                        self.ctx.cfg.keep_caches_days
                    ),
                }
                if gone {
                    records.projects.remove(project);
                } else if let Some(r) = records.projects.get_mut(project) {
                    r.size_mb = Some(0);
                    r.measured_at = Some(now);
                }
            }
        }
        if let Err(e) = caches::save(&path, &records) {
            tracing::warn!("saving {}: {e:#}", path.display());
        }
    }

    /// Ends a chore on a project's package caches, and starts the sessions
    /// that waited for it.
    fn release_cache(&mut self, project: &str) {
        self.clearing.remove(project);
        let waiting: Vec<SessionId> = self
            .pending_starts
            .iter()
            .filter(|(id, spec)| {
                spec.project.id.as_str() == project
                    && !self.sessions.contains_key(*id)
                    && !self.busy.contains_key(&sandbox_name(id.as_str()))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in waiting {
            if let Some(spec) = self.pending_starts.remove(&id) {
                tracing::info!("starting {id}: {}", spec.title);
                self.spawn_session(spec);
            }
        }
    }

    /// Whether a session's project's package caches are being measured or
    /// emptied, which it waits for.
    fn waits_for_caches(&self, spec: &SessionSpec) -> bool {
        matches!(self.ctx.cache_of(spec), Ok(Some(_)))
            && self.clearing.contains(spec.project.id.as_str())
    }

    fn on_chore(&mut self, chore: Chore) {
        match chore {
            Chore::Listed(Ok(list), caches, measured) => {
                if measured.is_some() {
                    self.note_disk(measured);
                }
                self.sweep_listed(list, caches);
            }
            Chore::Listed(Err(e), _, measured) => {
                // What letting saved states go freed counts all the same.
                if measured.is_some() {
                    self.note_disk(measured);
                }
                tracing::warn!("listing sandboxes: {e:#}");
                self.sweeping = false;
            }
            Chore::Cache {
                project,
                why,
                result,
                free_mb,
            } => {
                match result {
                    Ok(done) => self.note_cache(&project, why, done),
                    Err(e) => tracing::warn!(
                        "{} the package caches of {project}: {e:#}",
                        match why {
                            caches::Why::Grown => "measuring",
                            caches::Why::Unused => "removing",
                            caches::Why::LowDisk => "emptying",
                        }
                    ),
                }
                self.note_disk(free_mb);
                self.release_cache(&project);
                self.remove_next();
            }
            Chore::Removed {
                name,
                why,
                result,
                free_mb,
            } => {
                match result {
                    Ok(()) => {
                        self.removed_some = true;
                        match why {
                            Why::Expired => {
                                let hours = self.ctx.cfg.keep_stopped_hours;
                                tracing::info!(
                                    "removed {name}: stopped for more than {hours} hours"
                                );
                            }
                            Why::LowDisk => tracing::info!(
                                "removed {name} to make room on the disk ({})",
                                self.below()
                            ),
                        }
                        let path = expiry::path(&self.ctx.cfg.data_dir());
                        if let Err(e) = expiry::forget(&path, &name) {
                            tracing::warn!("saving {}: {e:#}", path.display());
                        }
                    }
                    Err(e) => tracing::warn!("removing {name}: {e:#}"),
                }
                self.note_disk(free_mb);
                self.release(&name);
                self.remove_next();
            }
            Chore::Stopped { name, ended } => {
                self.outbox.push_back(ended);
                self.removable = true;
                self.release(&name);
            }
            Chore::Disk(free_mb) => {
                self.note_disk(free_mb);
                // Below the floor, stopped sandboxes go before their time.
                if self.low_on_disk() && self.removable {
                    self.start_sweep();
                }
            }
            Chore::Downloaded(ready) => self.downloaded(*ready),
            // `serve` sends them as it loops.
            Chore::Drivers => {}
            Chore::RetireDrained(Ok((drained, sessions))) => {
                // A sign-in that ended dropped what takes its codes.
                self.logins.retain(|_, tx| !tx.is_closed());
                if sessions == 0
                    && self.sessions.is_empty()
                    && self.pending_starts.is_empty()
                    && self.logins.is_empty()
                {
                    self.run_retire_command(drained);
                } else {
                    tracing::info!("{}", retire::Kept::Busy.words());
                    self.keep(Some(drained));
                }
            }
            Chore::RetireDrained(Err((e, drained))) => {
                tracing::warn!("{}", retire::Kept::Unreachable(e).words());
                // The drain may have happened all the same.
                self.keep(drained);
            }
            Chore::RetireRan {
                result: Ok(said),
                drained,
            } => self.leave(said, drained),
            Chore::RetireRan {
                result: Err(why),
                drained,
            } => {
                tracing::error!("{}", retire::Kept::Command(why).words());
                let _ = std::fs::remove_file(retire::retired_marker(&self.ctx.cfg.data_dir()));
                self.hold_stop
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                self.keep(Some(drained));
            }
            // It woke the loop, whose stop signal may go through now.
            Chore::Left => {}
            Chore::Undrained(result) => {
                self.undraining = false;
                match result {
                    Ok(()) => {
                        self.owe_undrain = false;
                        retire::unmark(&retire::marker(&self.ctx.cfg.data_dir()));
                    }
                    Err(e) => tracing::warn!("taking sessions again: {e}; trying again"),
                }
            }
            Chore::PodCost(n, result) => {
                self.pod_setting = false;
                match result {
                    Ok(()) => {
                        self.pod_cost = Some(n);
                        self.pod_retry_at = None;
                    }
                    Err((why, true)) => {
                        tracing::warn!(
                            "can't set this pod's {} ({why}); not trying again",
                            kube::DELETION_COST
                        );
                        self.pod = None;
                    }
                    Err((why, false)) => {
                        tracing::warn!(
                            "setting this pod's {}: {why}; trying again in a minute",
                            kube::DELETION_COST
                        );
                        self.pod_retry_at = Some(tokio::time::Instant::now() + kube::RETRY_AFTER);
                    }
                }
            }
        }
    }

    /// The control connection is up, after none: while it was down, no
    /// heartbeat watched sessions start and end here, so a full idle while
    /// counts from now.
    fn connected(&mut self) {
        self.idle.reset();
    }

    /// Whether a stop signal ends the host now: not while a retirement's
    /// command has run and the runner hasn't left yet.
    fn may_stop(&self) -> bool {
        !self.hold_stop.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// An API client with the runner's token.
    fn runner_api(&self) -> fctl_client::Api {
        fctl_client::Api::new(&self.ctx.cfg.server, Some(self.ctx.token.clone()))
    }

    /// Every heartbeat: keeps the pod's deletion cost at the sessions here,
    /// and starts retiring a machine that has run nothing for as long as
    /// `retire_idle_minutes` says, which drains its runner first.
    fn check_idle(&mut self) {
        if let Some(pod) = self.pod.clone()
            && !self.pod_setting
            && self.pod_cost != Some(self.sessions.len())
            && self
                .pod_retry_at
                .is_none_or(|at| tokio::time::Instant::now() >= at)
        {
            let n = self.sessions.len();
            self.pod_setting = true;
            let tx = self.chores_tx.clone();
            tokio::spawn(async move {
                let result = pod.set_deletion_cost(n).await;
                let _ = tx.send(Chore::PodCost(n, result));
            });
        }
        if self.owe_undrain && !self.undraining && self.retiring.is_none() {
            self.undraining = true;
            let api = self.runner_api();
            let tx = self.chores_tx.clone();
            tokio::spawn(async move {
                let result = api
                    .drain_this_runner(false, false)
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string());
                let _ = tx.send(Chore::Undrained(result));
            });
        }
        let Some(after) = self.ctx.cfg.retire_after() else {
            return;
        };
        // A runner that waits for approval waits for its admins.
        if self.retiring.is_some() || self.waiting_for_approval || self.owe_undrain {
            return;
        }
        // A sign-in that ended dropped what takes its codes.
        self.logins.retain(|_, tx| !tx.is_closed());
        let busy = !self.sessions.is_empty()
            || !self.pending_starts.is_empty()
            || !self.busy.is_empty()
            || !self.clearing.is_empty()
            || !self.logins.is_empty();
        if !self.idle.note(busy, tokio::time::Instant::now(), after) {
            return;
        }
        tracing::info!(
            "nothing has run here for {}: draining the runner to retire this machine",
            fctl_domain::enrollment::minutes(self.ctx.cfg.retire_idle_minutes)
        );
        self.retiring = Some(Retiring::Draining);
        let api = self.runner_api();
        let tx = self.chores_tx.clone();
        let marker = retire::marker(&self.ctx.cfg.data_dir());
        tokio::spawn(async move {
            let drained = async {
                let before = api.this_runner().await.map_err(|e| (e.to_string(), None))?;
                let d = retire::Drained {
                    before: before.runner.drain.is_some(),
                    enrolled: before.runner.workspace.is_some(),
                };
                // Before the drain, so that a restart finds it.
                if let Err(e) = retire::mark(&marker, &d) {
                    tracing::warn!("saving {}: {e}", marker.display());
                }
                let detail = api
                    .drain_this_runner(true, false)
                    .await
                    .map_err(|e| (e.to_string(), Some(d)))?;
                Ok((d, detail.sessions.len()))
            }
            .await;
            let _ = tx.send(Chore::RetireDrained(drained));
        });
    }

    /// The runner drained and nothing runs: the retire command takes the
    /// machine away. Without one, it leaves at once.
    fn run_retire_command(&mut self, drained: retire::Drained) {
        self.retiring = Some(Retiring::Running(drained));
        // Marked before the command, which may take the machine down at
        // once: whatever starts the host again finds it retired, and
        // waits. A command that fails takes the mark back.
        let at = fctl_domain::account::iso8601(expiry::now_ms());
        if let Err(e) = std::fs::write(retire::retired_marker(&self.ctx.cfg.data_dir()), &at) {
            tracing::warn!("saving that this machine retires: {e}");
        }
        // A stop signal waits until the runner has left.
        self.hold_stop
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let command = self.ctx.cfg.retire_command.clone();
        let tx = self.chores_tx.clone();
        tokio::spawn(async move {
            let result = match command {
                Some(c) => {
                    tracing::info!("retiring: running `{c}`");
                    retire::run_command(&c, retire::COMMAND_LIMIT).await
                }
                None => Ok(String::new()),
            };
            let _ = tx.send(Chore::RetireRan { result, drained });
        });
    }

    /// A retirement that didn't happen: the runner takes sessions again,
    /// unless someone else drained it (`drained`: what was drained, when
    /// the runner was known), asked at every heartbeat until the control
    /// plane hears it; and the machine tries again once it has been idle
    /// another while.
    fn keep(&mut self, drained: Option<retire::Drained>) {
        self.retiring = None;
        self.idle.reset();
        match drained {
            Some(d) if !d.before => {
                self.owe_undrain = true;
                self.check_idle();
            }
            _ => retire::unmark(&retire::marker(&self.ctx.cfg.data_dir())),
        }
    }

    /// The retire command worked: the runner leaves its workspace (an
    /// enrolled one is removed, as `fctl host uninstall` removes it; one a
    /// person registered stays, drained), the host forgets its token,
    /// uninstalls its service, so that nothing starts it again, and stops,
    /// while the machine goes.
    fn leave(&mut self, said: String, drained: retire::Drained) {
        if !said.is_empty() {
            tracing::info!("retire_command said: {said}");
        }
        let api = self.runner_api();
        let data_dir = self.ctx.cfg.data_dir();
        let marker = retire::marker(&data_dir);
        let command = self.ctx.cfg.retire_command.is_some();
        let hold = self.hold_stop.clone();
        let wake = self.chores_tx.clone();
        tokio::spawn(async move {
            if drained.enrolled {
                let removed =
                    tokio::time::timeout(Duration::from_secs(20), api.remove_this_runner())
                        .await
                        .unwrap_or_else(|_| Err(fctl_client::Error::Other("timed out".into())));
                match removed {
                    Ok(_) => {
                        tracing::info!("retired: the runner left its workspace");
                        // Gone before the token is: a host that restarts
                        // finds this machine retired, not cut short.
                        retire::unmark(&marker);
                        if let Err(e) = HostConfig::remove_token() {
                            tracing::warn!("removing the runner token: {e:#}");
                        }
                    }
                    Err(e) => tracing::warn!(
                        "retired, but removing the runner failed ({e}): its enrollment token removes it once it has been offline long enough"
                    ),
                }
            } else {
                tracing::info!(
                    "retired: the runner stays, drained, as one a person registered (`fctl host undrain` takes sessions again)"
                );
            }
            retire::unmark(&marker);
            // Nothing starts the host again, before anything ends it.
            tracing::info!("uninstalling the host service");
            let _ = tokio::task::spawn_blocking(crate::service::uninstall_unit).await;
            // launchd keeps a loaded job alive whatever its plist says, so
            // on macOS the job goes too before a stop signal may end the
            // host; systemd's went with its unit.
            if cfg!(target_os = "macos") {
                let _ = tokio::task::spawn_blocking(crate::service::stop_unit).await;
            }
            // The runner is gone and the service with it: a stop signal
            // that waited, or the one stopping the service sends, ends the
            // host.
            hold.store(false, std::sync::atomic::Ordering::SeqCst);
            let _ = wake.send(Chore::Left);
            // Stopping the service ends this process, on the signal the
            // runtime has to be free to take.
            if !cfg!(target_os = "macos") {
                let _ = tokio::task::spawn_blocking(crate::service::stop_unit).await;
            }
            // Still here: something else runs the host. One whose machine
            // goes waits for that rather than exit, so that what restarts it
            // doesn't; one with no command leaves that to what ran it.
            if command {
                tracing::info!("retired: waiting for the machine to go");
                std::future::pending::<()>().await;
            }
            std::process::exit(0);
        });
    }

    /// The control plane says it runs `version`, as the host connects: a
    /// host that updates itself follows it once it is newer than its own,
    /// and leaves a release it downloaded for another version.
    fn control_plane_runs(&mut self, version: &str) {
        let newer = fctl_domain::updates::update_to(VERSION, version);
        let Some(updates) = &mut self.updates else {
            if let Some(v) = newer
                && self.said_behind != Some(v)
            {
                self.said_behind = Some(v);
                tracing::info!(
                    "the control plane runs fctl {v}, this host {VERSION}, which doesn't update itself: {}",
                    self.manual.as_deref().unwrap_or_default()
                );
            }
            return;
        };
        let changed = updates.to.send_if_modified(|to| {
            let changed = *to != newer;
            *to = newer;
            changed
        });
        if changed && let Some(v) = newer {
            tracing::info!(
                "the control plane runs fctl {v}, this host {VERSION}: updating to it from {}",
                update::base(&self.ctx.cfg.download_base)
            );
        }
        if let Some(ready) = &self.ready
            && newer != Some(ready.release.version)
        {
            tracing::info!(
                "not updating to fctl {}: the control plane runs {version} now",
                ready.release.version
            );
            self.ready = None;
            self.update_waits_for = None;
        }
        if newer.is_some() && self.ready.is_none() {
            self.follow_updates(Duration::ZERO);
        }
    }

    /// Starts following the version the control plane runs, unless the
    /// host does already: downloads its release once it is newer, and
    /// hands it to the daemon. The first try waits for `hold_off`.
    fn follow_updates(&mut self, hold_off: Duration) {
        let Some(updates) = &mut self.updates else {
            return;
        };
        if updates.following {
            return;
        }
        updates.following = true;
        let base = update::base(&self.ctx.cfg.download_base).to_owned();
        let dir = updates.install.dir().to_owned();
        let to = updates.to.subscribe();
        let chores = self.chores_tx.clone();
        tokio::spawn(async move {
            let target = match update::this_target() {
                Ok(t) => t,
                Err(e) => {
                    tracing::warn!("not updating fctl by itself: {e:#}");
                    return;
                }
            };
            let release = update::follow(to, hold_off, |version| {
                let (base, target, dir) = (base.clone(), target.clone(), dir.clone());
                async move { update::download(&base, version, &target, &dir).await }
            })
            .await;
            let restart = update::Restart::here().await;
            let _ = chores.send(Chore::Downloaded(Box::new(Ready { release, restart })));
        });
    }

    /// A release to update to is here: it goes in once nothing would be
    /// interrupted, if the control plane still runs its version.
    fn downloaded(&mut self, ready: Ready) {
        let Some(updates) = &mut self.updates else {
            return;
        };
        updates.following = false;
        let wanted = *updates.to.borrow();
        if wanted != Some(ready.release.version) {
            self.follow_updates(Duration::ZERO);
            return;
        }
        tracing::info!(
            "downloaded fctl {}: installing it once no session is being started or stopped here",
            ready.release.version
        );
        self.ready = Some(ready);
        self.update_if_quiet();
    }

    /// What restarting now would interrupt, if anything, as what the
    /// update waits for: sandboxes being made, stopped or removed,
    /// sessions that wait to start, package caches being measured or
    /// emptied, Claude sign-ins. Running sessions carry on over it.
    fn restart_would_interrupt(&mut self) -> Option<String> {
        let changing = self.sessions.values().any(|h| {
            h.report.lock().is_ok_and(|r| {
                matches!(
                    r.status,
                    SessionStatus::Provisioning | SessionStatus::Stopping
                )
            })
        });
        // A sign-in that ended dropped what takes its codes.
        self.logins.retain(|_, tx| !tx.is_closed());
        if self.retiring.is_some() {
            Some("this machine is no longer retiring".into())
        } else if changing || !self.busy.is_empty() {
            Some("no sandbox is being made, stopped or removed here".into())
        } else if !self.pending_starts.is_empty() {
            Some("no session waits to start here".into())
        } else if !self.clearing.is_empty() {
            Some("no package caches are being measured or emptied here".into())
        } else if !self.logins.is_empty() {
            Some("no Claude sign-in runs here".into())
        } else {
            None
        }
    }

    /// Installs the release downloaded to update to, and restarts on it,
    /// unless that would interrupt something: then it waits, and looks
    /// again every few seconds. Sessions keep running in their sandboxes,
    /// as over any restart.
    fn update_if_quiet(&mut self) {
        let Some((version, restart, exe)) = self.install_update_if_quiet() else {
            return;
        };
        if restart == update::Restart::InPlace
            && let Some(mut awake) = self.awake.take()
        {
            // The new fctl keeps the Mac awake itself.
            let _ = awake.kill();
            let _ = awake.wait();
        }
        let e = update::restart(restart, &exe);
        tracing::error!(
            "restarting on fctl {version}: {e:#}; this host runs {VERSION} until it restarts"
        );
    }

    /// Installs the release downloaded to update to, unless restarting on
    /// it would interrupt something, and says how to restart on it, and
    /// where it is. A release that can't be installed is downloaded again
    /// a while later.
    fn install_update_if_quiet(&mut self) -> Option<(Version, update::Restart, PathBuf)> {
        let version = self.ready.as_ref()?.release.version;
        if let Some(what) = self.restart_would_interrupt() {
            if self.update_waits_for.as_deref() != Some(&what) {
                tracing::info!("updating to fctl {version} once {what}");
                self.update_waits_for = Some(what);
            }
            return None;
        }
        let ready = self.ready.take()?;
        let install = self.updates.as_ref()?.install.clone();
        self.update_waits_for = None;
        if let Err(e) = ready.release.install(install.dir()) {
            let hold_off = fctl_domain::updates::UNUSABLE_FIRST;
            tracing::warn!(
                "installing fctl {version}: {e:#}; trying again in {}",
                update::in_words(hold_off)
            );
            self.follow_updates(hold_off);
            return None;
        }
        tracing::info!(
            "updated fctl {VERSION} to {version} in {}: restarting on it; sessions keep running in their sandboxes",
            install.dir().display()
        );
        Some((version, ready.restart, install.exe))
    }

    /// Whether the disk has less free space than the host keeps
    /// (`min_free_disk_gb`): stopped sandboxes go early, and no new session
    /// starts here.
    fn low_on_disk(&self) -> bool {
        disk::low(self.disk_free_mb, self.ctx.cfg.min_free_disk_mb())
    }

    /// How free the disk is, against the floor the host keeps.
    fn below(&self) -> String {
        match (self.disk_free_mb, self.ctx.cfg.min_free_disk_mb()) {
            (Some(free), Some(floor)) => disk::below(free, floor),
            (Some(free), None) => format!("{} of disk free", size::memory(free)),
            (None, _) => "free disk unknown".into(),
        }
    }

    /// Remembers what a measurement found, and says in the log when the
    /// disk goes below the floor or comes back above it.
    fn note_disk(&mut self, free_mb: Option<u64>) {
        let was_low = self.low_on_disk();
        self.disk_free_mb = free_mb;
        // Sessions pause and resume their sandboxes by it.
        self.ctx.disk.send_if_modified(|was| {
            let changed = *was != free_mb;
            *was = free_mb;
            changed
        });
        match (was_low, self.low_on_disk(), free_mb) {
            (false, true, _) => tracing::warn!(
                "{} at {}: removing stopped sandboxes, those stopped longest first, and taking no new sessions until there is room",
                self.below(),
                self.ctx.disk_spot()
            ),
            (true, false, Some(free)) => tracing::info!(
                "{} of disk free again: taking new sessions",
                size::memory(free)
            ),
            (true, false, None) => tracing::warn!(
                "can't measure the free disk at {}: taking new sessions again",
                self.ctx.disk_spot()
            ),
            _ => {}
        }
    }

    /// Whether `sandbox` is the sandbox of a session that runs here or
    /// waits to start.
    fn in_use(&self, sandbox: &str) -> bool {
        self.sessions
            .keys()
            .chain(self.pending_starts.keys())
            .any(|id| sandbox_name(id.as_str()) == sandbox)
    }

    /// Whether the session's sandbox is here, stopped, as the host last
    /// noted it.
    fn has_stopped_sandbox(&self, id: &SessionId) -> bool {
        let stopped = expiry::load(&expiry::path(&self.ctx.cfg.data_dir()));
        stopped.contains_key(&sandbox_name(id.as_str()))
    }

    /// Holds a sandbox for a chore: sessions that start in it wait.
    fn hold(&mut self, name: &str) {
        *self.busy.entry(name.to_owned()).or_default() += 1;
    }

    /// Ends a chore's hold on a sandbox, and starts the session that waited
    /// for it.
    fn release(&mut self, name: &str) {
        if let Some(n) = self.busy.get_mut(name)
            && *n > 1
        {
            *n -= 1;
            return;
        }
        self.busy.remove(name);
        if let Some(id) = session_of(name).map(SessionId)
            && !self.sessions.contains_key(&id)
            && self
                .pending_starts
                .get(&id)
                .is_some_and(|spec| !self.waits_for_caches(spec))
            && let Some(spec) = self.pending_starts.remove(&id)
        {
            tracing::info!("starting {id}: {}", spec.title);
            self.spawn_session(spec);
        }
    }

    fn spawn_session(&mut self, spec: Box<SessionSpec>) {
        let id = spec.session_id.clone();
        // Its sandbox uses the project's package caches from now on, also
        // after a restart, while the host knows no spec for it.
        if let Ok(Some(_)) = self.ctx.cache_of(&spec) {
            let path = caches::path(&self.ctx.cfg.data_dir());
            let (sandbox, project) = (sandbox_name(id.as_str()), spec.project.id.as_str());
            if let Err(e) = caches::note_used(&path, &sandbox, project, expiry::now_ms()) {
                tracing::warn!("saving {}: {e:#}", path.display());
            }
        }
        let h = session::spawn(self.ctx.clone(), Start::New(spec), self.events_tx.clone());
        // Something runs: the idle while starts again, even should it end
        // before the next heartbeat looks.
        self.idle.reset();
        self.sessions.insert(id, h);
    }

    fn reports(&self) -> Vec<HostSessionReport> {
        self.sessions
            .iter()
            .filter_map(|(id, h)| {
                let r = h.report.lock().ok()?.clone();
                Some(HostSessionReport {
                    session_id: id.clone(),
                    status: r.status,
                    agent_seq: r.agent_seq,
                    suspended_since: r.suspended_since,
                })
            })
            .collect()
    }

    fn hello(&self) -> HostHello {
        let images = self.ctx.images();
        HostHello {
            protocol: PROTOCOL_VERSION,
            version: VERSION.into(),
            hostname: crate::config::hostname(),
            os: sysinfo::os().into(),
            arch: sysinfo::arch().into(),
            cpus: sysinfo::cpus(),
            memory_mb: sysinfo::memory_mb(),
            drivers: self.ctx.drivers(),
            driver: self.ctx.driver.name().into(),
            capacity: self.capacity(),
            labels: self.ctx.cfg.labels.clone(),
            sessions: self.reports(),
            image: Some(images.own),
            sandbox: Some(self.ctx.sandbox_limits()),
            allowed_images: images.allowed,
            allowed_builds: images.builds,
            min_free_disk_mb: self.ctx.cfg.min_free_disk_mb(),
            // Its agents, of its own version, run review agents' sessions,
            // know agents that triage, and save and restore snapshots; it
            // says when its driver becomes ready or stops being, and takes
            // no session while it isn't.
            features: [
                fctl_proto::runner::FEATURE_REVIEWS,
                fctl_proto::runner::FEATURE_TRIAGE,
                fctl_proto::runner::FEATURE_DRIVERS,
                fctl_proto::runner::FEATURE_SNAPSHOTS,
            ]
            .into_iter()
            // It runs sessions in microVMs, and suspends them.
            .chain(
                self.ctx
                    .driver
                    .lambda()
                    .map(|_| fctl_proto::microvm::FEATURE_MICROVMS),
            )
            .map(str::to_owned)
            .collect(),
            claude_token: Some(claude_token::announce(&self.ctx.cfg.claude_token())),
            auto_update: Some(self.updates.is_some()),
            snapshot_store: self.ctx.snapshot_store.as_ref().map(|s| s.report()),
            microvms: self.ctx.driver.lambda().map(|d| d.report().summary()),
        }
    }

    /// How many sessions it runs at once: `capacity` in host.toml, or, with
    /// the lambda driver, as many as its runner may have microVMs.
    fn capacity(&self) -> u32 {
        self.ctx
            .driver
            .lambda()
            .and_then(|d| d.capacity())
            .unwrap_or(self.ctx.cfg.capacity)
    }

    /// Whether a host of microVMs has news for the control plane: its
    /// microVMs changed, or whether its driver is ready did (its settings
    /// came, its image is ready), which it probes again then.
    async fn microvms_changed(&mut self) -> bool {
        let Some(d) = self.ctx.driver.lambda() else {
            return false;
        };
        let info = d.probe().await;
        if !self.ctx.drivers().contains(&info) {
            self.ctx.recheck_driver().await;
        }
        d.version() != self.microvms_said || self.ctx.drivers_differ(&self.drivers_said)
    }

    /// The hello for a new connection. Heartbeats that waited for one go:
    /// the hello says their sessions and drivers as they are now, and one
    /// sent after it would say older ones, which the control plane would
    /// keep (a driver not ready that is ready since, say).
    fn greet(&mut self) -> HostHello {
        self.outbox
            .retain(|m| !matches!(m, HostToFleet::Heartbeat(_)));
        let hello = self.hello();
        self.drivers_said = hello.drivers.clone();
        self.capacity_said = hello.capacity;
        self.microvms_said = self.ctx.driver.lambda().map_or(0, |d| d.version());
        hello
    }

    fn heartbeat(&mut self) -> HostHeartbeat {
        // Its driver may have become ready since, or stopped being.
        let drivers = self.ctx.drivers();
        let changed = drivers != self.drivers_said;
        if changed {
            self.drivers_said = drivers.clone();
        }
        // Its runner's settings may have changed how many microVMs it has.
        let capacity = self.capacity();
        let capacity = (capacity != self.capacity_said).then(|| {
            self.capacity_said = capacity;
            capacity
        });
        // Its microVMs, when anything of them changed.
        let microvms = self.ctx.driver.lambda().and_then(|d| {
            let version = d.version();
            (version != self.microvms_said).then(|| {
                self.microvms_said = version;
                d.report()
            })
        });
        HostHeartbeat {
            sessions: self.reports(),
            load1: sysinfo::load1(),
            memory_available_mb: sysinfo::memory_available_mb(),
            disk_available_mb: self.disk_free_mb,
            // Its owner may have saved or removed it since.
            claude_token: Some(claude_token::announce(&self.ctx.cfg.claude_token())),
            drivers: changed.then_some(drivers),
            snapshot_store: self.ctx.snapshot_store.as_ref().map(|s| s.report()),
            capacity,
            microvms,
        }
    }

    pub async fn run(mut self) -> Result<()> {
        let mut shutdown = shutdown_signal();
        self.awake = keep_awake();
        let mut wait = Duration::from_secs(5);
        loop {
            let recovered = tokio::select! {
                r = self.recover() => r,
                _ = &mut shutdown, if self.may_stop() => return Ok(()),
            };
            if recovered {
                break;
            }
            tracing::warn!(
                "the {} driver does not answer; connecting once it lists the sandboxes (next try in {} s)",
                self.ctx.driver.name(),
                wait.as_secs()
            );
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = &mut shutdown, if self.may_stop() => return Ok(()),
            }
            wait = (wait * 2).min(Duration::from_secs(60));
        }
        // Once the runtime answers.
        if let Some(d) = self.ctx.driver.lambda() {
            d.start_upkeep();
        }
        self.refresh_image();
        self.start_sweep();
        refresh_facts_every(self.ctx.clone(), FACTS_EVERY, self.chores_tx.clone());
        watch_disk(self.ctx.clone(), self.chores_tx.clone());
        let url = format!(
            "{}/api/v1/runner/connect",
            self.ctx.cfg.server.trim_end_matches('/')
        );
        let mut backoff = Duration::from_secs(1);
        loop {
            let connected = tokio::select! {
                c = ws::connect(&url, Some(&self.ctx.token)) => c,
                _ = &mut shutdown, if self.may_stop() => return Ok(()),
            };
            match connected {
                Ok(socket) => {
                    backoff = Duration::from_secs(1);
                    tracing::info!("connected to {}", self.ctx.cfg.server);
                    match self.serve(socket, &mut shutdown).await {
                        Ok(()) => tracing::info!("the control plane closed the connection"),
                        Err(e) => tracing::warn!("control connection: {e:#}"),
                    }
                }
                Err(e) => tracing::warn!("cannot reach {}: {e:#}", self.ctx.cfg.server),
            }
            // Keep sessions moving while disconnected.
            let deadline = tokio::time::sleep(jitter(backoff));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    _ = &mut deadline => break,
                    Some(ev) = self.events_rx.recv() => self.on_session_event(ev),
                    Some(msg) = self.login_rx.recv() => self.outbox.push_back(msg),
                    Some(chore) = self.chores_rx.recv() => self.on_chore(chore),
                    _ = self.sweep.tick() => self.start_sweep(),
                    _ = self.update_check.tick(), if self.ready.is_some() => self.update_if_quiet(),
                    _ = &mut shutdown, if self.may_stop() => return Ok(()),
                }
            }
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    }

    async fn serve(
        &mut self,
        socket: ws::Socket,
        shutdown: &mut oneshot::Receiver<()>,
    ) -> Result<()> {
        let (mut sink, mut stream) = socket.split();
        self.connected();
        let hello = self.greet();
        ws::send_json(&mut sink, &HostToFleet::Hello(Box::new(hello))).await?;
        let mut heartbeat = tokio::time::interval(HEARTBEAT_EVERY);
        heartbeat.tick().await;
        // A host of microVMs says how they are within seconds of a change.
        let mut microvms = tokio::time::interval(MICROVMS_EVERY);
        microvms.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // The drivers changed since the control plane last heard of
            // them: it hears now, rather than at the next beat, since it
            // starts no session here while the driver isn't ready.
            if self.ctx.drivers_differ(&self.drivers_said) {
                let hb = self.heartbeat();
                self.outbox.push_back(HostToFleet::Heartbeat(hb));
                heartbeat.reset();
            }
            // What the last step queued, and what waited for a connection.
            // A message that can't be sent waits for the next one.
            while let Some(m) = self.outbox.pop_front() {
                if let Err(e) = ws::send_json(&mut sink, &m).await {
                    self.outbox.push_front(m);
                    return Err(e);
                }
            }
            tokio::select! {
                msg = ws::next_text(&mut stream) => {
                    let text = match msg {
                        Some(Ok(t)) => t,
                        Some(Err(e)) => return Err(e),
                        None => return Ok(()),
                    };
                    match serde_json::from_str::<FleetToHost>(&text) {
                        Ok(msg) => self.on_fleet(msg),
                        Err(e) => tracing::warn!("unknown message from the control plane: {e}"),
                    }
                }
                Some(ev) = self.events_rx.recv() => self.on_session_event(ev),
                Some(msg) = self.login_rx.recv() => self.on_login(msg),
                Some(chore) = self.chores_rx.recv() => self.on_chore(chore),
                _ = self.sweep.tick() => self.start_sweep(),
                _ = self.update_check.tick(), if self.ready.is_some() => self.update_if_quiet(),
                _ = heartbeat.tick() => {
                    let hb = self.heartbeat();
                    self.outbox.push_back(HostToFleet::Heartbeat(hb));
                    self.check_idle();
                }
                _ = microvms.tick(), if self.ctx.driver.lambda().is_some() => {
                    if self.microvms_changed().await {
                        let hb = self.heartbeat();
                        self.outbox.push_back(HostToFleet::Heartbeat(hb));
                        heartbeat.reset();
                    }
                }
                _ = &mut *shutdown, if self.may_stop() => {
                    tracing::info!("shutting down; sessions keep running in their sandboxes");
                    std::process::exit(0);
                }
            }
        }
    }

    /// Passes on what a sign-in says. One that found the driver not ready
    /// (`HostCtx::recheck_driver`) comes after a heartbeat that says so,
    /// rather than at the next beat: the control plane, which passes the
    /// sign-in on to another runner, then sends neither it nor sessions
    /// here until the driver is ready again.
    fn on_login(&mut self, msg: HostToFleet) {
        if let HostToFleet::ClaudeLogin {
            update:
                ClaudeLoginUpdate::Failed {
                    unready: Some(true),
                    ..
                },
            ..
        } = &msg
        {
            let hb = self.heartbeat();
            self.outbox.push_back(HostToFleet::Heartbeat(hb));
        }
        self.outbox.push_back(msg);
    }

    /// Handles a session event; what it has for the control plane goes to
    /// the outbox.
    fn on_session_event(&mut self, ev: SessionEvent) {
        match ev {
            SessionEvent::CredentialRequest {
                session_id,
                request_id,
                kind,
            } => {
                self.next_request += 1;
                let rid = format!("h{}", self.next_request);
                self.pending_creds
                    .insert(rid.clone(), (session_id.clone(), request_id));
                self.outbox.push_back(HostToFleet::CredentialRequest {
                    request_id: rid,
                    session_id,
                    kind,
                });
            }
            // It never started: its sandbox couldn't be made or started
            // here. The control plane queues it again, declined: for its
            // driver, which isn't ready (it hears why from the next
            // heartbeat, which comes now, `serve`, as the drivers changed),
            // or for something else, when it starts the session on another
            // runner that can run it.
            SessionEvent::HandedBack {
                session_id,
                reason,
                unready,
            } => {
                self.sessions.remove(&session_id);
                self.removable = true;
                tracing::info!("session {session_id} goes back to the control plane: {reason}");
                self.outbox.push_back(HostToFleet::StartResult {
                    session_id,
                    accepted: false,
                    error: Some(reason),
                    unready: unready.then_some(true),
                });
            }
            SessionEvent::Ended {
                session_id,
                status,
                reason,
                run_id,
            } => {
                self.sessions.remove(&session_id);
                // Its sandbox is one a low disk can make room in.
                self.removable = true;
                tracing::info!(
                    "session {session_id} ended: {status:?} {}",
                    reason.clone().unwrap_or_default()
                );
                // Its sandbox (if kept) expires keep_stopped_hours from now.
                let stopped = expiry::path(&self.ctx.cfg.data_dir());
                let name = sandbox_name(session_id.as_str());
                if let Err(e) = expiry::note_stopped(&stopped, &name, expiry::now_ms()) {
                    tracing::warn!("saving {}: {e:#}", stopped.display());
                }
                self.outbox.push_back(HostToFleet::SessionEnded {
                    session_id: session_id.clone(),
                    status,
                    reason,
                    run_id,
                });
                if let Some(spec) = self.pending_starts.remove(&session_id) {
                    tracing::info!("starting the next run of {session_id}");
                    self.spawn_session(spec);
                }
            }
        }
    }

    /// Handles a message from the control plane; replies go to the outbox.
    fn on_fleet(&mut self, msg: FleetToHost) {
        match msg {
            FleetToHost::Welcome {
                runner,
                version,
                pending,
                ..
            } => {
                match pending {
                    // A runner that enrolled with a token that needs
                    // approval stays connected meanwhile, and takes
                    // sessions as soon as an admin approves it, or its
                    // owner.
                    Some(p) => {
                        let who = match &p.owner {
                            Some(owner) => owner.clone(),
                            None => format!("an admin of {}", p.workspace),
                        };
                        tracing::info!(
                            "registered as {} ({}); waiting for {who} to approve it, until {}: it takes sessions once approved",
                            runner.name,
                            runner.id,
                            fctl_domain::account::iso8601(p.until)
                        );
                        self.waiting_for_approval = true;
                    }
                    None if self.waiting_for_approval => {
                        tracing::info!(
                            "approved: {} ({}) takes sessions now",
                            runner.name,
                            runner.id
                        );
                        self.waiting_for_approval = false;
                    }
                    None => tracing::info!("registered as {} ({})", runner.name, runner.id),
                }
                if let Some(d) = self.ctx.driver.lambda() {
                    d.set_runner(runner.id.as_str());
                }
                if let Ok(mut r) = self.ctx.runner_id.lock() {
                    *r = Some(runner.id);
                }
                if let Some(version) = version {
                    self.control_plane_runs(&version);
                }
            }
            FleetToHost::Ping => self.outbox.push_back(HostToFleet::Pong),
            FleetToHost::Microvms { settings } => match self.ctx.driver.lambda() {
                Some(d) => {
                    tracing::info!(
                        "{} microVM settings",
                        if settings.is_some() {
                            "got its"
                        } else {
                            "has no"
                        }
                    );
                    d.set_settings(settings);
                    // How ready it is follows them: the next heartbeat says.
                    let (ctx, chores) = (self.ctx.clone(), self.chores_tx.clone());
                    tokio::spawn(async move {
                        ctx.recheck_driver().await;
                        let _ = chores.send(Chore::Drivers);
                    });
                }
                None => tracing::debug!(
                    "microVM settings for a host of the {} driver",
                    self.ctx.driver.name()
                ),
            },
            FleetToHost::StartSession { spec } => {
                let id = spec.session_id.clone();
                // A machine that retires takes nothing more: the control
                // plane starts it elsewhere.
                let error = if self.retiring.is_some() {
                    Some("This runner's machine is retiring: it takes no new sessions".to_owned())
                } else {
                    self.start_session(spec).err()
                };
                // Declined for its driver, which the session comes back to.
                let unready = error.is_some()
                    && error
                        == self
                            .ctx
                            .driver_problem()
                            .map(|why| session::not_ready(&self.ctx, &why));
                self.outbox.push_back(HostToFleet::StartResult {
                    session_id: id,
                    accepted: error.is_none(),
                    error,
                    unready: unready.then_some(true),
                });
            }
            FleetToHost::StopSession {
                session_id,
                reason,
                destroy,
            } => self.stop_session(session_id, reason, destroy),
            FleetToHost::Credential {
                request_id,
                mut claude,
                github,
                github_read,
                mut error,
            } => {
                // A token kept on this runner comes without it: the host
                // puts its own in, or says why it can't.
                if let Some(c) = claude.as_mut()
                    && let Err(why) =
                        claude_token::fill(&self.ctx.cfg.claude_token(), c, &self.ctx.cfg.name)
                {
                    claude = None;
                    error = Some(why);
                }
                if let Some((sid, agent_request)) = self.pending_creds.remove(&request_id)
                    && let Some(h) = self.sessions.get(&sid)
                {
                    let _ = h.tx.send(SessionCmd::Credentials {
                        request_id: Some(agent_request),
                        claude,
                        github,
                        github_read,
                        error,
                    });
                }
            }
            FleetToHost::ClaudeLoginStart { job_id, user } => {
                // A machine that retires takes no sign-in either: the
                // control plane passes it on to another runner.
                if self.retiring.is_some() {
                    self.outbox.push_back(HostToFleet::ClaudeLogin {
                        job_id,
                        update: ClaudeLoginUpdate::Failed {
                            error: "This runner's machine is retiring: it takes no Claude sign-in"
                                .into(),
                            unready: Some(true),
                        },
                    });
                    return;
                }
                let (tx, rx) = mpsc::unbounded_channel();
                self.logins.insert(job_id.clone(), tx);
                tracing::info!("starting a Claude sign-in for {}", user.name);
                tokio::spawn(login::run(
                    self.ctx.clone(),
                    job_id,
                    rx,
                    self.login_tx.clone(),
                ));
            }
            FleetToHost::ClaudeLoginCode { job_id, code } => {
                if let Some(tx) = self.logins.get(&job_id) {
                    let _ = tx.send(LoginCmd::Code(code));
                }
            }
            FleetToHost::ClaudeLoginCancel { job_id } => {
                if let Some(tx) = self.logins.remove(&job_id) {
                    let _ = tx.send(LoginCmd::Cancel);
                }
            }
        }
    }

    /// Takes on a session, or says why not.
    fn start_session(&mut self, mut spec: Box<SessionSpec>) -> Result<(), String> {
        let id = spec.session_id.clone();
        // A session waits for a message, suspended, until its host lets its
        // microVM go: its agent mustn't stop by itself before.
        if let Some(t) = self.ctx.driver.lambda().and_then(|d| d.idle_timeout_secs())
            && spec.review.is_none()
        {
            spec.idle_timeout_secs = spec.idle_timeout_secs.max(t);
        }
        // Its person keeps their Claude token on their runners: this one's.
        claude_token::fill(
            &self.ctx.cfg.claude_token(),
            &mut spec.credentials.claude,
            &self.ctx.cfg.name,
        )?;
        // The control plane only sends sessions that fit; an older one may
        // not know this host's limits.
        let limits = self.ctx.sandbox_limits();
        if !Want::of(&spec.project.settings).fits(&limits) {
            return Err(format!(
                "{} gives a sandbox at most {} and {} of memory",
                self.ctx.cfg.name,
                size::cpus(limits.max.cpus),
                size::memory(limits.max.memory_mb.into())
            ));
        }
        let want = ImageWant::of(&spec.project.settings, spec.project.repo.as_ref());
        if !self.ctx.images().policy().takes(&want) {
            return Err(match want {
                ImageWant::Build(repo) => format!(
                    "{} builds no images from {} (allowed_builds in its host.toml)",
                    self.ctx.cfg.name,
                    repo.full_name()
                ),
                ImageWant::Image(image) => format!(
                    "{} doesn't run {image} (allowed_images in its host.toml)",
                    self.ctx.cfg.name
                ),
                ImageWant::Default => format!("{} can't take the session", self.ctx.cfg.name),
            });
        }
        if let Some(existing) = self.sessions.get(&id) {
            let winding_down = existing
                .report
                .lock()
                .map(|r| r.status.is_terminal() || r.status == SessionStatus::Stopping)
                .unwrap_or(false);
            if winding_down {
                // A resume while the last run still shuts down: start it right after.
                let _ = existing.tx.send(SessionCmd::Superseded);
                self.pending_starts.insert(id, spec);
            }
            return Ok(());
        }
        if let Some(waiting) = self.pending_starts.get_mut(&id) {
            *waiting = spec;
            return Ok(());
        }
        // Its driver can't start sandboxes, nor start the one a session has:
        // it takes none. The control plane sends none, but it learns of the
        // driver from heartbeats; the next one comes now (`serve`).
        if let Some(why) = self.ctx.driver_problem() {
            return Err(session::not_ready(&self.ctx, &why));
        }
        // Low on disk, it takes only the sessions whose sandboxes it has:
        // they need no new one. The control plane sends no others, but it
        // learns the free disk from heartbeats, which come every 15 s.
        if self.low_on_disk() && !self.has_stopped_sandbox(&id) {
            return Err(fctl_domain::schedule::low_on_disk(
                &self.ctx.cfg.name,
                &self.below(),
            ));
        }
        let waiting = self
            .pending_starts
            .keys()
            .filter(|id| !self.sessions.contains_key(*id))
            .count();
        // Sessions whose microVMs are suspended make room: the one
        // suspended longest goes as a new one needs it.
        let suspended: Vec<(String, i64)> = self
            .sessions
            .iter()
            .filter_map(|(id, h)| {
                let since = h.report.lock().ok()?.suspended_since?;
                Some((id.as_str().to_owned(), since))
            })
            .collect();
        let running = self.sessions.len() - suspended.len();
        if (running + waiting) as u32 >= self.capacity() {
            return Err(fctl_domain::schedule::AT_CAPACITY.into());
        }
        // Only one whose snapshot was saved lets its microVM go (losing
        // nothing), and only once a suspension: one already asked holds no
        // room for this.
        if let Some(d) = self.ctx.driver.lambda() {
            let weighed = weigh_suspended(&suspended, &mut self.letting_go, |s| {
                d.checkpointed(&sandbox_name(s))
            });
            if d.full()
                && let Some(longest) = fctl_domain::microvm::make_room(&weighed)
                && let Some(h) = self.sessions.get(&SessionId(longest.clone()))
                && let Some((_, since)) = suspended.iter().find(|(s, _)| *s == longest)
            {
                tracing::info!("{longest}'s microVM goes to make room for {id}'s");
                let _ = h.tx.send(SessionCmd::LetGo);
                self.letting_go.insert(SessionId(longest), *since);
            }
        }
        if self.busy.contains_key(&sandbox_name(id.as_str())) {
            tracing::info!("{id} starts once its sandbox is stopped or removed");
            self.pending_starts.insert(id, spec);
            return Ok(());
        }
        if self.waits_for_caches(&spec) {
            tracing::info!("{id} starts once its project's package caches are measured or emptied");
            self.pending_starts.insert(id, spec);
            return Ok(());
        }
        tracing::info!("starting {id}: {}", spec.title);
        self.spawn_session(spec);
        Ok(())
    }

    fn stop_session(&mut self, session_id: SessionId, reason: StopReason, destroy: bool) {
        if let Some(h) = self.sessions.get(&session_id) {
            let _ = h.tx.send(SessionCmd::Stop { reason, destroy });
            return;
        }
        // Not running here: a start that waits for its sandbox is called
        // off, and a leftover sandbox is stopped in the background.
        self.pending_starts.remove(&session_id);
        let name = sandbox_name(session_id.as_str());
        self.hold(&name);
        let (ctx, chores) = (self.ctx.clone(), self.chores_tx.clone());
        tokio::spawn(async move {
            let sb = ctx.driver.handle(&name);
            let (stopped, removed) = ctx.driver.finish(&sb, destroy).await;
            if let Err(e) = stopped {
                tracing::warn!("stopping {name}: {e:#}");
            }
            if let Err(e) = removed {
                tracing::warn!("removing {name}: {e:#}");
            }
            let ended = HostToFleet::SessionEnded {
                session_id,
                status: SessionStatus::Stopped,
                reason: Some("Stopped".into()),
                run_id: None,
            };
            let _ = chores.send(Chore::Stopped { name, ended });
        });
    }
}

/// Removes the sandbox images that sessions no longer start from, saying
/// which in the log.
async fn clean_up_images(ctx: &HostCtx) {
    for name in refresh::clean_up(&ctx.driver, &ctx.cfg).await {
        let what = refresh::describe(&name);
        tracing::info!("removed {what}: sessions no longer start from it");
    }
}

/// Measures the free disk where sandboxes are, now and then, in the
/// background, and tells the daemon: every [`DISK_EVERY`], or
/// [`DISK_LOW_EVERY`] below the floor, so that sandboxes pause before the
/// disk is full; inside the Docker VM, where measuring starts a container,
/// every [`FACTS_EVERY`].
fn watch_disk(ctx: Arc<HostCtx>, chores: mpsc::UnboundedSender<Chore>) {
    tokio::spawn(async move {
        loop {
            let free_mb = ctx.disk_free_mb().await;
            if chores.send(Chore::Disk(free_mb)).is_err() {
                return;
            }
            let every = match ctx.disk_spot() {
                DiskSpot::DockerVm => FACTS_EVERY,
                DiskSpot::Dir(_) if disk::low(free_mb, ctx.cfg.min_free_disk_mb()) => {
                    DISK_LOW_EVERY
                }
                DiskSpot::Dir(_) => DISK_EVERY,
            };
            tokio::time::sleep(every).await;
        }
    });
}

/// Probes the drivers and measures what sandboxes run on every `period`, in
/// the background, and every [`NOT_READY_EVERY`] while the driver it uses
/// isn't ready: once someone starts Docker, say, the control plane hears it
/// soon, and starts the sessions that wait. Between those, it probes the
/// driver it uses alone every [`DRIVER_EVERY`], so that a Docker that stops
/// shows soon too. It tells the daemon when that driver becomes ready or
/// stops being, so that it says so now. One probe runs at a time: a Docker
/// that hangs holds the next one back.
fn refresh_facts_every(ctx: Arc<HostCtx>, period: Duration, chores: mpsc::UnboundedSender<Chore>) {
    tokio::spawn(async move {
        let mut probed = Probed::now();
        loop {
            // It looks every NOT_READY_EVERY, since a session or a sign-in
            // that couldn't make its sandbox may have found the driver not
            // ready since the last probe (`HostCtx::recheck_driver`).
            tokio::time::sleep(NOT_READY_EVERY.min(period)).await;
            if probe_due(&ctx, &mut probed, period).await && chores.send(Chore::Drivers).is_err() {
                return;
            }
        }
    });
}

/// When the host last probed its drivers: all of them, with what sandboxes
/// run on (`HostCtx::refresh_facts`), and the one it uses.
struct Probed {
    all: tokio::time::Instant,
    driver: tokio::time::Instant,
}

impl Probed {
    fn now() -> Self {
        let now = tokio::time::Instant::now();
        Self {
            all: now,
            driver: now,
        }
    }
}

/// What the host probes now.
#[derive(Debug, PartialEq, Eq)]
enum Probe {
    /// Every driver, with what sandboxes run on.
    All,
    /// Only the driver it uses.
    Driver,
}

/// Probes what is due (`probe_now`), and says whether the driver the host
/// uses became ready or stopped being.
async fn probe_due(ctx: &HostCtx, probed: &mut Probed, period: Duration) -> bool {
    let ready = ctx.driver_problem().is_none();
    let Some(probe) = probe_now(ready, probed.all.elapsed(), probed.driver.elapsed(), period)
    else {
        return false;
    };
    let before = ctx.driver_problem();
    let now = tokio::time::Instant::now();
    probed.driver = now;
    match probe {
        Probe::All => {
            probed.all = now;
            ctx.refresh_facts().await;
        }
        Probe::Driver => {
            ctx.recheck_driver().await;
        }
    }
    let after = ctx.driver_problem();
    if after == before {
        return false;
    }
    match &after {
        Some(why) => tracing::warn!(
            "the {} driver isn't ready: {why}; it takes no sessions until it is",
            ctx.driver.name()
        ),
        None => tracing::info!(
            "the {} driver is ready again; it takes sessions",
            ctx.driver.name()
        ),
    }
    true
}

/// What the host probes now, `all` since it last probed every driver and
/// `driver` since it last probed the one it uses: every driver every
/// `period` while the one it uses is `ready`, else every
/// [`NOT_READY_EVERY`]; and between those, while it is ready, the one it
/// uses every [`DRIVER_EVERY`].
fn probe_now(ready: bool, all: Duration, driver: Duration, period: Duration) -> Option<Probe> {
    if !ready {
        return (all >= NOT_READY_EVERY.min(period)).then_some(Probe::All);
    }
    if all >= period {
        Some(Probe::All)
    } else if driver >= DRIVER_EVERY.min(period) {
        Some(Probe::Driver)
    } else {
        None
    }
}

fn jitter(d: Duration) -> Duration {
    let ms = d.as_millis() as u64;
    let r = fctl_domain::random_bytes::<2>();
    let spread = (u16::from_le_bytes(r) as u64 % (ms / 4 + 1)) as i64 - (ms / 8) as i64;
    Duration::from_millis((ms as i64 + spread).max(100) as u64)
}

/// Fires on SIGTERM or SIGINT. It listens from the start, so that a signal
/// that comes while the daemon is busy elsewhere is not lost.
fn shutdown_signal() -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        signalled().await;
        let _ = tx.send(());
    });
    rx
}

/// Signalled to stop: SIGTERM, or Ctrl-C (SIGINT).
pub async fn signalled() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let (Ok(mut term), Ok(mut int)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) {
            tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// On macOS, keeps the machine from idle-sleeping while the daemon runs.
fn keep_awake() -> Option<std::process::Child> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let pid = std::process::id().to_string();
    match std::process::Command::new("caffeinate")
        .args(["-i", "-s", "-w", &pid])
        .spawn()
    {
        Ok(child) => {
            tracing::info!("holding a no-idle-sleep assertion (caffeinate)");
            Some(child)
        }
        Err(e) => {
            tracing::warn!("caffeinate unavailable: {e}");
            None
        }
    }
}

/// Where this host's fctl is, when it updates itself, or why it doesn't:
/// `host.toml` turns that off, Homebrew installed fctl, or its directory
/// can't be written to.
fn updates_itself(cfg: &HostConfig) -> Result<update::Install, String> {
    if !cfg.auto_update {
        return Err("auto_update = false in host.toml: `fctl self update` updates it".into());
    }
    let install = update::Install::here().map_err(|e| format!("{e:#}"))?;
    match install.blocked() {
        Some(why) => Err(why.to_string()),
        None => Ok(install),
    }
}

/// The sessions whose microVMs are suspended, as the host weighs letting
/// one go to make room for a new session. Drops the asks that no longer
/// hold first: those whose session's run ended, or that resumed since they
/// were asked (a session that resumes as it is asked declines).
fn weigh_suspended(
    suspended: &[(String, i64)],
    asked: &mut HashMap<SessionId, i64>,
    checkpointed: impl Fn(&str) -> bool,
) -> Vec<fctl_domain::microvm::Suspended> {
    asked.retain(|s, asked_in| {
        suspended
            .iter()
            .any(|(id, since)| id == s.as_str() && since == asked_in)
    });
    suspended
        .iter()
        .map(|(s, since)| fctl_domain::microvm::Suspended {
            session: s.clone(),
            since: *since,
            checkpointed: checkpointed(s),
            asked: asked.get(&SessionId(s.clone())) == Some(since),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    const GIB: u64 = 1024;
    const MINUTE: i64 = 60_000;

    #[test]
    fn an_ask_to_make_room_holds_for_one_suspension_of_a_running_session() {
        let mut asked: HashMap<SessionId, i64> = HashMap::new();
        asked.insert(SessionId("ses_a".into()), 100);
        asked.insert(SessionId("ses_b".into()), 100);
        asked.insert(SessionId("ses_gone".into()), 100);
        // ses_a still suspended since it was asked; ses_b resumed and
        // suspended again; ses_gone's run ended.
        let suspended = [("ses_a".to_owned(), 100), ("ses_b".to_owned(), 300)];
        let weighed = weigh_suspended(&suspended, &mut asked, |_| true);
        let asked_now: Vec<(&str, bool)> = weighed
            .iter()
            .map(|w| (w.session.as_str(), w.asked))
            .collect();
        assert_eq!(asked_now, [("ses_a", true), ("ses_b", false)]);
        assert_eq!(asked.len(), 1);
        assert!(asked.contains_key(&SessionId("ses_a".into())));
    }

    /// A process-driver daemon whose data directory has stopped session
    /// sandboxes, each stopped `minutes` ago.
    /// A machine that retires once idle drains first, but only once
    /// nothing has run for the whole while, never while a session runs, and
    /// never while its runner waits for approval.
    #[tokio::test(start_paused = true)]
    async fn an_idle_machine_starts_retiring_once_nothing_ran_for_the_while() -> Result<()> {
        let (_dir, mut d) = daemon_where(&[], |c| {
            c.retire_idle_minutes = 20;
            c.retire_command = Some("true".into());
            // Nothing answers: the drain fails, which keeps the runner.
            c.server = "http://127.0.0.1:9".into();
        })
        .await?;
        let minutes = |m: u64| tokio::time::advance(Duration::from_secs(m * 60));
        d.check_idle();
        minutes(19).await;
        d.check_idle();
        assert_eq!(d.retiring, None);
        // Connected again after an outage, which no heartbeat watched: the
        // while starts again.
        d.connected();
        minutes(2).await;
        d.check_idle();
        assert_eq!(d.retiring, None);
        // A session in between starts the while again.
        running(&mut d, "ses_1");
        d.check_idle();
        minutes(25).await;
        d.check_idle();
        assert_eq!(d.retiring, None);
        d.sessions.clear();
        d.check_idle();
        minutes(10).await;
        d.check_idle();
        assert_eq!(d.retiring, None);
        // Waiting for approval, it waits for its admins.
        d.waiting_for_approval = true;
        minutes(10).await;
        d.check_idle();
        assert_eq!(d.retiring, None);
        d.waiting_for_approval = false;
        d.check_idle();
        assert_eq!(d.retiring, Some(Retiring::Draining));
        // The control plane didn't answer before it knew the runner: it
        // stays, and waits a while again.
        d.on_chore(Chore::RetireDrained(Err(("unreachable".into(), None))));
        assert_eq!((d.retiring, d.owe_undrain), (None, false));
        d.check_idle();
        assert_eq!(d.retiring, None);
        let ours = retire::Drained {
            before: false,
            enrolled: true,
        };
        // While it retires, sessions the control plane still sends are
        // declined: it starts them elsewhere.
        d.retiring = Some(Retiring::Draining);
        d.on_fleet(FleetToHost::StartSession {
            spec: spec("ses_late")?,
        });
        assert!(d.sessions.is_empty());
        assert!(matches!(
            d.outbox.back(),
            Some(HostToFleet::StartResult {
                accepted: false,
                ..
            })
        ));
        // So are Claude sign-ins, which the control plane passes on.
        d.on_fleet(FleetToHost::ClaudeLoginStart {
            job_id: LoginJobId("ljb_late".into()),
            user: fctl_proto::session::UserRef {
                id: fctl_proto::UserId("usr_ada".into()),
                name: "Ada".into(),
                avatar_url: None,
            },
        });
        assert!(d.logins.is_empty());
        assert!(matches!(
            d.outbox.back(),
            Some(HostToFleet::ClaudeLogin {
                update: ClaudeLoginUpdate::Failed {
                    unready: Some(true),
                    ..
                },
                ..
            })
        ));
        // The drain failed after the runner was known: it may have
        // happened, so the runner takes sessions again, asked until heard.
        d.on_chore(Chore::RetireDrained(Err(("timed out".into(), Some(ours)))));
        assert_eq!((d.retiring, d.owe_undrain), (None, true));
        assert!(d.undraining);
        d.on_chore(Chore::Undrained(Err("unreachable".into())));
        assert!(d.owe_undrain && !d.undraining);
        // It doesn't retire meanwhile, and asks again at the next beat.
        minutes(30).await;
        d.check_idle();
        assert!(d.undraining && d.retiring.is_none());
        d.on_chore(Chore::Undrained(Ok(())));
        assert!(!d.owe_undrain);
        // Drained with a session the control plane sent meanwhile: it stays.
        d.retiring = Some(Retiring::Draining);
        d.on_chore(Chore::RetireDrained(Ok((ours, 1))));
        assert_eq!((d.retiring, d.owe_undrain), (None, true));
        d.on_chore(Chore::Undrained(Ok(())));
        // So with a sign-in that began before it drained.
        let (tx, _rx) = mpsc::unbounded_channel();
        d.logins.insert(LoginJobId("ljb_early".into()), tx);
        d.retiring = Some(Retiring::Draining);
        d.on_chore(Chore::RetireDrained(Ok((ours, 0))));
        assert_eq!((d.retiring, d.owe_undrain), (None, true));
        d.on_chore(Chore::Undrained(Ok(())));
        d.logins.clear();
        // Drained and idle: the command runs.
        let theirs = retire::Drained {
            before: true,
            enrolled: true,
        };
        d.retiring = Some(Retiring::Draining);
        d.on_chore(Chore::RetireDrained(Ok((theirs, 0))));
        assert_eq!(d.retiring, Some(Retiring::Running(theirs)));
        // Marked retired before the command, which may take the machine
        // down at once, and a stop signal waits meanwhile.
        let data = d.ctx.cfg.data_dir();
        assert!(retire::retired_marker(&data).exists());
        assert!(!d.may_stop());
        // It failed: the runner stays as drained as it was before, unmarked.
        d.on_chore(Chore::RetireRan {
            result: Err("exit 1".into()),
            drained: theirs,
        });
        assert_eq!((d.retiring, d.owe_undrain), (None, false));
        assert!(!retire::retired_marker(&data).exists());
        assert!(d.may_stop());
        Ok(())
    }

    /// A host that restarts in the middle of a retirement it drained the
    /// runner for takes sessions again.
    #[tokio::test]
    async fn a_retirement_cut_short_by_a_restart_takes_sessions_again() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ours = retire::Drained {
            before: false,
            enrolled: true,
        };
        retire::mark(&retire::marker(dir.path()), &ours)?;
        let cfg = HostConfig {
            driver: "process".into(),
            data_dir: Some(dir.path().to_owned()),
            agent_bin: Some(dir.path().join("fctl-agent")),
            server: "http://127.0.0.1:9".into(),
            ..HostConfig::default()
        };
        let d = Daemon::new(cfg.clone(), "fctl_rt_test".into()).await?;
        assert!(d.owe_undrain);
        // Someone else had drained it: it stays drained.
        retire::mark(
            &retire::marker(dir.path()),
            &retire::Drained {
                before: true,
                ..ours
            },
        )?;
        let d = Daemon::new(cfg, "fctl_rt_test".into()).await?;
        assert!(!d.owe_undrain);
        assert_eq!(retire::marked(&retire::marker(dir.path())), None);
        Ok(())
    }

    /// Outside a pod there is no deletion cost to keep; a refusal stops it
    /// trying.
    #[tokio::test]
    async fn a_refused_pod_cost_stops_trying() -> Result<()> {
        let (_dir, mut d) = daemon_with(&[]).await?;
        assert!(d.pod.is_none());
        d.check_idle();
        assert!(!d.pod_setting);
        d.pod_setting = true;
        d.on_chore(Chore::PodCost(2, Ok(())));
        assert_eq!((d.pod_cost, d.pod_setting), (Some(2), false));
        // One that fails for now waits a minute before it tries again.
        d.pod_setting = true;
        d.on_chore(Chore::PodCost(3, Err(("503".into(), false))));
        assert_eq!(d.pod_cost, Some(2));
        assert!(
            d.pod_retry_at
                .is_some_and(|at| at > tokio::time::Instant::now())
        );
        d.on_chore(Chore::PodCost(3, Ok(())));
        assert_eq!((d.pod_cost, d.pod_retry_at), (Some(3), None));
        Ok(())
    }

    async fn daemon_with(stopped: &[(&str, i64)]) -> Result<(tempfile::TempDir, Daemon)> {
        daemon_where(stopped, |_| {}).await
    }

    /// [`daemon_with`], with `host.toml` as `configure` leaves it.
    async fn daemon_where(
        stopped: &[(&str, i64)],
        configure: impl FnOnce(&mut HostConfig),
    ) -> Result<(tempfile::TempDir, Daemon)> {
        let dir = tempfile::tempdir()?;
        let path = expiry::path(dir.path());
        for (name, minutes) in stopped {
            std::fs::create_dir_all(dir.path().join("sandboxes").join(name))?;
            expiry::note_stopped(&path, name, expiry::now_ms() - minutes * MINUTE)?;
        }
        let mut cfg = HostConfig {
            driver: "process".into(),
            data_dir: Some(dir.path().to_owned()),
            // Named, the process driver is ready wherever the tests run,
            // with fctl-agent on PATH or not: it takes sessions.
            agent_bin: Some(dir.path().join("fctl-agent")),
            ..HostConfig::default()
        };
        configure(&mut cfg);
        Ok((dir, Daemon::new(cfg, "fctl_rt_test".into()).await?))
    }

    /// Gives `project` package caches in the data directory, with a file,
    /// that a session last started with `minutes` ago, and that the host
    /// measured since when `measured`.
    fn cache(dir: &std::path::Path, project: &str, minutes: i64, measured: bool) -> Result<()> {
        let files = caches::dir(dir, project).join("npm/_cacache");
        std::fs::create_dir_all(&files)?;
        std::fs::write(files.join("tarball"), vec![7u8; 64 * 1024])?;
        let path = caches::path(dir);
        let mut records = caches::load(&path);
        let used_at = expiry::now_ms() - minutes * MINUTE;
        records.projects.insert(
            project.into(),
            caches::Record {
                used_at,
                size_mb: measured.then_some(1),
                measured_at: measured.then_some(used_at + 1),
            },
        );
        caches::save(&path, &records)
    }

    /// Notes that `sandbox` was made with `project`'s caches.
    fn mounts(dir: &std::path::Path, sandbox: &str, project: &str) -> Result<()> {
        let path = caches::path(dir);
        let mut records = caches::load(&path);
        records.sandboxes.insert(sandbox.into(), project.into());
        caches::save(&path, &records)
    }

    /// A session of `project`, which shares its package caches.
    fn cached_spec(session_id: &str, project: &str) -> Result<Box<SessionSpec>> {
        let mut spec = spec(session_id)?;
        spec.project.id = fctl_proto::ProjectId(project.into());
        spec.project.settings.package_caches = true;
        Ok(spec)
    }

    /// A session that runs here, as far as the sweep can tell.
    fn running(d: &mut Daemon, session_id: &str) {
        let (tx, _rx) = mpsc::unbounded_channel();
        let report = Arc::new(std::sync::Mutex::new(session::Report {
            status: SessionStatus::Running,
            suspended_since: None,
            agent_seq: 0,
        }));
        d.sessions
            .insert(SessionId(session_id.into()), SessionHandle { tx, report });
    }

    /// Runs the sweep under way to its end, as if the disk had
    /// `free_after(n)` MiB free after its `n`th removal: what it removed,
    /// in order.
    async fn finish_sweep(
        d: &mut Daemon,
        free_after: impl Fn(usize) -> u64,
    ) -> Result<Vec<String>> {
        let mut removed = Vec::new();
        while d.sweeping {
            let next = tokio::time::timeout(Duration::from_secs(10), d.chores_rx.recv());
            let mut chore = next.await?.context("no more chores")?;
            match &mut chore {
                Chore::Removed { name, free_mb, .. } => {
                    removed.push(name.clone());
                    *free_mb = Some(free_after(removed.len()));
                }
                Chore::Cache {
                    project,
                    result: Ok(CacheDone::Cleared { .. }),
                    free_mb,
                    ..
                } => {
                    removed.push(format!("caches of {project}"));
                    *free_mb = Some(free_after(removed.len()));
                }
                Chore::Cache { free_mb, .. } => *free_mb = d.disk_free_mb,
                _ => {}
            }
            d.on_chore(chore);
        }
        Ok(removed)
    }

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

    const CLAUDE_TOKEN: &str = "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyz0-Xy3Q";

    /// A spec whose Claude connection keeps its token on its owner's
    /// runners: the control plane sends it without one.
    fn spec_on_runners(session_id: &str) -> Result<Box<SessionSpec>> {
        let mut spec = spec(session_id)?;
        spec.credentials.claude = serde_json::from_value(serde_json::json!({
            "id": "crd_kept", "kind": "setup_token", "access_token": "",
            "scopes": ["user:inference"], "on_runners": true
        }))?;
        Ok(spec)
    }

    #[tokio::test]
    async fn heartbeats_say_the_drivers_again_once_they_change() -> Result<()> {
        let (_dir, mut d) = daemon_where(&[], |_| {}).await?;
        // Whether the process driver is ready depends on where fctl-agent
        // is, so the test sets it: ready, then not.
        let set_process = |d: &Daemon, detail: Option<&str>| {
            let mut drivers = d
                .ctx
                .drivers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for info in drivers.iter_mut().filter(|i| i.name == "process") {
                info.available = detail.is_none();
                info.detail = detail.map(Into::into);
            }
            drivers.clone()
        };
        set_process(&d, None);
        let hello = d.hello();
        d.drivers_said = hello.drivers.clone();
        assert_eq!(d.heartbeat().drivers, None);
        assert_eq!(d.ctx.driver_problem(), None);
        // Its driver stops being ready: the next heartbeat says so, once.
        let broken = set_process(&d, Some("the Docker daemon isn't running"));
        assert_eq!(d.heartbeat().drivers, Some(broken));
        assert_eq!(d.heartbeat().drivers, None);
        assert_eq!(
            d.ctx.driver_problem().as_deref(),
            Some("the Docker daemon isn't running")
        );
        // A new connection's hello says them all.
        assert_eq!(
            d.hello()
                .drivers
                .iter()
                .find(|i| i.name == "process")
                .map(|i| i.available),
            Some(false)
        );
        Ok(())
    }

    #[test]
    fn hosts_probe_a_driver_that_isnt_ready_every_30_seconds() {
        let s = Duration::from_secs;
        // Not ready, also when a session or a sign-in found that out
        // between two probes: every driver, every 30 s.
        assert_eq!(
            probe_now(false, s(30), s(30), FACTS_EVERY),
            Some(Probe::All)
        );
        assert_eq!(probe_now(false, s(29), s(29), FACTS_EVERY), None);
        assert_eq!(probe_now(false, s(29), s(90), FACTS_EVERY), None);
        // Never less often than asked.
        assert_eq!(probe_now(false, s(10), s(10), s(10)), Some(Probe::All));
    }

    #[test]
    fn hosts_probe_a_ready_driver_every_minute_and_every_driver_every_five() {
        let s = Duration::from_secs;
        // Every driver, every five minutes.
        assert_eq!(
            probe_now(true, s(300), s(60), FACTS_EVERY),
            Some(Probe::All)
        );
        assert_eq!(probe_now(true, s(300), s(0), FACTS_EVERY), Some(Probe::All));
        // Between those, the one it uses, every minute.
        assert_eq!(probe_now(true, s(30), s(30), FACTS_EVERY), None);
        assert_eq!(probe_now(true, s(59), s(59), FACTS_EVERY), None);
        assert_eq!(
            probe_now(true, s(60), s(60), FACTS_EVERY),
            Some(Probe::Driver)
        );
        assert_eq!(
            probe_now(true, s(240), s(60), FACTS_EVERY),
            Some(Probe::Driver)
        );
        assert_eq!(probe_now(true, s(240), s(30), FACTS_EVERY), None);
        // Never less often than asked.
        assert_eq!(probe_now(true, s(10), s(10), s(10)), Some(Probe::All));
    }

    #[tokio::test]
    async fn a_driver_that_stops_between_two_full_probes_reaches_the_next_heartbeat() -> Result<()>
    {
        use crate::driver::container::Flavor;
        use crate::driver::fake::FakeCli;
        let (_dir, mut d) = daemon_where(&[], |_| {}).await?;
        // It runs sandboxes on Docker, which answers.
        let cli = FakeCli::new(&[], &[])?;
        let mut cfg = d.ctx.cfg.clone();
        cfg.driver = "docker".into();
        d.ctx = Arc::new(HostCtx::new(
            cfg,
            cli.host_driver(Flavor::Docker),
            "fctl_rt_test".into(),
        ));
        *d.ctx
            .drivers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = vec![d.ctx.driver.probe().await];
        assert_eq!(d.ctx.driver_problem(), None);
        d.drivers_said = d.hello().drivers;
        assert_eq!(d.heartbeat().drivers, None);
        // It probed them all a minute ago, as it started.
        let ago = |secs| {
            tokio::time::Instant::now()
                .checked_sub(Duration::from_secs(secs))
                .context("too soon after boot")
        };
        let mut probed = Probed {
            all: ago(60)?,
            driver: ago(60)?,
        };
        // Docker answers its probe: nothing changes, and nothing is due for
        // another minute.
        let calls = cli.calls().len();
        assert!(!probe_due(&d.ctx, &mut probed, FACTS_EVERY).await);
        assert_eq!(d.heartbeat().drivers, None);
        assert!(cli.calls().len() > calls);
        let calls = cli.calls().len();
        assert!(!probe_due(&d.ctx, &mut probed, FACTS_EVERY).await);
        assert_eq!(cli.calls().len(), calls);
        // Then Docker stops, four minutes before the next full probe: the
        // next probe of the driver alone finds it…
        cli.refuse(
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
        )?;
        probed.driver = ago(60)?;
        assert!(probe_due(&d.ctx, &mut probed, FACTS_EVERY).await);
        // …and the next heartbeat says so (`serve` sends it at once).
        assert!(d.ctx.drivers_differ(&d.drivers_said));
        let drivers = d
            .heartbeat()
            .drivers
            .context("no drivers in the heartbeat")?;
        let docker = drivers
            .iter()
            .find(|i| i.name == "docker")
            .context("no docker driver")?;
        assert!(!docker.available);
        let why = docker.detail.clone().unwrap_or_default();
        assert!(why.starts_with("the Docker daemon isn't running"), "{why}");
        assert_eq!(d.heartbeat().drivers, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_host_whose_driver_isnt_ready_takes_no_session_and_hands_back_those_it_couldnt_start()
    -> Result<()> {
        // It keeps no Claude token, which declines one kind of session.
        let tokens = tempfile::tempdir()?;
        let none = tokens.path().join("claude-token");
        let (_dir, mut d) = daemon_where(&[], move |cfg| {
            cfg.name = "studio".into();
            cfg.claude_token_file = Some(none);
        })
        .await?;
        assert!(
            d.hello()
                .features
                .iter()
                .any(|f| f == fctl_proto::runner::FEATURE_DRIVERS)
        );
        // The process driver is ready when fctl-agent is found: the test
        // says whether it is.
        let set_process = |d: &Daemon, detail: Option<&str>| {
            let mut drivers = d
                .ctx
                .drivers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for info in drivers.iter_mut().filter(|i| i.name == "process") {
                info.available = detail.is_none();
                info.detail = detail.map(Into::into);
            }
        };
        set_process(&d, None);
        d.drivers_said = d.hello().drivers;
        assert!(!d.ctx.drivers_differ(&d.drivers_said));
        // It stops being ready: the control plane hears at once…
        let why = "fctl-agent was not found next to fctl or on PATH";
        set_process(&d, Some(why));
        assert!(d.ctx.drivers_differ(&d.drivers_said));
        // …and until it has, the host declines what it sends, saying it is
        // for its driver.
        d.on_fleet(FleetToHost::StartSession {
            spec: spec("ses_01NEW")?,
        });
        let refused = format!("studio's process driver isn't ready: {why}");
        assert_eq!(
            d.outbox.drain(..).collect::<Vec<_>>(),
            [HostToFleet::StartResult {
                session_id: SessionId("ses_01NEW".into()),
                accepted: false,
                error: Some(refused.clone()),
                unready: Some(true),
            }]
        );
        assert!(d.sessions.is_empty() && d.pending_starts.is_empty());
        // Declined for something else, it doesn't say so.
        d.on_fleet(FleetToHost::StartSession {
            spec: spec_on_runners("ses_01KEPT")?,
        });
        assert!(matches!(
            d.outbox.pop_front(),
            Some(HostToFleet::StartResult {
                accepted: false,
                unready: None,
                ..
            })
        ));
        // A run that couldn't make its sandbox for that goes back to the
        // queue: declined, with no end of a run to report.
        running(&mut d, "ses_01BACK");
        d.on_session_event(SessionEvent::HandedBack {
            session_id: SessionId("ses_01BACK".into()),
            reason: refused.clone(),
            unready: true,
        });
        assert!(d.sessions.is_empty());
        assert_eq!(
            d.outbox.drain(..).collect::<Vec<_>>(),
            [HostToFleet::StartResult {
                session_id: SessionId("ses_01BACK".into()),
                accepted: false,
                error: Some(refused),
                unready: Some(true),
            }]
        );
        // So does one that couldn't for something else, not saying it is
        // for the driver: the control plane starts it on another runner.
        running(&mut d, "ses_01PULL");
        let pull = "ghcr.io/acme/agent:1 is not on this host and can't be pulled: unauthorized";
        d.on_session_event(SessionEvent::HandedBack {
            session_id: SessionId("ses_01PULL".into()),
            reason: pull.into(),
            unready: false,
        });
        assert!(d.sessions.is_empty());
        assert_eq!(
            d.outbox.drain(..).collect::<Vec<_>>(),
            [HostToFleet::StartResult {
                session_id: SessionId("ses_01PULL".into()),
                accepted: false,
                error: Some(pull.into()),
                unready: None,
            }]
        );
        // Ready again: it takes sessions.
        set_process(&d, None);
        d.hold("fctl-ses-01next");
        assert_eq!(d.start_session(spec("ses_01NEXT")?), Ok(()));
        Ok(())
    }

    #[tokio::test]
    async fn a_new_connection_hears_no_heartbeat_older_than_its_hello() -> Result<()> {
        let (_dir, mut d) = daemon_where(&[], |_| {}).await?;
        // A heartbeat, saying the drivers changed, waits with a decline for
        // a connection: the last one dropped.
        d.drivers_said.clear();
        let beat = d.heartbeat();
        assert!(beat.drivers.is_some());
        let declined = HostToFleet::StartResult {
            session_id: SessionId("ses_01WAIT".into()),
            accepted: false,
            error: Some("the host is at capacity".into()),
            unready: None,
        };
        d.outbox.push_back(HostToFleet::Heartbeat(beat));
        d.outbox.push_back(declined.clone());
        // The next connection's hello says the drivers as they are now, and
        // the heartbeat goes; what else waited is still sent.
        let hello = d.greet();
        assert_eq!(d.drivers_said, hello.drivers);
        assert_eq!(d.outbox.drain(..).collect::<Vec<_>>(), [declined]);
        Ok(())
    }

    #[tokio::test]
    async fn a_sign_in_that_found_the_driver_not_ready_comes_after_a_heartbeat_that_says_so()
    -> Result<()> {
        let (_dir, mut d) = daemon_where(&[], |_| {}).await?;
        let set_process = |d: &Daemon, detail: Option<&str>| {
            let mut drivers = d
                .ctx
                .drivers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for info in drivers.iter_mut().filter(|i| i.name == "process") {
                info.available = detail.is_none();
                info.detail = detail.map(Into::into);
            }
            drivers.clone()
        };
        set_process(&d, None);
        d.drivers_said = d.hello().drivers;
        let failed = |unready| HostToFleet::ClaudeLogin {
            job_id: LoginJobId("lgn_01".into()),
            update: ClaudeLoginUpdate::Failed {
                error: "Starting a sandbox on studio: no room".into(),
                unready,
            },
        };
        // Failed for another reason: it goes as it is.
        d.on_login(failed(None));
        assert_eq!(d.outbox.drain(..).collect::<Vec<_>>(), [failed(None)]);
        // The sign-in probed the driver again and found it not ready: the
        // control plane hears that first, rather than at the next beat.
        let broken = set_process(&d, Some("the Docker daemon isn't running"));
        d.on_login(failed(Some(true)));
        let sent: Vec<_> = d.outbox.drain(..).collect();
        let [HostToFleet::Heartbeat(hb), login] = &sent[..] else {
            anyhow::bail!("{sent:?}");
        };
        assert_eq!(hb.drivers, Some(broken));
        assert_eq!(*login, failed(Some(true)));
        // Said once.
        assert_eq!(d.heartbeat().drivers, None);
        Ok(())
    }

    #[tokio::test]
    async fn sessions_on_a_token_kept_here_get_it_and_others_keep_theirs() -> Result<()> {
        let tokens = tempfile::tempdir()?;
        let file = tokens.path().join("claude-token");
        let kept = file.clone();
        let (_dir, mut d) = daemon_where(&[], move |cfg| {
            cfg.name = "studio-mac".into();
            cfg.claude_token_file = Some(kept);
        })
        .await?;
        // It says it can keep one, and that it keeps none.
        assert_eq!(d.hello().claude_token, Some(Default::default()));
        let refused = d
            .start_session(spec_on_runners("ses_01KEPT")?)
            .err()
            .unwrap_or_default();
        assert_eq!(
            refused,
            "studio-mac keeps no Claude token: run `fctl host claude set-token` on it"
        );
        // Saved while it runs: its next heartbeat says so, and sessions get it.
        claude_token::save(&file, CLAUDE_TOKEN)?;
        assert!(d.heartbeat().claude_token.is_some_and(|t| t.kept()));
        assert!(d.hello().claude_token.is_some_and(|t| t.kept()));
        d.hold("fctl-ses-01kept");
        d.hold("fctl-ses-01else");
        assert_eq!(d.start_session(spec_on_runners("ses_01KEPT")?), Ok(()));
        assert_eq!(d.start_session(spec("ses_01ELSE")?), Ok(()));
        let token_of = |d: &Daemon, id: &str| {
            d.pending_starts
                .get(&SessionId(id.into()))
                .map(|s| s.credentials.claude.access_token.clone())
        };
        assert_eq!(token_of(&d, "ses_01KEPT").as_deref(), Some(CLAUDE_TOKEN));
        // A session on a token the control plane keeps runs on that one.
        assert_eq!(token_of(&d, "ses_01ELSE").as_deref(), Some("a"));
        Ok(())
    }

    #[tokio::test]
    async fn fresh_credentials_for_a_token_kept_here_come_from_here() -> Result<()> {
        let tokens = tempfile::tempdir()?;
        let file = tokens.path().join("claude-token");
        let kept = file.clone();
        let (_dir, mut d) =
            daemon_where(&[], move |cfg| cfg.claude_token_file = Some(kept)).await?;
        let sid = SessionId("ses_01KEPT".into());
        let (tx, mut rx) = mpsc::unbounded_channel();
        d.sessions.insert(
            sid.clone(),
            SessionHandle {
                tx,
                report: Arc::new(std::sync::Mutex::new(session::Report {
                    status: SessionStatus::Running,
                    suspended_since: None,
                    agent_seq: 0,
                })),
            },
        );
        let placeholder = spec_on_runners("ses_01KEPT")?.credentials.claude;
        let mut answer = |d: &mut Daemon, request: &str| {
            d.pending_creds
                .insert(request.into(), (sid.clone(), format!("agent-{request}")));
            d.on_fleet(FleetToHost::Credential {
                request_id: request.into(),
                claude: Some(placeholder.clone()),
                github: None,
                github_read: None,
                error: None,
            });
            rx.try_recv().ok()
        };
        // Replaced on the runner since the session started: it gets the new one.
        claude_token::save(&file, CLAUDE_TOKEN)?;
        let Some(SessionCmd::Credentials { claude, error, .. }) = answer(&mut d, "h1") else {
            anyhow::bail!("no credentials for the agent");
        };
        assert_eq!(
            claude.map(|c| c.access_token).as_deref(),
            Some(CLAUDE_TOKEN)
        );
        assert_eq!(error, None);
        // Removed: the agent hears why, and gets no empty token.
        claude_token::remove(&file)?;
        let Some(SessionCmd::Credentials { claude, error, .. }) = answer(&mut d, "h2") else {
            anyhow::bail!("no answer for the agent");
        };
        assert_eq!(claude, None);
        assert!(error.is_some_and(|e| e.contains("keeps no Claude token")));
        Ok(())
    }

    #[tokio::test]
    async fn a_low_disk_removes_stopped_sandboxes_oldest_first_until_there_is_room() -> Result<()> {
        let (newest, oldest, middle, held) = (
            "fctl-ses-01ccc",
            "fctl-ses-01aaa",
            "fctl-ses-01bbb",
            "fctl-ses-01ddd",
        );
        let (dir, mut d) =
            daemon_with(&[(newest, 1), (oldest, 30), (middle, 10), (held, 20)]).await?;
        // A chore stops that one: it waits for the next sweep.
        d.hold(held);
        // 17 GiB free, below the 20 GiB it keeps: a sweep starts.
        d.on_chore(Chore::Disk(Some(17 * GIB)));
        assert!(d.sweeping && d.low_on_disk());
        let removed = finish_sweep(&mut d, |n| [19, 21][n - 1] * GIB).await?;
        // Two make room; the newest stays, for a resume.
        assert_eq!(removed, [oldest, middle]);
        assert!(!d.low_on_disk() && d.removable);
        let sandboxes = dir.path().join("sandboxes");
        assert!(sandboxes.join(newest).is_dir() && sandboxes.join(held).is_dir());
        assert!(!sandboxes.join(oldest).exists() && !sandboxes.join(middle).exists());
        let stopped = expiry::load(&expiry::path(dir.path()));
        assert_eq!(
            stopped.keys().map(String::as_str).collect::<Vec<_>>(),
            [newest, held]
        );
        Ok(())
    }

    #[tokio::test]
    async fn with_nothing_left_to_remove_only_sessions_with_a_sandbox_here_start() -> Result<()> {
        let (_dir, mut d) = daemon_with(&[("fctl-ses-01aaa", 30)]).await?;
        d.on_chore(Chore::Disk(Some(10 * GIB)));
        let removed = finish_sweep(&mut d, |_| 11 * GIB).await?;
        assert_eq!(removed, ["fctl-ses-01aaa"]);
        assert!(d.low_on_disk() && !d.removable);
        // A new session needs a new sandbox.
        let refused = d
            .start_session(spec("ses_01NEW")?)
            .err()
            .unwrap_or_default();
        assert!(
            refused.ends_with(
                "has 11 GiB of disk free, below the 20 GiB it keeps free (min_free_disk_gb in its host.toml)"
            ),
            "{refused}"
        );
        // Which passes: the control plane tries it here again in a while.
        assert!(fctl_domain::schedule::passes(&refused));
        // One whose sandbox is here resumes in it (once a chore on it ends).
        let path = expiry::path(&d.ctx.cfg.data_dir());
        expiry::note_stopped(&path, "fctl-ses-01own", expiry::now_ms())?;
        d.hold("fctl-ses-01own");
        assert_eq!(d.start_session(spec("ses_01OWN")?), Ok(()));
        assert!(
            d.pending_starts
                .contains_key(&SessionId("ses_01OWN".into()))
        );
        // Measuring again lists nothing while nothing has stopped here…
        d.on_chore(Chore::Disk(Some(11 * GIB)));
        assert!(!d.sweeping);
        // …and a session that stops is one to make room with.
        d.on_session_event(SessionEvent::Ended {
            session_id: SessionId("ses_01EEE".into()),
            status: SessionStatus::Stopped,
            reason: None,
            run_id: None,
        });
        d.on_chore(Chore::Disk(Some(11 * GIB)));
        assert!(d.sweeping);
        finish_sweep(&mut d, |_| 11 * GIB).await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_session_that_stops_during_a_sweep_leaves_one_to_remove() -> Result<()> {
        let (dir, mut d) = daemon_with(&[("fctl-ses-01aaa", 30)]).await?;
        d.on_chore(Chore::Disk(Some(10 * GIB)));
        // The sweep has listed the sandboxes, and removes the one it found…
        let listed = tokio::time::timeout(Duration::from_secs(10), d.chores_rx.recv())
            .await?
            .context("no more chores")?;
        d.on_chore(listed);
        // …when another session stops.
        std::fs::create_dir_all(dir.path().join("sandboxes/fctl-ses-01eee"))?;
        d.on_session_event(SessionEvent::Ended {
            session_id: SessionId("ses_01EEE".into()),
            status: SessionStatus::Stopped,
            reason: None,
            run_id: None,
        });
        assert_eq!(
            finish_sweep(&mut d, |_| 11 * GIB).await?,
            ["fctl-ses-01aaa"]
        );
        // Still low: the next measurement starts a sweep that removes it.
        assert!(d.low_on_disk() && d.removable);
        d.on_chore(Chore::Disk(Some(11 * GIB)));
        assert_eq!(
            finish_sweep(&mut d, |_| 13 * GIB).await?,
            ["fctl-ses-01eee"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn expired_sandboxes_go_whatever_the_disk_has() -> Result<()> {
        let (_dir, mut d) =
            daemon_with(&[("fctl-ses-01old", 100 * 60), ("fctl-ses-01new", 1)]).await?;
        d.on_chore(Chore::Disk(Some(500 * GIB)));
        assert!(!d.sweeping);
        // The hourly sweep.
        d.start_sweep();
        let removed = finish_sweep(&mut d, |_| 500 * GIB).await?;
        assert_eq!(removed, ["fctl-ses-01old"]);
        assert!(d.removable);
        Ok(())
    }

    #[tokio::test]
    async fn a_low_disk_empties_package_caches_before_it_removes_stopped_sandboxes() -> Result<()> {
        let (dir, mut d) = daemon_with(&[("fctl-ses-01old", 30), ("fctl-ses-01new", 1)]).await?;
        cache(dir.path(), "prj_recent", 10, true)?;
        cache(dir.path(), "prj_least", 60, true)?;
        d.on_chore(Chore::Disk(Some(17 * GIB)));
        let removed = finish_sweep(&mut d, |n| [18, 19, 21][n - 1] * GIB).await?;
        // The caches used least recently first, then the sandbox stopped
        // longest; the newest sandbox stays, for a resume.
        assert_eq!(
            removed,
            [
                "caches of prj_least",
                "caches of prj_recent",
                "fctl-ses-01old"
            ]
        );
        assert!(!caches::dir(dir.path(), "prj_least").exists());
        assert!(caches::load(&caches::path(dir.path())).projects.is_empty());
        assert!(dir.path().join("sandboxes/fctl-ses-01new").is_dir());
        Ok(())
    }

    #[tokio::test]
    async fn caches_in_use_stay_and_sessions_wait_while_theirs_are_emptied() -> Result<()> {
        // On a low disk, only sessions whose sandboxes are here resume.
        let (dir, mut d) = daemon_with(&[("fctl-ses-01wait", 5)]).await?;
        cache(dir.path(), "prj_busy", 60, true)?;
        cache(dir.path(), "prj_idle", 10, true)?;
        mounts(dir.path(), "fctl-ses-01run", "prj_busy")?;
        running(&mut d, "ses_01RUN");
        d.on_chore(Chore::Disk(Some(17 * GIB)));
        // The sweep lists the caches here, and empties the idle ones…
        let listed = tokio::time::timeout(Duration::from_secs(10), d.chores_rx.recv())
            .await?
            .context("no more chores")?;
        d.on_chore(listed);
        assert!(d.clearing.contains("prj_idle"));
        // …while a session of their project waits.
        let waiting = cached_spec("ses_01WAIT", "prj_idle")?;
        let sandbox = sandbox_name(waiting.session_id.as_str());
        d.hold(&sandbox);
        assert_eq!(d.start_session(waiting.clone()), Ok(()));
        assert!(d.waits_for_caches(&waiting));
        let removed = finish_sweep(&mut d, |_| 18 * GIB).await?;
        assert_eq!(removed, ["caches of prj_idle"]);
        assert!(
            caches::dir(dir.path(), "prj_busy")
                .join("npm/_cacache/tarball")
                .exists()
        );
        // It starts once its sandbox is free too.
        assert!(!d.waits_for_caches(&waiting));
        assert!(d.pending_starts.contains_key(&waiting.session_id));
        Ok(())
    }

    #[tokio::test]
    async fn unused_caches_go_whatever_the_disk_has_unless_a_sandbox_mounts_them() -> Result<()> {
        let day = 24 * 60;
        let (dir, mut d) = daemon_with(&[("fctl-ses-01stop", 60)]).await?;
        cache(dir.path(), "prj_old", 15 * day, true)?;
        cache(dir.path(), "prj_kept", 15 * day, true)?;
        cache(dir.path(), "prj_recent", day, true)?;
        mounts(dir.path(), "fctl-ses-01stop", "prj_kept")?;
        // The hourly sweep.
        d.start_sweep();
        let removed = finish_sweep(&mut d, |_| 500 * GIB).await?;
        assert_eq!(removed, ["caches of prj_kept", "caches of prj_old"]);
        assert!(!caches::dir(dir.path(), "prj_old").exists());
        // The stopped sandbox mounts its directory as it starts.
        let kept = caches::dir(dir.path(), "prj_kept");
        assert!(kept.is_dir() && std::fs::read_dir(&kept)?.next().is_none());
        let records = caches::load(&caches::path(dir.path()));
        assert_eq!(
            records
                .projects
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["prj_kept", "prj_recent"]
        );
        assert!(records.projects["prj_kept"].empty());
        // Emptied, it waits for its sandbox to go; then it goes too.
        d.start_sweep();
        assert!(finish_sweep(&mut d, |_| 500 * GIB).await?.is_empty());
        std::fs::remove_dir_all(dir.path().join("sandboxes/fctl-ses-01stop"))?;
        d.start_sweep();
        assert_eq!(
            finish_sweep(&mut d, |_| 500 * GIB).await?,
            ["caches of prj_kept"]
        );
        assert!(!kept.exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_host_that_keeps_no_caches_removes_those_it_kept() -> Result<()> {
        let (dir, mut d) = daemon_where(&[], |cfg| cfg.max_cache_gb = 0).await?;
        cache(dir.path(), "prj_1", 1, true)?;
        let spec = cached_spec("ses_01NEW", "prj_1")?;
        assert_eq!(
            d.ctx.cache_of(&spec),
            Err(format!(
                "{} keeps no package caches (max_cache_gb = 0 in its host.toml), so this session's package managers download what they need",
                d.ctx.cfg.name
            ))
        );
        d.start_sweep();
        assert_eq!(
            finish_sweep(&mut d, |_| 500 * GIB).await?,
            ["caches of prj_1"]
        );
        assert!(!caches::dir(dir.path(), "prj_1").exists());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn caches_that_grew_past_the_limit_are_emptied() -> Result<()> {
        let (dir, mut d) = daemon_where(&[], |cfg| cfg.max_cache_gb = 1).await?;
        cache(dir.path(), "prj_big", 10, false)?;
        cache(dir.path(), "prj_small", 10, false)?;
        cache(dir.path(), "prj_measured", 10, true)?;
        // 1.1 GiB at once, without writing it.
        let big = caches::dir(dir.path(), "prj_big").join("uv/torch.whl");
        std::fs::create_dir_all(big.parent().context("no parent")?)?;
        let allocated = std::process::Command::new("fallocate")
            .args(["-l", "1100M"])
            .arg(&big)
            .status();
        if !allocated.is_ok_and(|s| s.success()) {
            eprintln!("skipped: fallocate can't allocate here");
            return Ok(());
        }
        d.start_sweep();
        let removed = finish_sweep(&mut d, |_| 500 * GIB).await?;
        assert_eq!(removed, ["caches of prj_big"]);
        let records = caches::load(&caches::path(dir.path()));
        assert!(!records.projects.contains_key("prj_big"));
        // Measured, within the limit; one measured since its last use isn't
        // measured again.
        let small = records.projects["prj_small"];
        assert_eq!(small.size_mb, Some(1));
        assert!(!small.grown());
        assert_eq!(records.projects["prj_measured"].size_mb, Some(1));
        Ok(())
    }

    /// Makes `d` a host that updates itself, whose fctl is in `bin`.
    fn updating_in(d: &mut Daemon, bin: &std::path::Path) {
        d.updates = Some(Updates {
            install: update::Install {
                exe: bin.join("fctl"),
            },
            to: watch::channel(None).0,
            following: false,
        });
    }

    /// The control plane's welcome, from one that runs `version`.
    fn welcome(version: &str) -> FleetToHost {
        FleetToHost::Welcome {
            runner: fctl_proto::session::RunnerRef {
                id: fctl_proto::RunnerId("rnr_1".into()),
                name: "mini".into(),
            },
            heartbeat_secs: 15,
            server_time: 0,
            version: Some(version.into()),
            pending: None,
        }
    }

    /// What the host follows: whether it does, and the version.
    fn following(d: &Daemon) -> (bool, Option<Version>) {
        d.updates
            .as_ref()
            .map_or((false, None), |u| (u.following, *u.to.borrow()))
    }

    /// A session here in `status`, which the test can change.
    fn session_in(
        d: &mut Daemon,
        session_id: &str,
        status: SessionStatus,
    ) -> Arc<std::sync::Mutex<session::Report>> {
        let (tx, _rx) = mpsc::unbounded_channel();
        let report = Arc::new(std::sync::Mutex::new(session::Report {
            status,
            suspended_since: None,
            agent_seq: 0,
        }));
        d.sessions.insert(
            SessionId(session_id.into()),
            SessionHandle {
                tx,
                report: report.clone(),
            },
        );
        report
    }

    #[tokio::test]
    async fn hosts_say_whether_they_update_themselves() -> Result<()> {
        let (_dir, d) = daemon_where(&[], |_| {}).await?;
        assert_eq!(d.hello().auto_update, Some(true));
        let (_dir, d) = daemon_where(&[], |cfg| cfg.auto_update = false).await?;
        assert_eq!(d.hello().auto_update, Some(false));
        Ok(())
    }

    #[tokio::test]
    async fn hosts_follow_the_control_plane_once_it_runs_a_newer_version() -> Result<()> {
        let bin = tempfile::tempdir()?;
        let (_dir, mut d) = daemon_where(&[], |cfg| {
            cfg.download_base = "http://127.0.0.1:9".into();
        })
        .await?;
        updating_in(&mut d, bin.path());
        // Its own version, an older one or none it knows: nothing to do.
        for version in [VERSION, "0.0.1", "next"] {
            d.on_fleet(welcome(version));
            assert_eq!(following(&d), (false, None), "{version}");
        }
        d.on_fleet(welcome("99.0.0"));
        assert_eq!(following(&d), (true, Version::parse("99.0.0")));
        // A control plane that went back to this host's version.
        d.on_fleet(welcome(VERSION));
        assert_eq!(following(&d), (true, None));
        Ok(())
    }

    #[tokio::test]
    async fn hosts_that_dont_update_themselves_follow_nothing() -> Result<()> {
        let (_dir, mut d) = daemon_where(&[], |cfg| cfg.auto_update = false).await?;
        d.on_fleet(welcome("99.0.0"));
        assert!(d.updates.is_none());
        // Its log says the control plane runs a newer one, once, and why it
        // doesn't update to it.
        assert_eq!(d.said_behind, Version::parse("99.0.0"));
        assert_eq!(
            d.manual.as_deref(),
            Some("auto_update = false in host.toml: `fctl self update` updates it")
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_update_waits_until_no_session_is_being_started_or_stopped() -> Result<()> {
        let bin = tempfile::tempdir()?;
        let fctl = bin.path().join("fctl");
        std::fs::write(&fctl, "old")?;
        let (_dir, mut d) = daemon_where(&[], |_| {}).await?;
        updating_in(&mut d, bin.path());
        let newer = Version::parse("99.0.0").context("a version")?;
        if let Some(u) = &d.updates {
            u.to.send_replace(Some(newer));
        }
        let provisioning = session_in(&mut d, "ses_01MAKE", SessionStatus::Provisioning);
        session_in(&mut d, "ses_01WORK", SessionStatus::Running);
        d.downloaded(Ready {
            release: update::Release {
                version: newer,
                files: vec![("fctl".into(), b"new".to_vec())],
            },
            restart: update::Restart::InPlace,
        });
        assert!(d.ready.is_some());
        assert_eq!(
            d.update_waits_for.as_deref(),
            Some("no sandbox is being made, stopped or removed here")
        );
        // Its agent works now, and another session waits to start.
        if let Ok(mut r) = provisioning.lock() {
            r.status = SessionStatus::Running;
        }
        d.pending_starts
            .insert(SessionId("ses_01NEXT".into()), spec("ses_01NEXT")?);
        assert_eq!(d.install_update_if_quiet(), None);
        assert_eq!(
            d.update_waits_for.as_deref(),
            Some("no session waits to start here")
        );
        // A Claude sign-in runs.
        d.pending_starts.clear();
        let (tx, codes) = mpsc::unbounded_channel();
        d.logins.insert(fctl_proto::LoginJobId("lgn_01".into()), tx);
        assert_eq!(d.install_update_if_quiet(), None);
        assert_eq!(
            d.update_waits_for.as_deref(),
            Some("no Claude sign-in runs here")
        );
        assert_eq!(std::fs::read_to_string(&fctl)?, "old");
        // Once it ends, the release goes in while the other sessions work,
        // and the host restarts on it in this process's place.
        drop(codes);
        assert_eq!(
            d.install_update_if_quiet(),
            Some((newer, update::Restart::InPlace, fctl.clone()))
        );
        assert_eq!(std::fs::read_to_string(&fctl)?, "new");
        assert!(d.ready.is_none() && d.logins.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_release_of_a_version_the_control_plane_no_longer_runs_stays_out() -> Result<()> {
        let bin = tempfile::tempdir()?;
        let fctl = bin.path().join("fctl");
        std::fs::write(&fctl, "old")?;
        let (_dir, mut d) = daemon_where(&[], |cfg| {
            cfg.download_base = "http://127.0.0.1:9".into();
        })
        .await?;
        updating_in(&mut d, bin.path());
        d.on_fleet(welcome("99.0.0"));
        session_in(&mut d, "ses_01MAKE", SessionStatus::Provisioning);
        let release = |version: &str| -> Result<Ready> {
            Ok(Ready {
                release: update::Release {
                    version: Version::parse(version).context("a version")?,
                    files: vec![("fctl".into(), version.as_bytes().to_vec())],
                },
                restart: update::Restart::Service,
            })
        };
        d.downloaded(release("99.0.0")?);
        assert!(d.ready.is_some());
        // The control plane went back to this host's version meanwhile.
        d.on_fleet(welcome(VERSION));
        assert!(d.ready.is_none());
        // One downloaded for a version it ran before is dropped too, and
        // the host follows the one it runs.
        d.on_fleet(welcome("99.0.2"));
        d.downloaded(release("99.0.1")?);
        assert!(d.ready.is_none());
        assert_eq!(following(&d), (true, Version::parse("99.0.2")));
        assert_eq!(std::fs::read_to_string(&fctl)?, "old");
        Ok(())
    }
}
