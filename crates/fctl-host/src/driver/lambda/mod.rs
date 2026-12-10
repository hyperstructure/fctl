//! The `lambda` driver: each session in an AWS Lambda microVM of its own
//! (docs/architecture.md#aws-lambda-microvms, ADR 0106).
//!
//! The host runs on a machine that may manage the account's microVMs (or
//! assume a role that may: `[lambda]` in host.toml), and its runner's
//! settings come from the control plane ([`MicrovmSettings`]). A session's
//! sandbox is a microVM: [`LambdaDriver::ensure`] resumes the one it has,
//! takes a warm one, or runs a new one, and the host reaches
//! `fctl-agent microvm-serve` in it through its endpoint ([`link`]) to put
//! fctl-agent in, start it and attach, as it would through Firecracker's
//! vsock. The session's host suspends the microVM once the session has
//! waited with nothing running for the settings' `suspend_after_secs`
//! (crate::session), resumes it for whatever comes for the agent, and lets
//! it go once it has been suspended for `terminate_after_minutes`. A
//! review agent's microVM never suspends, and goes as its run ends
//! (crate::session's `lets_go`).
//!
//! In the background ([`LambdaDriver::upkeep`]) the driver keeps the image
//! ready ([`image`]), keeps `warm` microVMs started and suspended for new
//! sessions, follows its microVMs' states, lets go of those whose session
//! stopped once they have been suspended for long enough, and of those no
//! session or pool needs, and says how they are ([`LambdaDriver::report`]).
//!
//! What it knows of its microVMs is in `lambda/microvms.json` in the data
//! directory, with each one's key (only the host's requests carry it), so
//! that a host that restarts finds them again.

pub mod api;
pub mod image;
pub mod link;
mod zip;

use crate::aws::{self, Keys, Role};
use crate::config::HostConfig;
use crate::driver::{AgentIo, Running, Sandbox, SandboxInfo, SandboxSpec, Socket};
use anyhow::{Context, Result, bail};
use api::Api;
use fctl_domain::microvm::{self as rules, PoolState, WarmVm};
use fctl_proto::Millis;
use fctl_proto::microvm::{
    DRIVER, MAX_LIFETIME_SECS, MicrovmImage, MicrovmImageReport, MicrovmImageStatus,
    MicrovmProblem, MicrovmReport, MicrovmSettings, MicrovmSize, MicrovmState, MicrovmVm,
    RunPayload, SERVE_PORT, microvm_size,
};
use fctl_proto::runner::{DriverInfo, SandboxSize};
use fctl_proto::vm::Exec;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// How long a microVM may take to run, or to resume.
const START_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// How long `microvm-serve` may take to answer once Lambda says it runs.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(90);
/// How long a new session waits for room among the runner's microVMs.
const ROOM_TIMEOUT: Duration = Duration::from_secs(90);
/// How often the background upkeep runs, besides when something nudges it.
const UPKEEP_EVERY: Duration = Duration::from_secs(5);
/// How often it reads every microVM's state from Lambda.
const LIST_EVERY: Duration = Duration::from_secs(30);
/// How often it looks at the image again while it is ready.
const IMAGE_EVERY: Duration = Duration::from_secs(10 * 60);
/// How often it looks at an image that builds.
const BUILDING_EVERY: Duration = Duration::from_secs(15);
/// How long after a failed build it builds again.
const REBUILD_AFTER: Duration = Duration::from_secs(30 * 60);
/// How long the host waits before it tries again to terminate a microVM
/// AWS hasn't let go of.
const GOING_AGAIN: Duration = Duration::from_secs(30);
/// How long a run may go unanswered before the host takes it for one a
/// stop cut short: well past a call's four tries of a minute each.
const UNANSWERED_AFTER: Duration = Duration::from_secs(10 * 60);
/// How long a microVM whose session's run ended may go on unsuspended (it
/// was starting or resuming as the run ended, or its suspend failed) before
/// the upkeep suspends it, or lets it go.
const LOOSE_AFTER: Duration = Duration::from_secs(60);
/// How long the warm pool waits after a warm microVM failed to start before
/// it starts another.
const WARM_AGAIN: Duration = Duration::from_secs(60);
/// How long the upkeep leaves a microVM it has just changed before it takes
/// its absence from a list for gone: a list may not have it yet.
const LISTED_AFTER: Duration = Duration::from_secs(60);

fn now_ms() -> Millis {
    crate::expiry::now_ms()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A microVM, as the host keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Vm {
    /// What the host calls it: its session's sandbox's name, or `warm-…`
    /// while it waits for one.
    name: String,
    /// Lambda's id, once Lambda answered.
    #[serde(default)]
    id: Option<String>,
    /// What `RunMicrovm` was asked with, so that asking again after a
    /// restart runs no second one.
    client_token: String,
    /// The key `microvm-serve` takes the host's requests with.
    key: String,
    #[serde(default)]
    endpoint: Option<String>,
    state: MicrovmState,
    since: Millis,
    started_at: Millis,
    #[serde(default)]
    image_version: Option<String>,
    fingerprint: String,
    /// When the host last suspended it.
    #[serde(default)]
    suspended_at: Option<Millis>,
    /// What `microvm-serve` said of itself.
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    arch: Option<String>,
    /// Its session's run ended (the sandbox stopped): it waits, suspended,
    /// for the session's next run, or to go.
    #[serde(default)]
    ended: bool,
    /// The agent saved the session's snapshot as the host last suspended
    /// it: letting it go loses nothing.
    #[serde(default)]
    checkpointed: bool,
    /// What `RunMicrovm` was asked, until Lambda answered with its id: the
    /// same request again (its client token) finds a microVM that Lambda
    /// ran though its answer never came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run: Option<api::RunRequest>,
}

impl Vm {
    fn warm(&self) -> bool {
        self.name.starts_with("warm-")
    }

    /// One the host lets go of, which AWS hasn't said is gone yet.
    fn going(&self) -> bool {
        self.name.starts_with("going-")
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    vms: Vec<Vm>,
    /// The settings it last had, for a host that starts before the control
    /// plane sends them again.
    #[serde(default)]
    settings: Option<MicrovmSettings>,
    /// The image version it last had Lambda build, and when.
    #[serde(default)]
    building: Option<(String, String, Millis)>,
}

/// What the driver found of its image.
#[derive(Clone, Debug, Default)]
struct ImageView {
    /// What microVMs run from: its ARN, version, and what it is.
    arn: Option<String>,
    version: Option<String>,
    size: Option<MicrovmSize>,
    report: Option<MicrovmImageReport>,
    looked_at: Option<Instant>,
    failed_at: Option<Instant>,
    /// Why the last try failed, where it failed before Lambda built
    /// anything (its archive's upload, say): what the wait after says.
    failed_why: Option<String>,
}

struct Inner {
    cfg: HostConfig,
    dir: PathBuf,
    runner: Mutex<String>,
    settings: Mutex<Option<MicrovmSettings>>,
    api: Mutex<Option<Arc<Api>>>,
    saved: Mutex<Saved>,
    image: Mutex<ImageView>,
    tokens: Mutex<HashMap<String, (String, Instant)>>,
    problem: Mutex<Option<MicrovmProblem>>,
    /// Sandboxes whose microVM a session's host works on now (runs,
    /// resumes, suspends): the upkeep leaves them be.
    busy: Mutex<HashMap<String, u32>>,
    wake: Notify,
    changed: AtomicU64,
    upkeep_started: AtomicBool,
    listed_at: Mutex<Option<Instant>>,
    /// When a warm microVM last failed to start: the pool waits
    /// [`WARM_AGAIN`] before the next.
    warm_failed_at: Mutex<Option<Instant>>,
    region: Mutex<Option<String>>,
    /// Held across a save's snapshot of `saved` and its write, so that
    /// saves write one at a time, the newest last.
    save_lock: Mutex<()>,
}

/// Runs sessions in AWS Lambda microVMs.
#[derive(Clone)]
pub struct LambdaDriver {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for LambdaDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LambdaDriver").finish_non_exhaustive()
    }
}

/// Holds a sandbox's microVM for a session's host while it works on it.
struct Busy<'a>(&'a Inner, String);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let mut busy = lock(&self.0.busy);
        if let Some(n) = busy.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                busy.remove(&self.1);
            }
        }
    }
}

impl LambdaDriver {
    pub fn new(cfg: &HostConfig) -> Self {
        let dir = cfg.data_dir().join("lambda");
        let saved: Saved = std::fs::read_to_string(dir.join("microvms.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let settings = saved.settings.clone();
        Self {
            inner: Arc::new(Inner {
                cfg: cfg.clone(),
                dir,
                runner: Mutex::new(String::new()),
                settings: Mutex::new(settings),
                api: Mutex::new(None),
                saved: Mutex::new(saved),
                image: Mutex::new(ImageView::default()),
                tokens: Mutex::new(HashMap::new()),
                problem: Mutex::new(None),
                busy: Mutex::new(HashMap::new()),
                wake: Notify::new(),
                changed: AtomicU64::new(1),
                upkeep_started: AtomicBool::new(false),
                save_lock: Mutex::new(()),
                listed_at: Mutex::new(None),
                warm_failed_at: Mutex::new(None),
                region: Mutex::new(None),
            }),
        }
    }

    fn busy(&self, name: &str) -> Busy<'_> {
        *lock(&self.inner.busy).entry(name.to_owned()).or_default() += 1;
        Busy(&self.inner, name.to_owned())
    }

    /// The runner the host runs as, for the microVMs it runs from now on.
    pub fn set_runner(&self, runner: &str) {
        *lock(&self.inner.runner) = runner.to_owned();
    }

    /// The settings the control plane sent, kept for the next start; and
    /// the upkeep, from the first.
    pub fn set_settings(&self, settings: Option<MicrovmSettings>) {
        let changed = {
            let mut current = lock(&self.inner.settings);
            let changed = *current != settings;
            current.clone_from(&settings);
            changed
        };
        if changed {
            // Where they run may have changed with them.
            *lock(&self.inner.api) = None;
            *lock(&self.inner.region) = None;
            *lock(&self.inner.image) = ImageView::default();
            *lock(&self.inner.problem) = None;
            // New settings may start what the old couldn't.
            *lock(&self.inner.warm_failed_at) = None;
            lock(&self.inner.saved).settings = settings;
            self.save();
            self.note_changed();
        }
        self.start_upkeep();
        self.inner.wake.notify_one();
    }

    pub fn settings(&self) -> Option<MicrovmSettings> {
        lock(&self.inner.settings).clone()
    }

    /// Starts the background upkeep, once.
    pub fn start_upkeep(&self) {
        if self.inner.upkeep_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                me.upkeep().await;
                let _ = tokio::time::timeout(UPKEEP_EVERY, me.inner.wake.notified()).await;
            }
        });
    }

    fn note_changed(&self) {
        self.inner.changed.fetch_add(1, Ordering::SeqCst);
    }

    /// A number that changes whenever the report would.
    pub fn version(&self) -> u64 {
        self.inner.changed.load(Ordering::SeqCst)
    }

    fn save(&self) {
        let _one = lock(&self.inner.save_lock);
        let text = match serde_json::to_string_pretty(&*lock(&self.inner.saved)) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("saving the microVMs: {e}");
                return;
            }
        };
        if let Err(e) = std::fs::create_dir_all(&self.inner.dir)
            .map_err(anyhow::Error::from)
            .and_then(|()| {
                crate::config::write_private(&self.inner.dir.join("microvms.json"), &text)
            })
        {
            tracing::warn!("saving the microVMs: {e:#}");
        }
    }

    fn vm(&self, name: &str) -> Option<Vm> {
        lock(&self.inner.saved)
            .vms
            .iter()
            .find(|v| v.name == name)
            .cloned()
    }

    fn put(&self, vm: Vm) {
        {
            let mut saved = lock(&self.inner.saved);
            match saved.vms.iter_mut().find(|v| v.name == vm.name) {
                Some(v) => *v = vm,
                None => saved.vms.push(vm),
            }
        }
        self.save();
        self.note_changed();
    }

    fn update(&self, name: &str, f: impl FnOnce(&mut Vm)) {
        {
            let mut saved = lock(&self.inner.saved);
            if let Some(v) = saved.vms.iter_mut().find(|v| v.name == name) {
                f(v);
            }
        }
        self.save();
        self.note_changed();
    }

    fn forget(&self, name: &str) {
        let id = {
            let mut saved = lock(&self.inner.saved);
            let id = saved
                .vms
                .iter()
                .find(|v| v.name == name)
                .and_then(|v| v.id.clone());
            saved.vms.retain(|v| v.name != name);
            id
        };
        if let Some(id) = id {
            lock(&self.inner.tokens).remove(&id);
        }
        self.save();
        self.note_changed();
    }

    /// The region its microVMs run in: host.toml's, the settings', or the
    /// machine's.
    async fn region(&self) -> String {
        if let Some(r) = lock(&self.inner.region).clone() {
            return r;
        }
        let from_settings = self.settings().as_ref().and_then(rules::region);
        let configured = self.inner.cfg.lambda.region.clone().or(from_settings);
        let region = aws::region(configured.as_deref()).await;
        *lock(&self.inner.region) = Some(region.clone());
        region
    }

    async fn api(&self) -> Result<Arc<Api>> {
        if let Some(api) = lock(&self.inner.api).clone() {
            return Ok(api);
        }
        let region = self.region().await;
        let lambda = &self.inner.cfg.lambda;
        let role = lambda.role_arn.clone().map(|arn| Role {
            arn,
            external_id: lambda.external_id.clone(),
        });
        let keys = match &lambda.endpoint {
            // The dev stack's stand-in takes any keys.
            Some(e) if e.starts_with("http://127.0.0.1") || e.starts_with("http://localhost") => {
                Keys::fixed(
                    &region,
                    fctl_domain::sigv4::Credentials {
                        access_key_id: "AKIDSTANDIN".into(),
                        secret_access_key: "stand-in".into(),
                        session_token: None,
                    },
                )
            }
            _ => Keys::new(&region, role),
        };
        let api = Arc::new(
            Api::new(Arc::new(keys), lambda.endpoint.as_deref()).map_err(anyhow::Error::msg)?,
        );
        *lock(&self.inner.api) = Some(api.clone());
        Ok(api)
    }

    /// Notes what AWS answered, for the report: a problem it stops on, or
    /// that it no longer does.
    fn note(&self, result: Result<(), &api::Error>, doing: &str) {
        let mut problem = lock(&self.inner.problem);
        let before = problem.clone();
        match result {
            Ok(()) => *problem = None,
            Err(e) => {
                let message = problem_words(e, doing);
                let same = problem.as_ref().is_some_and(|p| p.message == message);
                if !same {
                    *problem = Some(MicrovmProblem {
                        kind: e.kind().to_owned(),
                        message,
                        since: now_ms(),
                    });
                }
            }
        }
        if *problem != before {
            drop(problem);
            self.note_changed();
        }
    }

    /// Notes, for the report, a problem that isn't one of AWS's answers.
    fn note_other(&self, message: &str) {
        {
            let mut problem = lock(&self.inner.problem);
            if problem.as_ref().is_some_and(|p| p.message == message) {
                return;
            }
            *problem = Some(MicrovmProblem {
                kind: "other".into(),
                message: message.to_owned(),
                since: now_ms(),
            });
        }
        self.note_changed();
    }

    fn fail(&self, e: api::Error, doing: &str) -> anyhow::Error {
        self.note(Err(&e), doing);
        anyhow::anyhow!("{}", problem_words(&e, doing))
    }

    // ───────────────────────────── the driver ─────────────────────────────

    pub fn name(&self) -> &'static str {
        DRIVER
    }

    /// Whether it can start sandboxes now, and why not.
    pub async fn probe(&self) -> DriverInfo {
        let info = |available: bool, detail: Option<String>, version: Option<String>| DriverInfo {
            name: DRIVER.into(),
            available,
            isolation: "vm".into(),
            version,
            detail,
        };
        let region = lock(&self.inner.region).clone();
        let Some(settings) = self.settings() else {
            return info(
                false,
                Some("its microVMs have no settings yet: set them on the runner's page, in its workspace's Runners tab".into()),
                region,
            );
        };
        if let Err(e) = rules::check(&settings) {
            return info(
                false,
                Some(format!("its microVM settings don't work: {}", e.message)),
                region,
            );
        }
        if let Some(p) = lock(&self.inner.problem).clone()
            && matches!(p.kind.as_str(), "access" | "credentials" | "settings")
        {
            return info(false, Some(p.message), region);
        }
        let image = lock(&self.inner.image).clone();
        match (&image.version, &image.report) {
            (Some(_), _) => info(true, None, region),
            (None, Some(r)) if r.status == MicrovmImageStatus::Building => info(
                false,
                Some(format!(
                    "Lambda is building its microVM image ({}), which takes a few minutes",
                    r.building
                        .as_deref()
                        .map_or_else(|| "fctl".to_owned(), |v| format!("fctl {v}"))
                )),
                region,
            ),
            (None, Some(r)) => info(
                false,
                Some(r.error.clone().unwrap_or_else(|| {
                    format!("its microVM image {} has no version to run", r.arn)
                })),
                region,
            ),
            (None, None) => info(false, Some("looking at its microVM image".into()), region),
        }
    }

    /// Whether this machine may manage the account's microVMs, as `fctl
    /// host install` checks before it registers the runner: the region it
    /// works in, or what AWS answered.
    pub async fn check_access(&self) -> Result<String> {
        let api = self.api().await?;
        match api.reachable().await {
            Ok(()) => Ok(format!("AWS Lambda microVMs in {}", api.region())),
            Err(e) => Err(anyhow::anyhow!(
                "{}",
                problem_words(&e, "listing its microVMs")
            )),
        }
    }

    /// The size of its microVMs, as it bursts to: what each sandbox has.
    pub fn sandbox_size(&self) -> Option<SandboxSize> {
        let image = lock(&self.inner.image).size;
        image
            .or_else(|| self.settings().and_then(|s| microvm_size(s.memory_mb)))
            .map(MicrovmSize::peak)
    }

    /// How many sessions it runs at once: as many as it may have microVMs.
    pub fn capacity(&self) -> Option<u32> {
        self.settings().map(|s| s.max_microvms)
    }

    /// How long a session's agent waits with nothing running before it
    /// stops by itself: after the host would have let its microVM go.
    pub fn idle_timeout_secs(&self) -> Option<u64> {
        self.settings().as_ref().map(rules::agent_idle_timeout_secs)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.vm(name).is_some()
    }

    /// The sandboxes it has, for the host: those of sessions, running or
    /// suspended (as running, which the host attaches to or finds
    /// suspended) while their run goes on, and stopped once it ended.
    pub fn list(&self) -> Vec<SandboxInfo> {
        lock(&self.inner.saved)
            .vms
            .iter()
            .filter(|v| !v.warm() && v.state != MicrovmState::Terminating)
            .map(|v| SandboxInfo {
                name: v.name.clone(),
                running: !v.ended,
            })
            .collect()
    }

    /// Notes whether the agent saved the session's snapshot as the host
    /// suspended its microVM.
    pub fn set_checkpointed(&self, name: &str, saved: bool) {
        self.update(name, |v| v.checkpointed = saved);
    }

    pub fn checkpointed(&self, name: &str) -> bool {
        self.vm(name).is_some_and(|v| v.checkpointed)
    }

    /// Whether the session's microVM is suspended, and since when.
    pub fn suspended(&self, name: &str) -> Option<Millis> {
        self.vm(name)
            .filter(|v| matches!(v.state, MicrovmState::Suspended | MicrovmState::Suspending))
            .map(|v| v.suspended_at.unwrap_or(v.since))
    }

    /// When Lambda ends the session's microVM.
    pub fn ends_at(&self, name: &str) -> Option<Millis> {
        self.vm(name).map(|v| rules::ends_at(v.started_at))
    }

    /// Lambda's id for the session's microVM.
    pub fn microvm_id(&self, name: &str) -> Option<String> {
        self.vm(name).and_then(|v| v.id)
    }

    /// Makes the session's sandbox ready: resumes its microVM, takes a
    /// warm one, or runs a new one, and waits for `microvm-serve` to
    /// answer in it.
    pub async fn ensure(
        &self,
        spec: &SandboxSpec,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<Sandbox> {
        let name = spec.name.clone();
        let _busy = self.busy(&name);
        for _ in 0..3 {
            match self.vm(&name) {
                Some(vm) => match self.bring_back(&vm, log).await? {
                    true => {}
                    // Gone, or too near its end: another one.
                    false => continue,
                },
                None => self.take_or_run(&name, log).await?,
            }
            self.answer(&name).await?;
            self.update(&name, |v| {
                v.ended = false;
                v.checkpointed = false;
            });
            return Ok(Sandbox { name, root: None });
        }
        bail!("couldn't get a microVM for the session")
    }

    /// Readies the microVM a session has: true once it runs, false when it
    /// is gone (and forgotten).
    async fn bring_back(&self, vm: &Vm, log: &(dyn Fn(String) + Send + Sync)) -> Result<bool> {
        let api = self.api().await?;
        let Some(id) = vm.id.clone() else {
            // Asked to run, with no answer (a host that stopped mid-call):
            // the upkeep finds and lets go of what Lambda may have run, and
            // the session takes another, as its agent never started there.
            match vm.run {
                Some(_) => self.let_go(&vm.name),
                None => self.forget(&vm.name),
            }
            log("Its microVM's start got no answer, so it starts in another".into());
            return Ok(false);
        };
        let live = match api.get(&id).await {
            Ok(live) => live,
            Err(e) if e.not_found() => {
                self.forget(&vm.name);
                log(format!(
                    "Its microVM {id} is gone, so it starts in a new one, from its snapshot"
                ));
                return Ok(false);
            }
            Err(e) => return Err(self.fail(e, "reading its microVM")),
        };
        let now = now_ms();
        match live.state.as_str() {
            "RUNNING" => {
                self.update(&vm.name, |v| {
                    v.state = MicrovmState::Running;
                    v.endpoint = live.endpoint.clone().or(v.endpoint.take());
                });
                Ok(true)
            }
            "SUSPENDED" | "SUSPENDING" if !rules::resumes(vm.started_at, now) => {
                log(format!(
                    "Its microVM {id} has less than an hour of the 8 Lambda gives one, so it starts in a new one, from its snapshot"
                ));
                self.terminate_vm(&vm.name).await;
                Ok(false)
            }
            "SUSPENDED" | "SUSPENDING" => {
                let since = vm.suspended_at.unwrap_or(vm.since);
                log(format!(
                    "Resuming its microVM {id}, suspended {} ago",
                    rules::span(u64::try_from((now - since) / 1000).unwrap_or(0))
                ));
                self.resume_vm(&vm.name).await?;
                Ok(true)
            }
            "PENDING" => {
                self.wait_running(&vm.name, &id).await?;
                Ok(true)
            }
            _ => {
                self.forget(&vm.name);
                log(format!(
                    "Its microVM {id} is gone, so it starts in a new one, from its snapshot"
                ));
                Ok(false)
            }
        }
    }

    /// A warm microVM becomes the session's, or a new one runs for it.
    async fn take_or_run(&self, name: &str, log: &(dyn Fn(String) + Send + Sync)) -> Result<()> {
        let (settings, fingerprint, _) = self.ready()?;
        let now = now_ms();
        let warm = {
            let mut saved = lock(&self.inner.saved);
            let candidates: Vec<WarmVm> = saved
                .vms
                .iter()
                .filter(|v| v.warm() && v.id.is_some())
                .map(warm_of)
                .collect();
            let picked = rules::pick_warm(&candidates, &fingerprint, now).map(|w| w.id.clone());
            match picked.and_then(|p| saved.vms.iter_mut().find(|v| v.name == p)) {
                Some(v) => {
                    v.name = name.to_owned();
                    Some(v.clone())
                }
                None => None,
            }
        };
        self.save();
        self.note_changed();
        self.inner.wake.notify_one();
        if let Some(vm) = warm {
            let id = vm.id.clone().unwrap_or_default();
            log(format!("Starting in a warm microVM, {id}"));
            match self.resume_vm(name).await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    log(format!(
                        "The warm microVM {id} didn't resume ({e:#}), so a new one runs"
                    ));
                    self.terminate_vm(name).await;
                }
            }
        }
        self.wait_for_room(&settings).await?;
        let vm = self.new_vm(name, &fingerprint);
        log(format!(
            "Running a new microVM of {} MiB",
            settings.memory_mb
        ));
        self.run_vm(name, vm).await
    }

    /// Settings, the fingerprint of the microVMs they run, and the image
    /// version: or why there are none to run.
    fn ready(&self) -> Result<(MicrovmSettings, String, String)> {
        let Some(settings) = self.settings() else {
            bail!("its microVMs have no settings yet")
        };
        let version = lock(&self.inner.image).version.clone();
        let Some(version) = version else {
            bail!("its microVM image has no version to run yet")
        };
        let fingerprint = rules::fingerprint(&settings, &version);
        Ok((settings, fingerprint, version))
    }

    fn new_vm(&self, name: &str, fingerprint: &str) -> Vm {
        Vm {
            name: name.to_owned(),
            id: None,
            client_token: format!("fctl-{}", hex::encode(fctl_domain::random_bytes::<16>())),
            key: hex::encode(fctl_domain::random_bytes::<32>()),
            endpoint: None,
            state: MicrovmState::Starting,
            since: now_ms(),
            started_at: now_ms(),
            image_version: lock(&self.inner.image).version.clone(),
            fingerprint: fingerprint.to_owned(),
            suspended_at: None,
            agent: None,
            user: None,
            arch: None,
            ended: false,
            checkpointed: false,
            run: None,
        }
    }

    /// How many more microVMs it may have now.
    /// How many more microVMs it may have: every one it keeps counts, those
    /// it lets go of too until AWS says they're gone.
    fn room(&self, settings: &MicrovmSettings) -> usize {
        let have = lock(&self.inner.saved).vms.len();
        (settings.max_microvms as usize).saturating_sub(have)
    }

    /// Whether a new session would wait for room that sessions hold: no
    /// warm microVM, and as many sessions' and warm ones as it may have.
    /// The host lets the longest suspended go then. Those it lets go of make
    /// room by themselves as AWS lets them go: letting a session's go too
    /// would free nothing sooner.
    pub fn full(&self) -> bool {
        let Some(settings) = self.settings() else {
            return false;
        };
        let saved = lock(&self.inner.saved);
        let warm = saved
            .vms
            .iter()
            .any(|v| v.warm() && v.state == MicrovmState::Suspended);
        let held = saved.vms.iter().filter(|v| !v.going()).count();
        !warm && held >= settings.max_microvms as usize
    }

    async fn wait_for_room(&self, settings: &MicrovmSettings) -> Result<()> {
        let until = Instant::now() + ROOM_TIMEOUT;
        loop {
            if self.room(settings) > 0 {
                return Ok(());
            }
            // A warm one that would take a place goes first.
            let warm = lock(&self.inner.saved)
                .vms
                .iter()
                .find(|v| v.warm() && v.state == MicrovmState::Suspended)
                .map(|v| v.name.clone());
            if let Some(w) = warm {
                self.terminate_vm(&w).await;
                continue;
            }
            if Instant::now() > until {
                bail!(
                    "the runner has as many microVMs as it may ({}): a session's suspended one goes to make room, or raise its most microVMs",
                    settings.max_microvms
                );
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Runs `vm` (new, or one whose answer never came), and waits for it.
    async fn run_vm(&self, name: &str, vm: Vm) -> Result<()> {
        let (settings, _, version) = self.ready()?;
        let api = self.api().await?;
        let region = api.region().to_owned();
        let partition = aws::partition(&region);
        let image_arn = lock(&self.inner.image).arn.clone().unwrap_or_default();
        let runner = lock(&self.inner.runner).clone();
        let payload = serde_json::to_string(&RunPayload {
            fctl: 1,
            runner,
            name: vm.name.clone(),
            key: vm.key.clone(),
        })?;
        let policy = rules::idle_policy(&settings);
        let egress = match settings.egress_connectors.is_empty() {
            true => vec![rules::lambda_connector(
                partition,
                &region,
                "INTERNET_EGRESS",
            )],
            false => settings.egress_connectors.clone(),
        };
        let req = api::RunRequest {
            client_token: vm.client_token.clone(),
            image_identifier: image_arn,
            image_version: Some(version),
            execution_role_arn: settings.execution_role_arn.clone(),
            idle_policy: api::IdlePolicy {
                auto_resume_enabled: policy.auto_resume,
                max_idle_duration_seconds: policy.max_idle_secs,
                suspended_duration_seconds: policy.suspended_secs,
            },
            ingress_network_connectors: vec![rules::lambda_connector(
                partition,
                &region,
                "HTTP_INGRESS",
            )],
            egress_network_connectors: egress,
            kms_key_identifier: settings.kms_key_arn.clone(),
            logging: settings.log_group.clone().map(|g| api::Logging {
                cloud_watch: api::CloudWatch { log_group: g },
            }),
            maximum_duration_in_seconds: MAX_LIFETIME_SECS,
            run_hook_payload: payload,
        };
        // Kept before it runs, with what it asks: a host that stops now,
        // or whose answer never comes, finds it again.
        self.put(Vm {
            name: name.to_owned(),
            run: Some(req.clone()),
            ..vm
        });
        let ran = match api.run(&req).await {
            Ok(ran) => ran,
            // Lambda may have run it though no answer came: the upkeep asks
            // again, and lets it go. One it throttled, had no room for, or
            // never got ran nothing.
            Err(e) if e.may_have_happened() => {
                self.let_go(name);
                return Err(self.fail(e, "running a microVM"));
            }
            Err(e) => {
                self.forget(name);
                return Err(self.fail(e, "running a microVM"));
            }
        };
        self.note(Ok(()), "");
        let id = ran.microvm_id.clone();
        self.update(name, |v| {
            v.id = Some(id.clone());
            v.run = None;
            v.endpoint.clone_from(&ran.endpoint);
            v.started_at = ran.started_at_ms().unwrap_or(v.started_at);
            v.image_version.clone_from(&ran.image_version);
        });
        if let Err(e) = self.wait_running(name, &id).await {
            // One that never ran, or went, is let go of; none is left behind.
            self.terminate_vm(name).await;
            return Err(e);
        }
        Ok(())
    }

    /// Waits for Lambda to say the microVM runs.
    async fn wait_running(&self, name: &str, id: &str) -> Result<()> {
        let api = self.api().await?;
        let until = Instant::now() + START_TIMEOUT;
        let mut wait = Duration::from_millis(150);
        loop {
            match api.get(id).await {
                Ok(live) if live.state == "RUNNING" => {
                    self.update(name, |v| {
                        v.state = MicrovmState::Running;
                        v.since = now_ms();
                        v.endpoint = live.endpoint.clone().or(v.endpoint.take());
                        v.started_at = live.started_at_ms().unwrap_or(v.started_at);
                    });
                    return Ok(());
                }
                Ok(live) if live.gone() => {
                    self.forget(name);
                    bail!(
                        "its microVM {id} ended as it started{}",
                        live.state_reason
                            .map(|r| format!(": {r}"))
                            .unwrap_or_default()
                    );
                }
                Ok(_) => {}
                Err(e) if e.not_found() => {
                    self.forget(name);
                    bail!("its microVM {id} is gone");
                }
                Err(e) if e.transient() => {}
                Err(e) => return Err(self.fail(e, "waiting for its microVM")),
            }
            if Instant::now() > until {
                bail!(
                    "its microVM {id} didn't run within {} minutes",
                    START_TIMEOUT.as_secs() / 60
                );
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(2));
        }
    }

    /// Resumes the microVM `name` has, and waits for it to run.
    async fn resume_vm(&self, name: &str) -> Result<()> {
        let Some(vm) = self.vm(name) else {
            bail!("no microVM for {name}")
        };
        let Some(id) = vm.id.clone() else {
            bail!("its microVM never ran")
        };
        let api = self.api().await?;
        self.update(name, |v| {
            v.state = MicrovmState::Resuming;
            v.since = now_ms();
        });
        // One still suspending resumes once it has.
        let until = Instant::now() + START_TIMEOUT;
        loop {
            match api.resume(&id).await {
                Ok(()) => break,
                Err(e) if e.conflict() || e.transient() => {
                    if Instant::now() > until {
                        return Err(self.fail(e, "resuming its microVM"));
                    }
                    if let Ok(live) = api.get(&id).await
                        && live.state == "RUNNING"
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                Err(e) if e.not_found() => {
                    self.forget(name);
                    bail!("its microVM {id} is gone");
                }
                Err(e) => return Err(self.fail(e, "resuming its microVM")),
            }
        }
        self.wait_running(name, &id).await?;
        self.update(name, |v| v.suspended_at = None);
        Ok(())
    }

    /// Waits for `microvm-serve` to answer in the microVM, and notes what
    /// it says of itself.
    async fn answer(&self, name: &str) -> Result<()> {
        let until = Instant::now() + ANSWER_TIMEOUT;
        loop {
            let last = match self.target(name).await {
                Ok(target) => match link::hello(&target).await {
                    Ok(hello) => {
                        if let Some(e) = hello.error {
                            anyhow::anyhow!("{e}")
                        } else {
                            self.update(name, |v| {
                                v.agent.clone_from(&hello.version);
                                v.user = hello.user.clone().or(v.user.take());
                                v.arch = hello.arch.clone().or(v.arch.take());
                            });
                            return Ok(());
                        }
                    }
                    Err(e) => e,
                },
                Err(e) => e,
            };
            if Instant::now() > until {
                bail!(
                    "fctl-agent didn't answer in the microVM within {} seconds: {last:#}",
                    ANSWER_TIMEOUT.as_secs()
                );
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    /// Where its requests to `name`'s microVM go, with a token good for a
    /// while yet.
    async fn target(&self, name: &str) -> Result<link::Target> {
        let Some(vm) = self.vm(name) else {
            bail!("no microVM for {name}")
        };
        let (Some(id), Some(endpoint)) = (vm.id.clone(), vm.endpoint.clone()) else {
            bail!("its microVM has no endpoint yet")
        };
        let cached = lock(&self.inner.tokens).get(&id).cloned();
        let token = match cached {
            Some((t, until)) if until > Instant::now() + Duration::from_secs(5 * 60) => t,
            _ => {
                let api = self.api().await?;
                let t = api
                    .token(&id, SERVE_PORT, 60)
                    .await
                    .map_err(|e| self.fail(e, "asking for a token to its microVM"))?;
                lock(&self.inner.tokens).insert(
                    id.clone(),
                    (t.clone(), Instant::now() + Duration::from_secs(55 * 60)),
                );
                t
            }
        };
        Ok(link::Target {
            endpoint,
            token,
            key: vm.key,
        })
    }

    /// The user the image's sessions run as.
    fn user(&self, name: &str) -> String {
        self.vm(name)
            .and_then(|v| v.user)
            .unwrap_or_else(|| "agent".into())
    }

    /// Puts this host's fctl-agent in the microVM, unless the image's is
    /// this version already, as images fctl builds have it.
    pub async fn install_agent(&self, sb: &Sandbox, _binary: &Path) -> Result<()> {
        let vm = self.vm(&sb.name).context("no microVM for the session")?;
        if vm.agent.as_deref() == Some(crate::agentbin::VERSION) {
            return Ok(());
        }
        let arch = vm.arch.clone().unwrap_or_else(|| "aarch64".into());
        let bin = crate::agentbin::linux_agent_for(&self.inner.cfg, &arch)
            .await
            .context("getting fctl-agent for the microVM")?;
        let bytes = tokio::fs::read(&bin).await?;
        let target = self.target(&sb.name).await?;
        let script = format!(
            "{}; cat > /opt/fctl/bin/fctl-agent.new && chmod 755 /opt/fctl/bin/fctl-agent.new && mv -f /opt/fctl/bin/fctl-agent.new /opt/fctl/bin/fctl-agent",
            crate::driver::AGENT_DIR_SCRIPT
        );
        let out = link::run(
            &target,
            Exec {
                argv: vec![
                    crate::driver::SH.into(),
                    "-c".into(),
                    crate::driver::system_script(&script),
                ],
                ..Exec::default()
            },
            Some(&bytes),
        )
        .await?;
        if out.code != 0 {
            bail!(
                "putting fctl-agent in the microVM failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    }

    /// Starts the supervisor, detached.
    pub async fn start_agent(&self, sb: &Sandbox) -> Result<()> {
        let target = self.target(&sb.name).await?;
        let user = self.user(&sb.name);
        let exec = match self.inner.cfg.agent_as_root {
            true => Exec {
                argv: crate::driver::serve_as_root(&user),
                ..Exec::default()
            },
            false => Exec {
                argv: vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    crate::driver::serve_as_user_script(),
                ],
                user: Some(user),
                ..Exec::default()
            },
        };
        link::detach(&target, exec).await
    }

    /// A channel to one of the supervisor's sockets.
    pub async fn attach(&self, sb: &Sandbox, socket: Socket) -> Result<AgentIo> {
        let target = self.target(&sb.name).await?;
        let user = self.user(&sb.name);
        let exec = match self.inner.cfg.agent_as_root {
            true => Exec {
                argv: crate::driver::attach_as_root(socket),
                ..Exec::default()
            },
            false => Exec {
                argv: vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    crate::driver::attach_as_user_script(socket),
                ],
                user: Some(user),
                ..Exec::default()
            },
        };
        let started = link::start(&target, exec).await?;
        Ok(AgentIo {
            reader: Box::new(started.stdout),
            writer: Box::new(started.stdin),
            child: None,
        })
    }

    /// Runs `script` as the image's user; its output.
    pub async fn exec(&self, sb: &Sandbox, script: &str) -> Result<String> {
        let target = self.target(&sb.name).await?;
        link::sh(&target, Some(&self.user(&sb.name)), script).await
    }

    /// Runs `script` as the image's user, with its input and output piped.
    pub async fn spawn(&self, sb: &Sandbox, script: &str) -> Result<Running> {
        let target = self.target(&sb.name).await?;
        let started = link::start(
            &target,
            Exec {
                argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
                user: Some(self.user(&sb.name)),
                ..Exec::default()
            },
        )
        .await?;
        Ok(Running::vm(started))
    }

    /// Suspends the session's microVM: its memory and disk are kept, and it
    /// costs no compute until it resumes.
    pub async fn suspend(&self, sb: &Sandbox) -> Result<()> {
        let _busy = self.busy(&sb.name);
        let vm = self.vm(&sb.name).context("no microVM for the session")?;
        let id = vm.id.clone().context("its microVM never ran")?;
        let api = self.api().await?;
        self.update(&sb.name, |v| {
            v.state = MicrovmState::Suspending;
            v.since = now_ms();
            v.suspended_at = Some(now_ms());
        });
        match api.suspend(&id).await {
            Ok(()) => {}
            // Suspended already, or about to be.
            Err(e) if e.conflict() => {}
            Err(e) if e.not_found() => {
                self.forget(&sb.name);
                bail!("its microVM {id} is gone");
            }
            Err(e) => {
                self.update(&sb.name, |v| {
                    v.state = MicrovmState::Running;
                    v.suspended_at = None;
                });
                return Err(self.fail(e, "suspending its microVM"));
            }
        }
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            match api.get(&id).await {
                Ok(live) if live.state == "SUSPENDED" => break,
                Ok(live) if live.gone() => {
                    self.forget(&sb.name);
                    bail!("its microVM {id} ended as it suspended");
                }
                _ if Instant::now() > until => break,
                _ => tokio::time::sleep(Duration::from_millis(300)).await,
            }
        }
        self.update(&sb.name, |v| {
            v.state = MicrovmState::Suspended;
            v.since = now_ms();
        });
        Ok(())
    }

    /// Resumes the session's microVM, and waits for `microvm-serve`.
    pub async fn resume(&self, sb: &Sandbox) -> Result<()> {
        let _busy = self.busy(&sb.name);
        self.resume_vm(&sb.name).await?;
        self.answer(&sb.name).await
    }

    /// Stops the sandbox, which keeps it: its microVM suspends, and goes
    /// once it has been suspended for the settings' while. One that isn't
    /// running now (it starts or resumes), or doesn't suspend, the upkeep
    /// suspends or lets go of (`let_go_of_stale`).
    pub async fn stop(&self, sb: &Sandbox) -> Result<()> {
        if self.vm(&sb.name).is_none() {
            return Ok(());
        }
        self.update(&sb.name, |v| v.ended = true);
        match self.vm(&sb.name) {
            Some(vm) if vm.state == MicrovmState::Running => self.suspend(sb).await,
            _ => Ok(()),
        }
    }

    /// Lets the sandbox's microVM go.
    pub async fn remove(&self, sb: &Sandbox) -> Result<()> {
        self.terminate_vm(&sb.name).await;
        Ok(())
    }

    /// Lets the microVM `name` has go, and forgets it.
    async fn terminate_vm(&self, name: &str) {
        let Some(vm) = self.vm(name) else { return };
        let Some(id) = vm.id.clone() else {
            // Asked to run with no answer yet: the upkeep asks again for its
            // id, then lets it go. Never asked: nothing ran.
            match vm.run {
                Some(_) => self.let_go(name),
                None => self.forget(name),
            }
            return;
        };
        self.update(name, |v| {
            v.state = MicrovmState::Terminating;
            v.since = now_ms();
        });
        let api = match self.api().await {
            Ok(api) => api,
            Err(e) => {
                tracing::warn!("terminating {id}: {e:#}");
                self.let_go(name);
                return;
            }
        };
        match api.terminate(&id).await {
            Ok(()) => self.forget(name),
            Err(e) if e.not_found() => self.forget(name),
            Err(e) => {
                tracing::warn!("terminating {id}: {e}");
                self.note(Err(&e), "letting a microVM go");
                // Kept, and tried again, until AWS says it's gone: one left
                // running costs and counts against the quota for hours.
                self.let_go(name);
            }
        }
    }

    /// Keeps a microVM the host lets go of, which AWS hasn't said is gone,
    /// as `going-…`, which the upkeep terminates: its sandbox's name is
    /// free for the next run.
    fn let_go(&self, name: &str) {
        {
            let mut saved = lock(&self.inner.saved);
            let taken: Vec<String> = saved.vms.iter().map(|v| v.name.clone()).collect();
            let Some(v) = saved.vms.iter_mut().find(|v| v.name == name) else {
                return;
            };
            if !v.going() {
                let tag: String =
                    v.id.as_deref()
                        .unwrap_or(&v.client_token)
                        .trim_start_matches("mvm-")
                        .chars()
                        .filter(char::is_ascii_alphanumeric)
                        .take(12)
                        .collect();
                let mut going = format!("going-{tag}");
                let mut n = 1;
                while taken.contains(&going) {
                    n += 1;
                    going = format!("going-{tag}-{n}");
                }
                v.name = going;
            }
            v.state = MicrovmState::Terminating;
            v.ended = true;
            v.since = now_ms();
        }
        self.save();
        self.note_changed();
    }

    /// Terminates the microVMs the host let go of that AWS hasn't said are
    /// gone, every [`GOING_AGAIN`]: asking again to run one whose answer
    /// never came (its client token finds it) to learn its id first. Lambda
    /// ends any microVM 8 hours after it started, so one older than that is
    /// forgotten.
    async fn retry_going(&self) {
        let now = now_ms();
        // Asked to run, with no answer for longer than any call takes: a
        // host that stopped mid-call left them, warm ones included.
        let busy: Vec<String> = lock(&self.inner.busy).keys().cloned().collect();
        let unanswered: Vec<String> = lock(&self.inner.saved)
            .vms
            .iter()
            .filter(|v| !v.going() && v.id.is_none() && v.run.is_some())
            .filter(|v| {
                !busy.contains(&v.name) && now - v.since > UNANSWERED_AFTER.as_millis() as i64
            })
            .map(|v| v.name.clone())
            .collect();
        for name in unanswered {
            tracing::info!("{name}: its run got no answer; letting what Lambda ran go");
            self.let_go(&name);
        }
        let due: Vec<Vm> = lock(&self.inner.saved)
            .vms
            .iter()
            .filter(|v| v.going() && now - v.since >= GOING_AGAIN.as_millis() as i64)
            .cloned()
            .collect();
        if due.is_empty() {
            return;
        }
        let Ok(api) = self.api().await else { return };
        for vm in due {
            if now > rules::ends_at(vm.started_at) + rules::ENDING_MS {
                tracing::info!("{}: Lambda has ended it by now", vm.name);
                self.forget(&vm.name);
                continue;
            }
            let id = match (&vm.id, &vm.run) {
                (Some(id), _) => id.clone(),
                (None, Some(req)) => match api.run(req).await {
                    Ok(ran) => {
                        let id = ran.microvm_id.clone();
                        self.update(&vm.name, |v| {
                            v.id = Some(id.clone());
                            v.run = None;
                        });
                        id
                    }
                    // A request Lambda would never carry out: the first try
                    // ran nothing either. Anything else, a throttle or no
                    // capacity among them, says nothing of the first try,
                    // which may have run it: asked again later.
                    Err(e) if e.invalid_request() => {
                        tracing::info!("{}: {e}", vm.name);
                        self.forget(&vm.name);
                        continue;
                    }
                    Err(e) => {
                        tracing::warn!("{}: asking again for its microVM: {e}", vm.name);
                        self.update(&vm.name, |v| v.since = now_ms());
                        continue;
                    }
                },
                (None, None) => {
                    self.forget(&vm.name);
                    continue;
                }
            };
            match api.terminate(&id).await {
                Ok(()) => self.forget(&vm.name),
                Err(e) if e.not_found() => self.forget(&vm.name),
                Err(e) => {
                    tracing::warn!("terminating {id} again: {e}");
                    self.note(Err(&e), "letting a microVM go");
                    self.update(&vm.name, |v| v.since = now_ms());
                }
            }
        }
    }

    // ───────────────────────────── upkeep ─────────────────────────────

    /// What the driver does in the background: keeps the image ready, its
    /// microVMs' states current, the warm pool full, and lets go of the
    /// microVMs no session or pool needs.
    async fn upkeep(&self) {
        self.retry_going().await;
        let Some(settings) = self.settings() else {
            return;
        };
        if rules::check(&settings).is_err() {
            return;
        }
        if let Err(e) = self.keep_image(&settings).await {
            tracing::debug!("the microVM image: {e:#}");
        }
        self.follow_states().await;
        self.let_go_of_stale(&settings).await;
        self.keep_warm(&settings).await;
    }

    /// Looks at the image, and has Lambda build the one fctl keeps when it
    /// isn't what the settings and this fctl want.
    async fn keep_image(&self, settings: &MicrovmSettings) -> Result<()> {
        let view = lock(&self.inner.image).clone();
        let building = view
            .report
            .as_ref()
            .is_some_and(|r| r.status == MicrovmImageStatus::Building);
        let due = match view.looked_at {
            None => true,
            Some(at) if building => at.elapsed() >= BUILDING_EVERY,
            Some(at) => at.elapsed() >= IMAGE_EVERY,
        };
        if !due {
            return Ok(());
        }
        let api = self.api().await?;
        let name = image::name(&settings.image);
        let pinned = match &settings.image {
            MicrovmImage::Own { version, .. } => version.clone(),
            MicrovmImage::Managed { .. } => None,
        };
        let id = image::identifier(&settings.image, api.region());
        let found = image::runnable(&api, &id, pinned.as_deref()).await;
        let mut view = ImageView {
            looked_at: Some(Instant::now()),
            failed_at: view.failed_at,
            failed_why: view.failed_why,
            ..ImageView::default()
        };
        match (&settings.image, found) {
            (MicrovmImage::Own { arn, .. }, Ok((_, Some(v)))) if v.runs() => {
                self.note(Ok(()), "");
                view.size = v.memory_mb().and_then(microvm_size);
                view.arn = Some(arn.clone());
                view.version = Some(v.image_version.clone());
                view.report = Some(image::report(
                    arn,
                    Some(&v),
                    MicrovmImageStatus::Ready,
                    None,
                    Some(now_ms()),
                ));
            }
            (MicrovmImage::Own { arn, .. }, Ok((_, v))) => {
                let why = v.as_ref().map_or_else(
                    || format!("{arn} has no active version to run"),
                    |v| {
                        format!(
                            "{arn}'s version {} can't run: it is {}",
                            v.image_version,
                            v.state.to_lowercase()
                        )
                    },
                );
                view.report = Some(image::report(
                    arn,
                    v.as_ref(),
                    MicrovmImageStatus::Missing,
                    Some(why),
                    Some(now_ms()),
                ));
            }
            (MicrovmImage::Own { arn, .. }, Err(e)) => {
                let why = problem_words(&e, "reading its image");
                self.note(Err(&e), "reading its image");
                view.report = Some(image::report(
                    arn,
                    None,
                    MicrovmImageStatus::Missing,
                    Some(why),
                    Some(now_ms()),
                ));
            }
            (MicrovmImage::Managed { .. }, found) => {
                self.keep_managed(&api, settings, &name, &id, found, &mut view)
                    .await?;
            }
        }
        *lock(&self.inner.image) = view;
        self.note_changed();
        Ok(())
    }

    /// The managed image: ready when its latest active version is this
    /// fctl's, at the settings' size; otherwise built, while the version
    /// before (if any) runs.
    async fn keep_managed(
        &self,
        api: &Api,
        settings: &MicrovmSettings,
        name: &str,
        id: &str,
        found: Result<(api::Image, Option<api::ImageVersion>), api::Error>,
        view: &mut ImageView,
    ) -> Result<()> {
        let fctl = crate::agentbin::VERSION;
        let region = api.region().to_owned();
        let (image, active) = match found {
            Ok((image, active)) => (Some(image), active),
            Err(e) if e.not_found() => (None, None),
            Err(e) => {
                self.note(Err(&e), "reading its image");
                return Err(anyhow::anyhow!("{e}"));
            }
        };
        let arn = image
            .as_ref()
            .map(|i| i.image_arn.clone())
            .unwrap_or_default();
        // What runs meanwhile, whatever it was built for.
        if let Some(v) = active.as_ref().filter(|v| v.runs()) {
            view.arn = Some(v.image_arn.clone())
                .filter(|a| !a.is_empty())
                .or(Some(arn.clone()));
            view.version = Some(v.image_version.clone());
            view.size = v.memory_mb().and_then(microvm_size);
        }
        if active
            .as_ref()
            .is_some_and(|v| v.runs() && image::current(v, settings, fctl))
        {
            self.note(Ok(()), "");
            view.report = Some(image::report(
                &arn,
                active.as_ref(),
                MicrovmImageStatus::Ready,
                None,
                Some(now_ms()),
            ));
            lock(&self.inner.saved).building = None;
            return Ok(());
        }
        // A build under way: how it goes.
        let building = lock(&self.inner.saved).building.clone();
        if let Some((for_fctl, version, since)) = building.clone()
            && for_fctl
                == image::description(fctl, settings.memory_mb, settings.arch.unwrap_or_default())
        {
            match api.image_version(id, &version).await {
                Ok(v) if v.state == "SUCCESSFUL" => {
                    view.arn = Some(v.image_arn.clone())
                        .filter(|a| !a.is_empty())
                        .or(Some(arn.clone()));
                    view.version = Some(v.image_version.clone());
                    view.size = v.memory_mb().and_then(microvm_size);
                    view.report = Some(image::report(
                        &arn,
                        Some(&v),
                        MicrovmImageStatus::Ready,
                        None,
                        Some(now_ms()),
                    ));
                    lock(&self.inner.saved).building = None;
                    self.save();
                    return Ok(());
                }
                Ok(v) if v.state == "FAILED" => {
                    let why = format!(
                        "Lambda couldn't build the image for fctl {fctl}: {}",
                        v.state_reason.unwrap_or_else(|| {
                            "its build failed (its CloudWatch logs say why)".into()
                        })
                    );
                    let mut r = image::report(
                        &arn,
                        active.as_ref(),
                        MicrovmImageStatus::Failed,
                        Some(why),
                        Some(since),
                    );
                    r.building = Some(fctl.to_owned());
                    view.report = Some(r);
                    view.failed_at = Some(Instant::now());
                    view.failed_why = None;
                    lock(&self.inner.saved).building = None;
                    self.save();
                    return Ok(());
                }
                Ok(_) => {
                    let mut r = image::report(
                        &arn,
                        active.as_ref(),
                        MicrovmImageStatus::Building,
                        None,
                        Some(since),
                    );
                    r.building = Some(fctl.to_owned());
                    view.report = Some(r);
                    return Ok(());
                }
                Err(e) if !e.not_found() => {
                    self.note(Err(&e), "following its image's build");
                    return Err(anyhow::anyhow!("{e}"));
                }
                Err(_) => {}
            }
        }
        // A build that failed lately waits before the next.
        if view
            .failed_at
            .is_some_and(|at| at.elapsed() < REBUILD_AFTER)
        {
            let why = match &view.failed_why {
                Some(why) => format!("{why}; it tries again in 30 minutes"),
                None => format!(
                    "Lambda couldn't build the image for fctl {fctl}; it tries again in 30 minutes"
                ),
            };
            let mut r = image::report(
                &arn,
                active.as_ref(),
                MicrovmImageStatus::Failed,
                Some(why),
                Some(now_ms()),
            );
            r.building = Some(fctl.to_owned());
            view.report = Some(r);
            return Ok(());
        }
        let MicrovmImage::Managed {
            artifacts,
            build_role_arn,
            ..
        } = &settings.image
        else {
            return Ok(());
        };
        let arch = settings.arch.unwrap_or_default();
        let uri = match self
            .upload_artifact(artifacts, &region, arch, api.keys())
            .await
        {
            Ok(uri) => uri,
            // Lambda builds nothing without it: said, and tried again once
            // a failed build would be.
            Err(e) => {
                let why = format!(
                    "The host couldn't put what Lambda builds the image from in {artifacts}: {e:#}"
                );
                tracing::warn!("{why}");
                self.note_other(&why);
                view.failed_at = Some(Instant::now());
                view.failed_why = Some(why.clone());
                let mut r = image::report(
                    &arn,
                    active.as_ref(),
                    MicrovmImageStatus::Failed,
                    Some(why),
                    Some(now_ms()),
                );
                r.building = Some(fctl.to_owned());
                view.report = Some(r);
                return Ok(());
            }
        };
        let req = image::request(&image::Build {
            settings,
            fctl,
            artifact_uri: uri,
            build_role_arn,
            base_image_arn: rules::base_image(aws::partition(&region), &region),
            client_token: build_token(fctl),
            update: image.is_some(),
        });
        let answer = match image {
            Some(_) => api.update_image(id, &req).await,
            None => api.create_image(&req).await,
        };
        let answer = match answer {
            Ok(a) => a,
            Err(e) => {
                let why = self.build_refused(&e, view.version.is_some());
                view.failed_at = Some(Instant::now());
                view.failed_why = Some(why.clone());
                let mut r = image::report(
                    &arn,
                    active.as_ref(),
                    MicrovmImageStatus::Failed,
                    Some(why),
                    Some(now_ms()),
                );
                r.building = Some(fctl.to_owned());
                view.report = Some(r);
                return Ok(());
            }
        };
        self.note(Ok(()), "");
        let version = answer
            .image_version
            .or(answer.latest_active_image_version)
            .unwrap_or_default();
        tracing::info!("Lambda builds {name} version {version} for fctl {fctl}");
        lock(&self.inner.saved).building = Some((
            image::description(fctl, settings.memory_mb, arch),
            version,
            now_ms(),
        ));
        self.save();
        let arn = if arn.is_empty() {
            answer.image_arn
        } else {
            arn
        };
        let mut r = image::report(
            &arn,
            active.as_ref(),
            MicrovmImageStatus::Building,
            None,
            Some(now_ms()),
        );
        r.building = Some(fctl.to_owned());
        view.report = Some(r);
        Ok(())
    }

    /// Notes that Lambda refused building the image, and says why. While a
    /// version built before runs, its microVMs start as before: the refusal
    /// is said, but doesn't make the driver not ready, as one of the
    /// settings or of access would otherwise.
    fn build_refused(&self, e: &api::Error, older_runs: bool) -> String {
        let why = problem_words(e, "having Lambda build its image");
        match older_runs {
            true => self.note_other(&why),
            false => self.note(Err(e), "having Lambda build its image"),
        }
        why
    }

    /// Puts the archive Lambda builds the image from in `artifacts`, with
    /// the keys the host calls Lambda with (a role it assumes, say); its
    /// `s3://` URI.
    async fn upload_artifact(
        &self,
        artifacts: &str,
        region: &str,
        arch: fctl_proto::microvm::MicrovmArch,
        keys: Arc<Keys>,
    ) -> Result<String> {
        let bucket =
            fctl_domain::snapshots::Bucket::parse(artifacts).map_err(anyhow::Error::msg)?;
        let agent = crate::agentbin::linux_agent_for(&self.inner.cfg, arch.rust())
            .await
            .context("getting fctl-agent for the image")?;
        let agent = tokio::fs::read(&agent).await?;
        let zip = image::artifact(&self.inner.cfg.image(), "agent", &agent)?;
        std::fs::create_dir_all(&self.inner.dir)?;
        let file = self.inner.dir.join("artifact.zip");
        std::fs::write(&file, &zip)?;
        let sha = fctl_domain::sigv4::sha256_hex(&zip);
        let store = crate::s3::Store::open(&crate::config::SnapshotsConfig {
            url: Some(artifacts.to_owned()),
            region: Some(region.to_owned()),
            ..crate::config::SnapshotsConfig::default()
        })
        .await?
        .context("no bucket for the image's archive")?
        .with_keys(keys);
        let key = match bucket.prefix.as_str() {
            "" => format!("fctl-{}-{}.zip", crate::agentbin::VERSION, arch.rust()),
            p => format!("{p}/fctl-{}-{}.zip", crate::agentbin::VERSION, arch.rust()),
        };
        store
            .put(&key, &file, &sha)
            .await
            .map_err(anyhow::Error::msg)?;
        let _ = std::fs::remove_file(&file);
        Ok(format!("s3://{}/{key}", bucket.name))
    }

    /// Reads every microVM's state from Lambda now and then, and those that
    /// change more often: what it suspended, resumed or let go of, and what
    /// Lambda ended by itself.
    async fn follow_states(&self) {
        let due = lock(&self.inner.listed_at).is_none_or(|at| at.elapsed() >= LIST_EVERY);
        if !due {
            return;
        }
        let Ok(api) = self.api().await else { return };
        let arn = lock(&self.inner.image).arn.clone();
        let Some(arn) = arn else { return };
        let listed = match api.list(&arn).await {
            Ok(items) => items,
            Err(e) => {
                self.note(Err(&e), "listing its microVMs");
                return;
            }
        };
        *lock(&self.inner.listed_at) = Some(Instant::now());
        let live: HashMap<String, String> = listed
            .into_iter()
            .map(|i| (i.microvm_id, i.state))
            .collect();
        let busy: Vec<String> = lock(&self.inner.busy).keys().cloned().collect();
        let now = now_ms();
        // Those the list says are gone, and those it lacks: run from
        // another image (the settings' before they changed), or gone.
        let (gone, unlisted): (Vec<_>, Vec<_>) = lock(&self.inner.saved)
            .vms
            .iter()
            .filter(|v| !busy.contains(&v.name))
            // Just run: a list may not have it yet.
            .filter(|v| now - v.since > LISTED_AFTER.as_millis() as i64)
            .filter_map(|v| {
                let id = v.id.clone()?;
                match live.get(&id).map(String::as_str) {
                    Some("TERMINATED" | "TERMINATING") => Some((v.name.clone(), id, true)),
                    None => Some((v.name.clone(), id, false)),
                    Some(_) => None,
                }
            })
            .partition(|(_, _, listed)| *listed);
        for (name, id, _) in gone {
            tracing::info!("{name}'s microVM {id} is gone");
            self.forget_if(&name, &id);
        }
        for (name, id, _) in unlisted {
            let gone = match api.get(&id).await {
                Ok(m) => m.gone(),
                Err(e) => e.not_found(),
            };
            if gone {
                tracing::info!("{name}'s microVM {id} is gone");
                self.forget_if(&name, &id);
            }
        }
    }

    /// Forgets `name`'s microVM if it is still `id`, and no session's host
    /// works on it now: one that a session's next run replaced while the
    /// upkeep asked about it stays.
    fn forget_if(&self, name: &str, id: &str) {
        if lock(&self.inner.busy).contains_key(name) {
            return;
        }
        let forgot = {
            let mut saved = lock(&self.inner.saved);
            let had = saved.vms.len();
            saved
                .vms
                .retain(|v| !(v.name == name && v.id.as_deref() == Some(id)));
            saved.vms.len() < had
        };
        if forgot {
            lock(&self.inner.tokens).remove(id);
            self.save();
            self.note_changed();
        }
    }

    /// Lets go of microVMs no session or pool needs: those whose session's
    /// run ended, once suspended for the settings' while or near their end.
    /// A session that runs lets its own go, saving its snapshot first.
    ///
    /// One whose session's run ended while it wasn't suspended (it was
    /// starting or resuming as the run ended, or its suspend failed) would
    /// run, and cost, until Lambda ends it: it suspends, to go once
    /// suspended for the settings' while, or goes now if it can't.
    async fn let_go_of_stale(&self, settings: &MicrovmSettings) {
        let now = now_ms();
        let busy: Vec<String> = lock(&self.inner.busy).keys().cloned().collect();
        let stale: Vec<(String, Option<String>)> = lock(&self.inner.saved)
            .vms
            .iter()
            .filter(|v| v.ended && !v.warm() && !v.going() && !busy.contains(&v.name))
            .filter(|v| {
                let suspended = v.state == MicrovmState::Suspended
                    && rules::terminate_at(v.suspended_at.unwrap_or(v.since), settings) <= now;
                suspended || rules::ending(v.started_at, now)
            })
            .map(|v| (v.name.clone(), v.id.clone()))
            .collect();
        for (name, id) in &stale {
            // Another's terminate took a while: a session's next run may
            // have taken it, or run a new one, meanwhile.
            if !self.still_ended(name, id.as_deref()) {
                continue;
            }
            tracing::info!("letting {name}'s microVM go");
            self.terminate_vm(name).await;
        }
        let now = now_ms();
        let busy: Vec<String> = lock(&self.inner.busy).keys().cloned().collect();
        let loose: Vec<(String, Option<String>)> = lock(&self.inner.saved)
            .vms
            .iter()
            .filter(|v| v.ended && !v.warm() && !v.going() && !busy.contains(&v.name))
            .filter(|v| !stale.iter().any(|(n, _)| *n == v.name))
            .filter(|v| !matches!(v.state, MicrovmState::Suspended | MicrovmState::Terminating))
            .filter(|v| now - v.since > LOOSE_AFTER.as_millis() as i64)
            .map(|v| (v.name.clone(), v.id.clone()))
            .collect();
        for (name, id) in loose {
            if !self.still_ended(&name, id.as_deref()) {
                continue;
            }
            let suspended = match &id {
                Some(_) => {
                    tracing::info!("{name}'s run ended, but its microVM runs: suspending it");
                    let sb = Sandbox {
                        name: name.clone(),
                        root: None,
                    };
                    match self.suspend(&sb).await {
                        Ok(()) => true,
                        Err(e) => {
                            tracing::warn!("{name}: {e:#}");
                            false
                        }
                    }
                }
                None => false,
            };
            // As it tried to suspend, for up to a minute, a session's next
            // run may have taken it back, or run a new one by its name.
            if !suspended && self.still_ended(&name, id.as_deref()) {
                tracing::info!("letting {name}'s microVM go");
                self.terminate_vm(&name).await;
            }
        }
    }

    /// Whether `name`'s microVM is still the one `id` names (or one still
    /// with none), its session's run ended, and no session's host works on
    /// it: what the upkeep checks again after an await, before it lets one
    /// go by its name.
    fn still_ended(&self, name: &str, id: Option<&str>) -> bool {
        !lock(&self.inner.busy).contains_key(name)
            && self
                .vm(name)
                .is_some_and(|v| v.ended && v.id.as_deref() == id)
    }

    /// Keeps the settings' `warm` microVMs started and suspended.
    async fn keep_warm(&self, settings: &MicrovmSettings) {
        let Ok((_, fingerprint, _)) = self.ready() else {
            return;
        };
        // Not while AWS refuses, slows the host down or can't be reached:
        // a quota reached, say.
        if lock(&self.inner.problem).as_ref().is_some_and(|p| {
            matches!(
                p.kind.as_str(),
                "quota" | "access" | "credentials" | "capacity" | "throttled" | "unreachable"
            )
        }) && now_ms() - lock(&self.inner.problem).as_ref().map_or(0, |p| p.since) < 5 * 60_000
        {
            return;
        }
        let now = now_ms();
        let warm: Vec<WarmVm> = lock(&self.inner.saved)
            .vms
            .iter()
            .filter(|v| v.warm())
            .map(warm_of)
            .collect();
        let plan = rules::plan(
            &warm,
            settings.warm as usize,
            self.room(settings),
            &fingerprint,
            now,
        );
        for name in plan.retire {
            let me = self.clone();
            tokio::spawn(async move { me.terminate_vm(&name).await });
        }
        // One that failed lately (a refusal the pause above doesn't cover:
        // Lambda found the request wrong, say) would fail again at once.
        let failed_lately =
            lock(&self.inner.warm_failed_at).is_some_and(|at| at.elapsed() < WARM_AGAIN);
        let start = if failed_lately { 0 } else { plan.start };
        for _ in 0..start {
            let name = format!("warm-{}", hex::encode(fctl_domain::random_bytes::<6>()));
            let vm = self.new_vm(&name, &fingerprint);
            // Held as it starts, so that the next plan counts it.
            self.put(vm.clone());
            let me = self.clone();
            tokio::spawn(async move {
                if let Err(e) = me.warm_up(&name, vm).await {
                    tracing::warn!("a warm microVM: {e:#}");
                    *lock(&me.inner.warm_failed_at) = Some(Instant::now());
                    me.terminate_vm(&name).await;
                }
                me.inner.wake.notify_one();
            });
        }
    }

    /// Runs a microVM for the pool, waits for `microvm-serve`, and suspends
    /// it.
    async fn warm_up(&self, name: &str, vm: Vm) -> Result<()> {
        self.run_vm(name, vm).await?;
        self.answer(name).await?;
        // A session may have taken it meanwhile.
        if self.vm(name).is_none() {
            return Ok(());
        }
        let sb = Sandbox {
            name: name.to_owned(),
            root: None,
        };
        self.suspend(&sb).await
    }

    /// How its microVMs are, for the runner's heartbeats: with every one,
    /// the sessions they run named by the sandboxes' names.
    pub fn report(&self) -> MicrovmReport {
        let settings = self.settings();
        let vms = lock(&self.inner.saved).vms.clone();
        let image = lock(&self.inner.image).report.clone();
        let mut r = MicrovmReport {
            region: lock(&self.inner.region).clone(),
            account: image
                .as_ref()
                .and_then(|i| rules::image_arn(&i.arn).map(|a| a.account.to_owned())),
            configured: settings.is_some(),
            image,
            max: settings.as_ref().map_or(0, |s| s.max_microvms),
            problem: lock(&self.inner.problem).clone(),
            ..MicrovmReport::default()
        };
        for v in &vms {
            let counted = match (v.warm(), v.state) {
                (true, MicrovmState::Suspended) => &mut r.warm,
                (false, MicrovmState::Suspended) => &mut r.suspended,
                (false, MicrovmState::Running) => &mut r.running,
                _ => &mut r.changing,
            };
            *counted += 1;
            let Some(id) = v.id.clone() else { continue };
            r.vms.push(MicrovmVm {
                id,
                state: v.state,
                session: (!v.warm())
                    .then(|| crate::driver::session_of(&v.name))
                    .flatten()
                    .map(fctl_proto::SessionId),
                since: v.since,
                started_at: v.started_at,
                ends_at: rules::ends_at(v.started_at),
                terminates_at: settings.as_ref().and_then(|s| {
                    (v.state == MicrovmState::Suspended && !v.warm())
                        .then(|| rules::terminate_at(v.suspended_at.unwrap_or(v.since), s))
                }),
                image_version: v.image_version.clone(),
            });
        }
        r
    }
}

fn warm_of(v: &Vm) -> WarmVm {
    WarmVm {
        id: v.name.clone(),
        state: match v.state {
            MicrovmState::Suspended if v.id.is_some() => PoolState::Ready,
            MicrovmState::Terminating => PoolState::Going,
            _ => PoolState::Changing,
        },
        started_at: v.started_at,
        fingerprint: v.fingerprint.clone(),
    }
}

/// The client token of one try at having Lambda build the image: its own,
/// as Lambda answers a token it had before with what it answered then (the
/// version that failed, the build tried again) or refuses it with other
/// settings. The tries of one call, which [`Api`] makes, share it.
fn build_token(fctl: &str) -> String {
    format!(
        "fctl-{}-{}",
        fctl.replace('.', "-"),
        hex::encode(fctl_domain::random_bytes::<8>())
    )
}

/// What AWS's answer means for the runner, in a sentence for people.
pub fn problem_words(e: &api::Error, doing: &str) -> String {
    let doing = if doing.is_empty() {
        "asking Lambda"
    } else {
        doing
    };
    match e.kind() {
        "access" => format!(
            "AWS refused {doing}: the host's role lacks a permission ({e}). Open the runner on its workspace's Runners tab for the policy it needs"
        ),
        "credentials" => format!("The host has no AWS keys for {doing}: {}", e.message),
        "quota" => format!(
            "The account's quota for Lambda microVMs is reached ({e}): new sessions wait. Lower the runner's most microVMs, or ask AWS for more"
        ),
        "capacity" => {
            format!("Lambda has no capacity for more microVMs just now ({e}): it tries again")
        }
        "throttled" => format!("Lambda asks the host to slow down ({e})"),
        "unreachable" => format!("The host couldn't reach Lambda for {doing}: {}", e.message),
        "settings" => format!("Lambda refused {doing}: {e}"),
        _ => format!("Lambda failed {doing}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A stand-in for Lambda's API: `TerminateMicrovm` answers a server
    /// error to its first `fail` requests, then as it should, and
    /// `RunMicrovm` runs `mvm-found`, as Lambda answers a request again
    /// with its client token. `mvm-alive` suspends, and is suspended;
    /// `mvm-taken` refuses to suspend, after 300 ms; no other microVM is
    /// found, and a list has none. Its URL, and the requests it had.
    async fn lambda(
        fail: usize,
        throttled: usize,
    ) -> anyhow::Result<(String, Arc<Mutex<Vec<String>>>)> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let had: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = had.clone();
        tokio::spawn(async move {
            while let Ok((mut conn, _)) = listener.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = vec![0u8; 1 << 14];
                    let end = loop {
                        let n = match conn.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend(chunk.iter().take(n));
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break i + 4;
                        }
                    };
                    let head =
                        String::from_utf8_lossy(buf.get(..end).unwrap_or_default()).to_string();
                    let length: usize = head
                        .lines()
                        .find_map(|l| {
                            l.split_once(':')
                                .filter(|(n, _)| n.eq_ignore_ascii_case("content-length"))
                        })
                        .and_then(|(_, v)| v.trim().parse().ok())
                        .unwrap_or(0);
                    while buf.len() < end + length {
                        match conn.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend(chunk.iter().take(n)),
                        }
                    }
                    let first = head.lines().next().unwrap_or_default().to_owned();
                    let mut parts = first.split(' ');
                    let request = format!(
                        "{} {}",
                        parts.next().unwrap_or_default(),
                        parts.next().unwrap_or_default()
                    );
                    let run = format!("POST /{}/microvms", api::VERSION);
                    let alive = format!("/{}/microvms/mvm-alive", api::VERSION);
                    let (terminates, runs) = {
                        let Ok(mut log) = log.lock() else { return };
                        log.push(request.clone());
                        (
                            log.iter().filter(|r| r.starts_with("DELETE ")).count(),
                            log.iter().filter(|r| **r == run).count(),
                        )
                    };
                    let taken = format!("POST /{}/microvms/mvm-taken/suspend", api::VERSION);
                    if request == taken {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                    let (status, body) = if request.starts_with("DELETE ") {
                        if terminates <= fail {
                            ("500 Internal Server Error", r#"{"message":"try again"}"#)
                        } else {
                            ("200 OK", "{}")
                        }
                    } else if request == run {
                        if runs <= throttled {
                            (
                                "429 Too Many Requests",
                                r#"{"__type":"ThrottlingException"}"#,
                            )
                        } else {
                            ("200 OK", r#"{"microvmId":"mvm-found","state":"PENDING"}"#)
                        }
                    } else if request == taken {
                        (
                            "400 Bad Request",
                            r#"{"__type":"ValidationException","message":"no"}"#,
                        )
                    } else if request == format!("POST {alive}/suspend") {
                        ("200 OK", "{}")
                    } else if request == format!("GET {alive}") {
                        ("200 OK", r#"{"microvmId":"mvm-alive","state":"SUSPENDED"}"#)
                    } else if request.starts_with(&format!("GET /{}/microvms?", api::VERSION)) {
                        ("200 OK", r#"{"items":[]}"#)
                    } else {
                        ("404 Not Found", r#"{"message":"no such thing"}"#)
                    };
                    let answer = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = conn.write_all(answer.as_bytes()).await;
                    let _ = conn.shutdown().await;
                });
            }
        });
        Ok((url, had))
    }

    fn driver(dir: &std::path::Path, url: &str) -> anyhow::Result<LambdaDriver> {
        let mut cfg = HostConfig {
            data_dir: Some(dir.to_path_buf()),
            ..HostConfig::default()
        };
        cfg.lambda.endpoint = Some(url.to_owned());
        cfg.lambda.region = Some("us-east-1".into());
        let d = LambdaDriver::new(&cfg);
        let keys = Keys::fixed(
            "us-east-1",
            fctl_domain::sigv4::Credentials {
                access_key_id: "AKIDTEST".into(),
                secret_access_key: "test".into(),
                session_token: None,
            },
        );
        let api = Api::new(Arc::new(keys), Some(url))
            .map_err(anyhow::Error::msg)?
            .with_first_wait(Duration::from_millis(1));
        *lock(&d.inner.api) = Some(Arc::new(api));
        Ok(d)
    }

    fn run_request(token: &str) -> api::RunRequest {
        api::RunRequest {
            client_token: token.to_owned(),
            image_identifier: "arn:aws:lambda:us-east-1:123456789012:microvm-image:fctl-sandbox"
                .into(),
            image_version: Some("1".into()),
            execution_role_arn: None,
            idle_policy: api::IdlePolicy {
                auto_resume_enabled: false,
                max_idle_duration_seconds: 28_800,
                suspended_duration_seconds: 4_200,
            },
            ingress_network_connectors: vec![],
            egress_network_connectors: vec![],
            kms_key_identifier: None,
            logging: None,
            maximum_duration_in_seconds: MAX_LIFETIME_SECS,
            run_hook_payload: "{}".into(),
        }
    }

    fn names(d: &LambdaDriver) -> Vec<String> {
        lock(&d.inner.saved)
            .vms
            .iter()
            .map(|v| v.name.clone())
            .collect()
    }

    /// Makes the records due for the upkeep's next try.
    fn age(d: &LambdaDriver) {
        for v in &mut lock(&d.inner.saved).vms {
            v.since -= GOING_AGAIN.as_millis() as i64 + 1_000;
        }
    }

    #[tokio::test]
    async fn microvms_aws_hasnt_let_go_of_are_kept_and_terminated_again() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        // Each call tries four times: the first call fails throughout.
        let (url, had) = lambda(api::TRIES as usize, 0).await?;
        let d = driver(dir.path(), &url)?;
        let mut vm = d.new_vm("fctl-ses-a", "f");
        vm.id = Some("mvm-a1b2c3d4".into());
        vm.state = MicrovmState::Suspended;
        d.put(vm);

        d.terminate_vm("fctl-ses-a").await;
        // Its sandbox's name is free, and the host keeps it as going.
        assert_eq!(names(&d), ["going-a1b2c3d4"]);
        assert!(d.list().is_empty());
        let kept = d
            .vm("going-a1b2c3d4")
            .ok_or_else(|| anyhow::anyhow!("not kept"))?;
        assert_eq!(kept.state, MicrovmState::Terminating);
        // It survives a restart.
        let again = driver(dir.path(), &url)?;
        assert_eq!(names(&again), ["going-a1b2c3d4"]);

        // Not yet due: nothing is asked.
        d.retry_going().await;
        assert_eq!(names(&d), ["going-a1b2c3d4"]);
        age(&d);
        d.retry_going().await;
        assert!(names(&d).is_empty());
        let deletes = lock(&had)
            .iter()
            .filter(|r| r.as_str() == format!("DELETE /{}/microvms/mvm-a1b2c3d4", api::VERSION))
            .count();
        assert_eq!(deletes, api::TRIES as usize + 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_microvm_whose_run_went_unanswered_is_found_by_its_token_and_let_go()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (url, had) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        let mut vm = d.new_vm("warm-1", "f");
        vm.run = Some(run_request(&vm.client_token));
        d.put(vm);
        d.terminate_vm("warm-1").await;
        let going = names(&d);
        assert_eq!(going.len(), 1);
        assert!(going.iter().all(|n| n.starts_with("going-")), "{going:?}");
        age(&d);
        d.retry_going().await;
        assert!(names(&d).is_empty());
        let asked = lock(&had).clone();
        assert_eq!(
            asked,
            [
                format!("POST /{}/microvms", api::VERSION),
                format!("DELETE /{}/microvms/mvm-found", api::VERSION),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_upkeep_lets_go_only_of_microvms_whose_run_ended() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (url, had) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        let settings = rules::defaults(MicrovmImage::Own {
            arn: "arn:aws:lambda:us-east-1:123456789012:microvm-image:agents".into(),
            version: None,
        });
        // Both near Lambda's end for them, and both suspended past the
        // settings' while: the session that runs lets its own go.
        let long_ago = now_ms() - MAX_LIFETIME_SECS as i64 * 1000 + 5 * 60_000;
        for (name, ended) in [("fctl-ses-live", false), ("fctl-ses-done", true)] {
            let mut vm = d.new_vm(name, "f");
            vm.id = Some(format!("mvm-{name}"));
            vm.state = MicrovmState::Suspended;
            vm.started_at = long_ago;
            vm.suspended_at = Some(long_ago);
            vm.ended = ended;
            d.put(vm);
        }
        d.let_go_of_stale(&settings).await;
        assert_eq!(names(&d), ["fctl-ses-live"]);
        assert_eq!(
            lock(&had).clone(),
            [format!(
                "DELETE /{}/microvms/mvm-fctl-ses-done",
                api::VERSION
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn microvms_aws_may_still_run_count_against_the_most() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (url, _) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        let mut settings = rules::defaults(MicrovmImage::Own {
            arn: "arn:aws:lambda:us-east-1:123456789012:microvm-image:agents".into(),
            version: None,
        });
        settings.max_microvms = 2;
        let mut session = d.new_vm("fctl-ses-a", "f");
        session.id = Some("mvm-a".into());
        d.put(session);
        assert_eq!(d.room(&settings), 1);
        let mut going = d.new_vm("going-b", "f");
        going.id = Some("mvm-b".into());
        going.state = MicrovmState::Terminating;
        d.put(going);
        assert_eq!(d.room(&settings), 0);
        Ok(())
    }

    #[tokio::test]
    async fn sessions_make_room_only_where_they_hold_it() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (url, _) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        let mut settings = rules::defaults(MicrovmImage::Own {
            arn: "arn:aws:lambda:us-east-1:123456789012:microvm-image:agents".into(),
            version: None,
        });
        settings.max_microvms = 2;
        settings.warm = 0;
        *lock(&d.inner.settings) = Some(settings);
        let mut session = d.new_vm("fctl-ses-a", "f");
        session.id = Some("mvm-a".into());
        session.state = MicrovmState::Suspended;
        d.put(session);
        let mut going = d.new_vm("going-b", "f");
        going.id = Some("mvm-b".into());
        going.state = MicrovmState::Terminating;
        d.put(going);
        // No room, but what holds it goes by itself: no session is let go.
        assert!(!d.full());
        let mut other = d.new_vm("fctl-ses-c", "f");
        other.id = Some("mvm-c".into());
        d.put(other);
        assert!(d.full());
        Ok(())
    }

    #[tokio::test]
    async fn a_warm_run_a_restart_cut_short_is_let_go_of() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (url, had) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        let mut vm = d.new_vm("warm-1", "f");
        vm.run = Some(run_request(&vm.client_token));
        d.put(vm);
        // Just asked: it may still be answered.
        d.retry_going().await;
        assert_eq!(names(&d), ["warm-1"]);
        d.update("warm-1", |v| {
            v.since -= UNANSWERED_AFTER.as_millis() as i64 + 1_000;
        });
        d.retry_going().await;
        let going = names(&d);
        assert!(
            going.len() == 1 && going.iter().all(|n| n.starts_with("going-")),
            "{going:?}"
        );
        // Asked again, its client token finds what Lambda ran, which goes.
        age(&d);
        d.retry_going().await;
        assert!(names(&d).is_empty());
        assert_eq!(
            lock(&had).clone(),
            [
                format!("POST /{}/microvms", api::VERSION),
                format!("DELETE /{}/microvms/mvm-found", api::VERSION),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_throttled_replay_asks_again_rather_than_forget() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        // A whole call's tries throttled, then answered.
        let (url, had) = lambda(0, api::TRIES as usize).await?;
        let d = driver(dir.path(), &url)?;
        let mut vm = d.new_vm("going-run", "f");
        vm.run = Some(run_request(&vm.client_token));
        vm.state = MicrovmState::Terminating;
        vm.ended = true;
        d.put(vm);
        age(&d);
        d.retry_going().await;
        // The first try may have run it: kept, for the next.
        assert_eq!(names(&d), ["going-run"]);
        age(&d);
        d.retry_going().await;
        assert!(names(&d).is_empty());
        let asked = lock(&had).clone();
        assert_eq!(
            asked.last(),
            Some(&format!("DELETE /{}/microvms/mvm-found", api::VERSION))
        );
        Ok(())
    }

    #[tokio::test]
    async fn one_past_lambdas_end_for_it_is_forgotten_without_asking() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (url, had) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        let mut vm = d.new_vm("going-old", "f");
        vm.id = Some("mvm-old".into());
        vm.state = MicrovmState::Terminating;
        vm.started_at = now_ms() - 9 * 3_600_000;
        d.put(vm);
        age(&d);
        d.retry_going().await;
        assert!(names(&d).is_empty());
        assert!(lock(&had).is_empty());
        Ok(())
    }

    fn own_image() -> MicrovmSettings {
        rules::defaults(MicrovmImage::Own {
            arn: "arn:aws:lambda:us-east-1:123456789012:microvm-image:agents".into(),
            version: None,
        })
    }

    #[tokio::test]
    async fn microvms_whose_run_ended_unsuspended_suspend_or_go() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (url, had) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        let long_ago = now_ms() - LOOSE_AFTER.as_millis() as i64 - 1_000;
        // Resuming as its run ended: it runs, and suspends.
        let mut alive = d.new_vm("fctl-ses-alive", "f");
        alive.id = Some("mvm-alive".into());
        alive.state = MicrovmState::Running;
        alive.ended = true;
        alive.since = long_ago;
        d.put(alive);
        // Asked to run, never answered nor kept: nothing ran.
        let mut never = d.new_vm("fctl-ses-never", "f");
        never.ended = true;
        never.since = long_ago;
        d.put(never);
        // A session's run goes on in it.
        let mut live = d.new_vm("fctl-ses-live", "f");
        live.id = Some("mvm-live".into());
        live.state = MicrovmState::Running;
        live.since = long_ago;
        d.put(live);
        // Its run just ended: the session's host may suspend it yet.
        let mut just = d.new_vm("fctl-ses-just", "f");
        just.id = Some("mvm-just".into());
        just.state = MicrovmState::Running;
        just.ended = true;
        d.put(just);

        d.let_go_of_stale(&own_image()).await;
        assert_eq!(
            names(&d),
            ["fctl-ses-alive", "fctl-ses-live", "fctl-ses-just"]
        );
        let state = |n: &str| d.vm(n).map(|v| v.state);
        assert_eq!(state("fctl-ses-alive"), Some(MicrovmState::Suspended));
        assert_eq!(state("fctl-ses-live"), Some(MicrovmState::Running));
        assert_eq!(state("fctl-ses-just"), Some(MicrovmState::Running));
        let asked = lock(&had).clone();
        assert_eq!(
            asked.first(),
            Some(&format!(
                "POST /{}/microvms/mvm-alive/suspend",
                api::VERSION
            ))
        );
        assert!(asked.iter().all(|r| r.contains("mvm-alive")), "{asked:?}");
        Ok(())
    }

    #[tokio::test]
    async fn one_a_session_took_back_as_it_failed_to_suspend_stays() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (url, had) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        let mut vm = d.new_vm("fctl-ses-taken", "f");
        vm.id = Some("mvm-taken".into());
        vm.state = MicrovmState::Running;
        vm.ended = true;
        vm.since -= LOOSE_AFTER.as_millis() as i64 + 1_000;
        d.put(vm);
        let sweep = {
            let d = d.clone();
            tokio::spawn(async move { d.let_go_of_stale(&own_image()).await })
        };
        // The session's next run takes it as it suspends.
        let suspend = format!("POST /{}/microvms/mvm-taken/suspend", api::VERSION);
        let until = Instant::now() + Duration::from_secs(10);
        while !lock(&had).contains(&suspend) {
            anyhow::ensure!(Instant::now() < until, "it never suspended");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _busy = d.busy("fctl-ses-taken");
        d.update("fctl-ses-taken", |v| v.ended = false);
        sweep.await?;
        assert_eq!(names(&d), ["fctl-ses-taken"]);
        assert_eq!(lock(&had).clone(), [suspend]);
        Ok(())
    }

    #[tokio::test]
    async fn the_warm_pool_waits_after_a_start_that_failed() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        // It runs mvm-found, which is then nowhere to be found.
        let (url, had) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        let mut settings = own_image();
        settings.warm = 1;
        *lock(&d.inner.settings) = Some(settings.clone());
        {
            let mut image = lock(&d.inner.image);
            image.arn = Some("arn:aws:lambda:us-east-1:123456789012:microvm-image:agents".into());
            image.version = Some("1".into());
        }
        d.keep_warm(&settings).await;
        let until = Instant::now() + Duration::from_secs(10);
        while lock(&d.inner.warm_failed_at).is_none() || !names(&d).is_empty() {
            anyhow::ensure!(Instant::now() < until, "the warm microVM didn't fail");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Not again at once.
        d.keep_warm(&settings).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(names(&d).is_empty());
        let runs = lock(&had)
            .iter()
            .filter(|r| **r == format!("POST /{}/microvms", api::VERSION))
            .count();
        assert_eq!(runs, 1);
        Ok(())
    }

    #[tokio::test]
    async fn microvms_another_image_runs_are_kept_and_gone_ones_forgotten() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        // Its list of this image's microVMs has none.
        let (url, _) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        lock(&d.inner.image).arn =
            Some("arn:aws:lambda:us-east-1:123456789012:microvm-image:new".into());
        for (name, id) in [("fctl-ses-a", "mvm-alive"), ("fctl-ses-b", "mvm-gone")] {
            let mut vm = d.new_vm(name, "f");
            vm.id = Some(id.into());
            vm.state = MicrovmState::Suspended;
            vm.since -= LISTED_AFTER.as_millis() as i64 + 1_000;
            d.put(vm);
        }
        d.follow_states().await;
        assert_eq!(names(&d), ["fctl-ses-a"]);
        Ok(())
    }

    #[tokio::test]
    async fn an_image_archive_that_didnt_upload_is_said_and_waits() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        // The image isn't there yet: fctl builds it.
        let (url, had) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        let settings = rules::defaults(MicrovmImage::Managed {
            artifacts: "not-a-bucket".into(),
            build_role_arn: "arn:aws:iam::123456789012:role/builds".into(),
            name: None,
        });
        d.keep_image(&settings).await?;
        let report = lock(&d.inner.image).report.clone();
        let report = report.ok_or_else(|| anyhow::anyhow!("no report"))?;
        assert_eq!(report.status, MicrovmImageStatus::Failed);
        let why = report.error.unwrap_or_default();
        assert!(
            why.starts_with(
                "The host couldn't put what Lambda builds the image from in not-a-bucket: "
            ),
            "{why}"
        );
        let problem = lock(&d.inner.problem).clone();
        assert_eq!(
            problem.map(|p| (p.kind, p.message)),
            Some(("other".into(), why.clone()))
        );
        // Looked at again, it waits, and still says why.
        lock(&d.inner.image).looked_at = None;
        d.keep_image(&settings).await?;
        let again = lock(&d.inner.image).report.clone();
        assert_eq!(
            again.and_then(|r| r.error),
            Some(format!("{why}; it tries again in 30 minutes"))
        );
        // Lambda was never asked to build it.
        let asked = lock(&had).clone();
        assert!(asked.iter().all(|r| r.starts_with("GET ")), "{asked:?}");
        Ok(())
    }

    #[test]
    fn each_try_at_a_build_has_its_own_token() {
        let (a, b) = (build_token("0.40.4"), build_token("0.40.4"));
        assert_ne!(a, b);
        assert!(a.starts_with("fctl-0-40-4-"), "{a}");
        assert!(
            a.len() <= 64 && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
            "{a}"
        );
    }

    #[tokio::test]
    async fn a_refused_build_leaves_ready_only_a_driver_with_a_version_to_run() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let (url, _) = lambda(0, 0).await?;
        let d = driver(dir.path(), &url)?;
        d.set_settings(Some(rules::defaults(MicrovmImage::Managed {
            artifacts: "s3://artifacts".into(),
            build_role_arn: "arn:aws:iam::123456789012:role/builds".into(),
            name: None,
        })));
        let refused = api::Error {
            status: 400,
            code: "ValidationException".into(),
            message: "The provided clientToken was used with different request parameters.".into(),
            retry_after: None,
            reached: true,
            before: false,
        };
        // The version built for the fctl before runs meanwhile.
        lock(&d.inner.image).version = Some("3".into());
        let why = d.build_refused(&refused, true);
        assert_eq!(
            why,
            "Lambda refused having Lambda build its image: Validation: The provided clientToken was used with different request parameters."
        );
        let info = d.probe().await;
        assert!(info.available, "{:?}", info.detail);
        assert_eq!(
            lock(&d.inner.problem).clone().map(|p| (p.kind, p.message)),
            Some(("other".into(), why.clone()))
        );
        // With none to run, the refusal is why it isn't ready.
        lock(&d.inner.image).version = None;
        *lock(&d.inner.problem) = None;
        d.build_refused(&refused, false);
        let info = d.probe().await;
        assert!(!info.available);
        assert_eq!(info.detail, Some(why));
        Ok(())
    }
}
