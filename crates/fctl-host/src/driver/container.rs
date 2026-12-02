//! Container drivers that shell out to a CLI: Apple `container` (one
//! lightweight VM per container) and the `docker` CLI (Docker, OrbStack,
//! Colima, Podman).
//!
//! Both get the same treatment: the sandbox is a long-lived container whose
//! main process just waits (`tail -f /dev/null`); fctl-agent is copied in and
//! started with a detached `exec`; the host talks to it through `exec -i
//! fctl-agent attach`.

use super::network::{self, Network, REACH_DIR, REACH_PREFIX};
use super::pulls::{self, PullProgress};
use super::stuck::{self, Stuck};
use super::{
    AGENT_DIR_SCRIPT, AGENT_PATH, AgentIo, BuildJob, COMMAND_TIMEOUT, DiskSpot, NotStarted,
    RAN_AS_ROOT_SCRIPT, SH, SLOW_COMMAND_TIMEOUT, Sandbox, SandboxInfo, SandboxSpec, Socket,
    TimedOut, USER_AGENT, attach_as_root, attach_as_user_script, install_as_user_script,
    ran_as_root, run_cmd_within, serve_as_root, serve_as_user_script, system_script, timed_out,
    unanswered,
};
use crate::caches::{self, Spot};
use crate::docker_access::Unreachable;
use anyhow::{Context, Result};
use fctl_domain::reach::Reach;
use fctl_proto::runner::{DriverInfo, SandboxSize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    Apple,
    Docker,
}

pub struct ContainerDriver {
    flavor: Flavor,
    bin: String,
    /// Whether it starts fctl-agent as root (`agent_as_root` in host.toml).
    agent_as_root: bool,
    /// Whether its sandboxes may reach cloud metadata services
    /// (`allow_cloud_metadata` in host.toml; [`Self::keep_off_metadata`]).
    cloud_metadata: bool,
    /// The pulls under way, by image: another pull of the same image waits
    /// for one rather than download it beside it.
    pulls: Mutex<HashMap<String, Arc<Pulling>>>,
    /// How often a pull says how far along it is, how long it waits
    /// before it tries again, and how long commands may take.
    pace: Pace,
    /// The sandboxes whose VMs stopped answering, with Apple's `container`
    /// ([`stuck`]).
    stuck: Stuck,
    /// Whether its sandboxes reach the network, with Apple's `container`
    /// ([`network`]), shared with a restart under way.
    network: Arc<Network>,
    /// Where fresh sandboxes find the host's fctl-agent, alone
    /// ([`network::agent_copy`]): `reach` in the host's data directory.
    reach_dir: Option<PathBuf>,
}

/// A pull under way, or one that was.
#[derive(Default)]
struct Pulling {
    /// Held while the image is pulled.
    held: tokio::sync::Mutex<()>,
    /// How far along it is, as it last said: pulls that wait for it say so
    /// too.
    progress: Mutex<Option<String>>,
    /// Which pulls started and ended, and why the last one failed.
    state: Mutex<PullState>,
}

impl Pulling {
    fn state(&self) -> std::sync::MutexGuard<'_, PullState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The pulls of an image, numbered as they start: pulls that waited for one
/// that failed fail with it, rather than each try again after it, one
/// after the other. One that starts waiting once it ended pulls again.
#[derive(Default)]
struct PullState {
    started: u64,
    ended: u64,
    /// The pull that failed last, and why.
    failed: Option<(u64, Failure)>,
}

impl PullState {
    /// The pull under way, if one is.
    fn under_way(&self) -> Option<u64> {
        (self.started > self.ended).then_some(self.started)
    }
}

/// Why a pull failed, for the pulls that waited for it: what it said, and
/// what it was (a broken-off download, a runtime that didn't answer), as
/// [`may_fall_back`] tells.
#[derive(Clone, Debug)]
struct Failure {
    why: String,
    /// How often its download broke off, when that is why ([`BrokeOff`]).
    broke_off: Option<u32>,
    /// Whether the session may start from the fallback image instead.
    falls_back: bool,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for Failure {}

impl Failure {
    fn of(e: &anyhow::Error) -> Self {
        Self {
            why: format!("{e:#}"),
            broke_off: None,
            falls_back: may_fall_back(e),
        }
    }

    fn error(&self) -> anyhow::Error {
        let e = anyhow::Error::new(self.clone());
        match self.broke_off {
            Some(tries) => e.context(BrokeOff { tries }),
            None => e,
        }
    }
}

#[derive(Clone, Copy)]
struct Pace {
    progress_every: Duration,
    first_wait: Duration,
    /// How long a command may take ([`COMMAND_TIMEOUT`]), and one that
    /// pulls an image or starts a new sandbox ([`SLOW_COMMAND_TIMEOUT`]).
    command: Duration,
    slow: Duration,
    /// [`stuck::STUCK_AFTER`], [`stuck::SLOW_START`] and
    /// [`stuck::FRESH_FOR`].
    stuck_after: Duration,
    slow_start: Duration,
    fresh_for: Duration,
    /// [`network::LOOK_EVERY`] and [`network::RESTART_EVERY`], and how
    /// long the host waits before it asks a second fresh sandbox whether
    /// it reaches the network, [`network::CONFIRM_AFTER`].
    look_every: Duration,
    restart_every: Duration,
    confirm_after: Duration,
    /// [`network::DOWN_HOLDS`].
    down_holds: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            progress_every: pulls::PROGRESS_EVERY,
            first_wait: pulls::FIRST_WAIT,
            command: COMMAND_TIMEOUT,
            slow: SLOW_COMMAND_TIMEOUT,
            stuck_after: stuck::STUCK_AFTER,
            slow_start: stuck::SLOW_START,
            fresh_for: stuck::FRESH_FOR,
            look_every: network::LOOK_EVERY,
            restart_every: network::RESTART_EVERY,
            confirm_after: network::CONFIRM_AFTER,
            down_holds: network::DOWN_HOLDS,
        }
    }
}

/// A pull whose download broke off as often as pulls are tried
/// ([`pulls::PULL_TRIES`]): the registry has the image, but the host
/// didn't get it.
#[derive(Debug)]
pub struct BrokeOff {
    pub tries: u32,
}

impl std::fmt::Display for BrokeOff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "its download broke off {} times", self.tries)
    }
}

/// One try at a pull.
struct Attempt {
    result: Result<()>,
    /// Whether it reached the image's content.
    fetching: bool,
    /// Whether it said in the log how far along it was.
    said: bool,
}

/// An image on this host, as its runtime describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageInfo {
    /// Docker's image ID, or with Apple's `container` the digest of the
    /// image's index: a pull that brings a newer build changes it. Empty
    /// when the runtime's description can't be read.
    pub id: String,
    /// Its labels (with Apple's `container`, those of each platform).
    pub labels: BTreeMap<String, String>,
}

/// The network Docker sandboxes join: a bridge whose containers reach the
/// internet but not each other (`enable_icc=false`). On Docker's default
/// network a session reaches what other sessions on the host serve, which
/// may be another workspace's.
pub const SANDBOX_NETWORK: &str = "fctl-sandboxes";
/// Whether a network lets its containers reach each other, as `docker
/// network inspect --format` prints it.
const ICC_FORMAT: &str = r#"{{index .Options "com.docker.network.bridge.enable_icc"}}"#;

/// How long `container system start` may take: it waits for the service to
/// answer, which after a restart takes longer than a command.
const SERVICE_START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3 * 60);

/// Why a sandbox wasn't created.
enum Create {
    /// Its image isn't on this host and pulling it failed.
    NoImage(anyhow::Error),
    Failed(anyhow::Error),
}

impl ContainerDriver {
    pub fn apple() -> Self {
        Self {
            flavor: Flavor::Apple,
            bin: std::env::var("FCTL_CONTAINER_BIN").unwrap_or_else(|_| "container".into()),
            agent_as_root: true,
            cloud_metadata: false,
            pulls: Mutex::default(),
            pace: Pace::default(),
            stuck: Stuck::default(),
            network: Arc::default(),
            reach_dir: None,
        }
    }

    pub fn docker() -> Self {
        Self {
            flavor: Flavor::Docker,
            bin: std::env::var("FCTL_DOCKER_BIN").unwrap_or_else(|_| "docker".into()),
            agent_as_root: true,
            cloud_metadata: false,
            pulls: Mutex::default(),
            pace: Pace::default(),
            stuck: Stuck::default(),
            network: Arc::default(),
            reach_dir: None,
        }
    }

    /// The driver, starting fctl-agent as root (`on`, the default) or as
    /// the image's user.
    pub fn agent_as_root(self, on: bool) -> Self {
        Self {
            agent_as_root: on,
            ..self
        }
    }

    /// The driver, whose fresh sandboxes find the host's fctl-agent in
    /// `dir`, which holds nothing else ([`network::agent_copy`]): with
    /// Apple's `container`, the host looks whether sandboxes reach the
    /// network with them.
    pub fn reach_dir(self, dir: PathBuf) -> Self {
        Self {
            reach_dir: Some(dir),
            ..self
        }
    }

    /// The driver, letting its sandboxes reach cloud metadata services
    /// (`on`) or keeping them off them (the default).
    pub fn allow_cloud_metadata(self, on: bool) -> Self {
        Self {
            cloud_metadata: on,
            ..self
        }
    }

    /// A driver whose CLI is `bin`, a stand-in.
    #[cfg(test)]
    pub(crate) fn with_bin(flavor: Flavor, bin: String) -> Self {
        Self {
            flavor,
            bin,
            agent_as_root: true,
            cloud_metadata: false,
            pulls: Mutex::default(),
            pace: Pace::default(),
            stuck: Stuck::default(),
            network: Arc::default(),
            reach_dir: None,
        }
    }

    /// The driver, saying how far along a pull is every `progress_every`
    /// and trying one again after `first_wait`, for tests.
    #[cfg(test)]
    pub(crate) fn paced(self, progress_every: Duration, first_wait: Duration) -> Self {
        Self {
            pace: Pace {
                progress_every,
                first_wait,
                ..self.pace
            },
            ..self
        }
    }

    /// The driver, whose commands may take `command` (ten times that to
    /// pull or start a new sandbox, which it watches for stuck VMs after
    /// `command`), and which takes a VM that doesn't answer within
    /// `stuck_after` for stuck, for tests.
    #[cfg(test)]
    pub(crate) fn timed(self, command: Duration, stuck_after: Duration) -> Self {
        Self {
            pace: Pace {
                command,
                slow: command * 10,
                stuck_after,
                slow_start: command,
                fresh_for: Duration::ZERO,
                ..self.pace
            },
            ..self
        }
    }

    /// The driver, whose sandboxes should reach `target` ([`network`]),
    /// which looks at their network every `look_every` and restarts Apple's
    /// `container` at most every `restart_every`, asking a second fresh
    /// sandbox at once, for tests.
    #[cfg(test)]
    pub(crate) fn networked(
        mut self,
        target: &str,
        look_every: Duration,
        restart_every: Duration,
    ) -> Self {
        self.network = Arc::new(Network::reaching(target));
        self.pace.look_every = look_every;
        self.pace.restart_every = restart_every;
        self.pace.confirm_after = Duration::ZERO;
        self
    }

    /// The driver, which takes sandboxes for back on the network once no
    /// fresh sandbox could tell for `down_holds`, for tests.
    #[cfg(test)]
    pub(crate) fn holding_down(mut self, down_holds: Duration) -> Self {
        self.pace.down_holds = down_holds;
        self
    }

    pub fn flavor_name(&self) -> &'static str {
        match self.flavor {
            Flavor::Apple => "apple",
            Flavor::Docker => "docker",
        }
    }

    /// [`Self::run`], with `input` for the command to read.
    async fn run_with_input(&self, args: &[&str], input: &[u8]) -> Result<String> {
        use tokio::io::AsyncWriteExt;
        let mut child = tokio::process::Command::new(&self.bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| super::spawn_error(&self.bin, e))?;
        let mut stdin = child.stdin.take().context("exec stdin")?;
        let input = input.to_vec();
        // A command that stops reading says why with its exit.
        let writer = tokio::spawn(async move {
            let _ = stdin.write_all(&input).await;
        });
        let limit = self.pace.command;
        let out = match tokio::time::timeout(limit, child.wait_with_output()).await {
            Ok(out) => out?,
            Err(_) => {
                let e = TimedOut {
                    command: super::command_line(&self.bin, args),
                    after: limit,
                };
                tracing::warn!("{e}");
                if stuck::waits_on_vms(args) {
                    self.unstick().await;
                }
                return Err(e.into());
            }
        };
        let _ = writer.await;
        self.answer(args, out)
    }

    async fn run(&self, args: &[&str]) -> Result<String> {
        // Pulling an image takes minutes, and so may `run`, which pulls one
        // that is missing.
        let limit = match args {
            ["pull", ..] | ["image", "pull", ..] | ["run", ..] => self.pace.slow,
            _ => self.pace.command,
        };
        let mut cmd = tokio::process::Command::new(&self.bin);
        cmd.args(args).stdin(Stdio::null());
        let line = || super::command_line(&self.bin, args);
        let out = match super::output_within(&mut cmd, &self.bin, line, limit).await {
            Ok(out) => self.answer(args, out),
            Err(e) => Err(e),
        }
        .map_err(|e| self.unreachable(e));
        // A stuck VM may hold it up: the host stops that one.
        if timed_out(&out) && stuck::waits_on_vms(args) {
            self.unstick().await;
        }
        out
    }

    /// What the command `args` printed, or why it failed: what it said on
    /// stderr. Where that is Apple's `container`'s own as it starts a
    /// sandbox or pulls an image, it prints its progress there too, a line
    /// a second while stderr isn't a terminal, of which the error keeps the
    /// last ([`apple_said`]); an `exec`'s is the sandbox's, kept whole.
    fn answer(&self, args: &[&str], out: std::process::Output) -> Result<String> {
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let progress = matches!(
                args,
                ["run" | "create" | "start", ..] | ["image", "pull", ..]
            );
            anyhow::bail!(
                "{} {} failed: {}",
                self.bin,
                args.first().copied().unwrap_or_default(),
                match self.flavor {
                    Flavor::Apple if progress => apple_said(&stderr),
                    _ => stderr.trim().to_owned(),
                }
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// `e`, or what keeps the docker CLI from the daemon when that is why
    /// it failed ([`Unreachable`]): then nothing it asked was answered.
    fn unreachable(&self, e: anyhow::Error) -> anyhow::Error {
        if self.flavor != Flavor::Docker || unanswered(&e) {
            return e;
        }
        match Unreachable::from_output(&format!("{e:#}")) {
            Some(why) => why.into(),
            None => e,
        }
    }

    /// Stops fctl's sandboxes whose VMs don't answer ([`stuck`]), once a
    /// command that waits on them ran out of time or while `run` takes
    /// long. Commands that run out of time meanwhile wait for what it
    /// finds, which stands for [`stuck::FRESH_FOR`].
    async fn unstick(&self) {
        // While the host restarts Apple's `container` ([`network`]),
        // commands wait on that, not on a VM.
        if self.flavor != Flavor::Apple || self.network.restarting.try_read().is_err() {
            return;
        }
        let mut looked = self.stuck.looked.lock().await;
        if looked.is_some_and(|at| at.elapsed() < self.pace.fresh_for) {
            return;
        }
        self.stop_stuck().await;
        *looked = Some(Instant::now());
    }

    /// Whether the host stopped the sandbox `name` since it last started,
    /// its VM having stopped answering ([`stuck`]).
    pub fn stopped_as_stuck(&self, name: &str) -> bool {
        self.stuck.stopped(name)
    }

    /// Why Apple's `container` runs no commands: VMs that don't answer,
    /// which the host doesn't stop ([`stuck`]). It looks again first, as
    /// they may have stopped since.
    pub async fn held_up(&self) -> Option<String> {
        self.stuck.held_up()?;
        self.unstick().await;
        self.stuck.held_up()
    }

    /// The running containers whose VMs don't answer `container stats`
    /// within `within`, fctl's sandboxes and any other, each with the
    /// processes that run its VM. An error when Apple's `container` doesn't
    /// list them.
    pub async fn not_answering(&self, within: Duration) -> Result<Vec<(String, Vec<i32>)>> {
        let list = ["list", "--format", "json"];
        let listed = run_cmd_within(&self.bin, &list, within.min(self.pace.command)).await?;
        let running = stuck::running_in(&listed);
        let answered = futures::future::join_all(running.iter().map(|name| async move {
            let stats = ["stats", "--no-stream", "--format", "json", name.as_str()];
            !timed_out(&run_cmd_within(&self.bin, &stats, within).await)
        }))
        .await;
        let stuck: Vec<String> = running
            .into_iter()
            .zip(answered)
            .filter_map(|(name, answered)| (!answered).then_some(name))
            .collect();
        if stuck.is_empty() {
            return Ok(Vec::new());
        }
        let ps = ["-A", "-ww", "-o", "pid=", "-o", "command="];
        let ps = match run_cmd_within("ps", &ps, COMMAND_TIMEOUT).await {
            Ok(out) => out,
            Err(e) => {
                tracing::warn!("listing processes to find those of VMs that don't answer: {e:#}");
                String::new()
            }
        };
        Ok(stuck
            .into_iter()
            .map(|name| {
                let pids = stuck::helpers_of(&ps, &name);
                (name, pids)
            })
            .collect())
    }

    /// Stops fctl's sandboxes whose VMs don't answer within
    /// [`stuck::STUCK_AFTER`], killing the process that runs each one's VM,
    /// and waits until Apple's `container` takes them for stopped. Others
    /// it leaves, saying so.
    async fn stop_stuck(&self) {
        let found = match self.not_answering(self.pace.stuck_after).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!("looking for sandboxes whose VMs don't answer: {e:#}");
                return;
            }
        };
        if found.is_empty() {
            tracing::info!("every running sandbox answers, so none holds up Apple's `container`");
        }
        let mut stopped = Vec::new();
        // Those the host leaves, which hold up Apple's `container` until
        // someone stops them: the driver isn't ready meanwhile.
        let mut left = Vec::new();
        for (name, pids) in found {
            let holds_up = "which holds up every sandbox of Apple's `container`";
            if !name.starts_with("fctl-") {
                let stop = match pids.as_slice() {
                    [] => "its container-runtime-linux process stops it".to_owned(),
                    pids => format!("`kill -9 {}` stops it", words_of(pids)),
                };
                left.push(format!(
                    "{name}'s VM does not answer, {holds_up}; it isn't one of fctl's, so the host leaves it to you: {stop}"
                ));
                continue;
            }
            if pids.is_empty() {
                left.push(format!(
                    "{name}'s VM does not answer, {holds_up}, and the host found no container-runtime-linux process of it to stop: `killall -9 container-apiserver; container system stop; container system start` stops every sandbox and starts Apple's `container` again"
                ));
                continue;
            }
            let sent = pids.iter().map(|pid| {
                use nix::sys::signal::{Signal, kill};
                (
                    *pid,
                    kill(nix::unistd::Pid::from_raw(*pid), Signal::SIGKILL),
                )
            });
            // One gone already, as it may be since `ps` listed it, went.
            let (killed, failed) = stuck::stopped_of(sent.collect());
            if killed.is_empty() {
                left.push(format!(
                    "{name}'s VM does not answer, {holds_up}, and the host couldn't stop it ({}): `kill -9 {}` stops it",
                    failed.join(", "),
                    words_of(&pids)
                ));
                continue;
            }
            self.stuck.note(&name);
            tracing::warn!(
                "{}",
                stuck::stopped_line(&name, self.pace.stuck_after, &killed)
            );
            stopped.push(name);
        }
        for why in &left {
            tracing::warn!("{why}");
        }
        self.stuck
            .hold_up((!left.is_empty()).then(|| left.join("; ")));
        // Apple's `container` takes each for stopped as it hears that its
        // helper went, which takes a moment.
        let until = Instant::now() + Duration::from_secs(30);
        for name in &stopped {
            while Instant::now() < until && self.listed_running(name).await {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }

    /// Whether Apple's `container` lists the sandbox `name` as running,
    /// asked without waiting on anything stuck ([`stuck::waits_on_vms`]).
    async fn listed_running(&self, name: &str) -> bool {
        let limit = self.pace.command.min(Duration::from_secs(10));
        let inspect = run_cmd_within(&self.bin, &["inspect", name], limit).await;
        inspect.is_ok_and(|out| {
            serde_json::from_str::<Value>(&out)
                .ok()
                .and_then(|v| {
                    v.pointer("/0/status/state")
                        .or_else(|| v.pointer("/0/status"))
                        .and_then(Value::as_str)
                        .map(|s| s == "running")
                })
                .unwrap_or(false)
        })
    }

    /// Waits while the host restarts Apple's `container` ([`network`]): what
    /// starts a sandbox, or fctl-agent in one, goes once it is back.
    async fn after_restart(&self) {
        drop(self.network.restarting.read().await);
    }

    /// Readies the network of the sandbox `sb`, before fctl-agent starts in
    /// it: with Apple's `container`, whether it reaches
    /// [`fctl_domain::reach::TARGET`] ([`network`]). When it doesn't, while
    /// this Mac does and fresh sandboxes don't either, the network that
    /// Apple's `container` gives every sandbox stopped working: the host
    /// restarts Apple's `container`, which starts `sb` again too, unless it
    /// did lately, and says so in the session's log (`log`). An error while
    /// sandboxes don't reach the network: the driver isn't ready meanwhile
    /// ([`Self::network_down`]), and the session waits for a runner rather
    /// than fail. `agent` is the host's fctl-agent for sandboxes, and
    /// `images` those a fresh sandbox may start from, which the host's own
    /// looks go by too.
    pub async fn ready_network(
        &self,
        sb: &Sandbox,
        agent: &Path,
        images: &[String],
        log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<()> {
        if self.flavor != Flavor::Apple {
            return Ok(());
        }
        self.network.remember(agent, images);
        let asked = Instant::now();
        // This Mac is off the network itself: nothing to bring back.
        if self.network.offline(asked) {
            return Ok(());
        }
        let why = match self.reach_in(sb).await {
            Some(Reach::Unreachable(why)) => why,
            Some(Reach::Reached) => {
                self.network.set_down(None);
                return Ok(());
            }
            None => return Ok(()),
        };
        let _looking = self.network.looking.lock().await;
        // Another look restarted Apple's `container` meanwhile, and this
        // sandbox with it.
        if self.network.restarted().is_some_and(|at| at >= asked) {
            self.started_again(sb).await?;
            if !matches!(self.reach_in(sb).await, Some(Reach::Unreachable(_))) {
                return Ok(());
            }
        }
        if !self.mac_reaches(log).await {
            return Ok(());
        }
        let target = self.network.target.clone();
        let (agent, images) = self.network.fresh(Some(agent), images);
        match self.reach_fresh(agent.as_deref(), &images).await {
            Some(Reach::Unreachable(fresh)) => {
                self.bring_back(&fresh, true, agent.as_deref(), &images, log)
                    .await?;
                self.started_again(sb).await
            }
            Some(Reach::Reached) => {
                self.network.note_own_doing(&sb.name, Instant::now());
                let line = network::own_doing_line(&target, &why);
                tracing::warn!("{}: {line}", sb.name);
                log(format!("{line}."));
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Why sandboxes of Apple's `container` don't reach the network, which
    /// the host couldn't bring back ([`network`]): the driver isn't ready
    /// meanwhile. Every [`network::LOOK_EVERY`] it looks again: while
    /// sessions' sandboxes run, whether one still reaches it, and while
    /// they don't, whether a fresh one does. When neither a sandbox nor a
    /// fresh one does while this Mac does, it restarts Apple's `container`,
    /// unless it did lately. Containers a restart couldn't start again it
    /// starts once Apple's `container` answers. `agent` is the host's
    /// fctl-agent for sandboxes and `images` those a fresh sandbox may start
    /// from, besides those the last session that started went by.
    pub async fn network_down(&self, agent: Option<&Path>, images: &[String]) -> Option<String> {
        if self.flavor != Flavor::Apple {
            return None;
        }
        if self.network.restarting.try_read().is_err() {
            return Some(network::restarting_now(&self.network.target));
        }
        start_left(&self.bin, &self.network, self.pace.command).await;
        // One look at a time: what another finds stands meanwhile.
        let Ok(_looking) = self.network.looking.try_lock() else {
            return self.network.down();
        };
        let now = Instant::now();
        if self.network.offline(now) || !self.network.look_now(now, self.pace.look_every) {
            return self.network.down();
        }
        let quiet = |_: String| {};
        let (agent, images) = self.network.fresh(agent, images);
        let target = fctl_domain::reach::host_of(&self.network.target).to_owned();
        if let Some((down, since)) = self.network.down_since() {
            return match self.reach_fresh(agent.as_deref(), &images).await {
                Some(Reach::Reached) => {
                    self.network.set_down(None);
                    tracing::info!("sandboxes reach {target} again");
                    None
                }
                // Known to be down: no need to ask twice.
                Some(Reach::Unreachable(why)) => {
                    if self.mac_reaches(&quiet).await {
                        let _ = self
                            .bring_back(&why, false, agent.as_deref(), &images, &quiet)
                            .await;
                    }
                    self.network.down()
                }
                // No fresh sandbox can tell: after a while sessions may
                // start, and look for themselves.
                None if now.saturating_duration_since(since) >= self.pace.down_holds => {
                    self.network.set_down(None);
                    tracing::info!(
                        "no fresh sandbox can tell whether sandboxes reach {target} again, so sessions start and look for themselves"
                    );
                    None
                }
                None => Some(down),
            };
        }
        // Nothing to do while they reach it, or no session's sandbox runs
        // to ask.
        let (name, _) = self.unreachable_in_running().await?;
        if !self.mac_reaches(&quiet).await {
            return None;
        }
        match self.reach_fresh(agent.as_deref(), &images).await {
            Some(Reach::Unreachable(why)) => {
                let _ = self
                    .bring_back(&why, true, agent.as_deref(), &images, &quiet)
                    .await;
                self.network.down()
            }
            Some(Reach::Reached) => {
                tracing::warn!(
                    "{name} doesn't reach {target}, though a fresh sandbox does: something in it keeps it from the network"
                );
                self.network.note_own_doing(&name, Instant::now());
                None
            }
            None => None,
        }
    }

    /// The first of the sessions' sandboxes that run to say whether it
    /// reaches the network, with why not, when it doesn't; `None` when it
    /// does, or none says (none runs, or theirs is an fctl-agent from
    /// before `reach`). Those that keep themselves off it aren't asked.
    async fn unreachable_in_running(&self) -> Option<(String, String)> {
        let now = Instant::now();
        let running: Vec<String> = self
            .list()
            .await
            .ok()?
            .into_iter()
            .filter(|sb| sb.running && super::session_of(&sb.name).is_some())
            .map(|sb| sb.name)
            .filter(|name| !self.network.own_doing(name, now))
            .collect();
        for name in running.into_iter().take(3) {
            let sb = Sandbox {
                name: name.clone(),
                root: None,
            };
            match self.reach_in(&sb).await {
                Some(Reach::Reached) => return None,
                Some(Reach::Unreachable(why)) => {
                    tracing::warn!("{name} doesn't reach the network: {why}");
                    return Some((name, why));
                }
                None => {}
            }
        }
        None
    }

    /// Whether a fresh sandbox of Apple's `container` reaches the network
    /// ([`Self::reach_fresh`]), for `fctl host doctor`, or why it can't
    /// tell; `None` with Docker.
    pub async fn fresh_reaches(
        &self,
        agent: Option<&Path>,
        images: &[String],
    ) -> Option<Result<Reach, String>> {
        if self.flavor != Flavor::Apple {
            return None;
        }
        Some(self.ask_fresh(agent, images).await)
    }

    /// Whether the sandbox `sb` reaches the network, as its fctl-agent says
    /// (`fctl-agent reach`): the host's, in `/opt/fctl/bin`, or where it
    /// doesn't run as root the user's own, in `~/.fctl/bin`. `None` when it
    /// says nothing, as one from before `reach` doesn't.
    async fn reach_in(&self, sb: &Sandbox) -> Option<Reach> {
        let within = network::REACH_WITHIN.as_secs().to_string();
        let target = self.network.target.as_str();
        let as_root = self.agent_root(sb).await.unwrap_or(self.agent_as_root);
        let as_user = format!(
            r#"a="{USER_AGENT}"; [ -x "$a" ] || a={AGENT_PATH}; exec "$a" reach "$1" --within "$2""#
        );
        let args: Vec<&str> = if as_root {
            vec![
                "exec", &sb.name, AGENT_PATH, "reach", target, "--within", &within,
            ]
        } else {
            vec![
                "exec", &sb.name, "sh", "-c", &as_user, "sh", target, &within,
            ]
        };
        match self.run(&args).await {
            Ok(out) => Reach::parse(&out),
            Err(e) => {
                tracing::debug!("asking {} whether it reaches the network: {e:#}", sb.name);
                None
            }
        }
    }

    /// Whether this Mac reaches [`fctl_domain::reach::TARGET`] itself, as it
    /// found less than [`network::OFFLINE_FOR`] ago, or now. One that
    /// doesn't wouldn't get its sandboxes' network back from a restart of
    /// Apple's `container`, and the host doesn't look at them meanwhile:
    /// `log` says so.
    async fn mac_reaches(&self, log: &(dyn Fn(String) + Send + Sync)) -> bool {
        let now = Instant::now();
        if self.network.offline(now) {
            return false;
        }
        match network::reach_from_here(&self.network.target, network::REACH_WITHIN).await {
            Ok(()) => true,
            Err(here) => {
                self.network.note_offline(now);
                let line = network::offline_line(&self.network.target, &here);
                tracing::warn!("{line}");
                log(format!("{line}."));
                false
            }
        }
    }

    /// Whether a fresh sandbox reaches the network: a short-lived one from
    /// the first of `images` that is here, on the network every sandbox
    /// joins, that runs nothing but the host's own fctl-agent (`agent`),
    /// from a directory of the host's that holds only a copy of it, mounted
    /// read-only ([`network::agent_copy`]). Nothing of a session's has run
    /// in it, so it says what Apple's `container` gives every sandbox.
    /// `None` when it can't tell ([`Self::ask_fresh`] says why).
    async fn reach_fresh(&self, agent: Option<&Path>, images: &[String]) -> Option<Reach> {
        self.ask_fresh(agent, images).await.ok()
    }

    /// [`Self::reach_fresh`], with why it can't tell.
    async fn ask_fresh(&self, agent: Option<&Path>, images: &[String]) -> Result<Reach, String> {
        let agent = agent.ok_or("there is no fctl-agent for sandboxes on this Mac yet")?;
        let dir = self
            .reach_dir
            .as_deref()
            .ok_or("the host has no directory to share fctl-agent from")?;
        let copy = network::agent_copy(agent, dir).map_err(|e| {
            let why = format!("copying fctl-agent into {}: {e}", dir.display());
            tracing::warn!("{why}, for a fresh sandbox");
            why
        })?;
        let source = dir
            .to_str()
            .filter(|d| !d.contains(','))
            .ok_or_else(|| format!("`--mount` can't take {}, with a comma", dir.display()))?;
        let mount = format!("type=bind,source={source},target={REACH_DIR},readonly");
        let file = copy
            .file_name()
            .and_then(|f| f.to_str())
            .ok_or_else(|| format!("{} has no name", copy.display()))?;
        let entrypoint = format!("{REACH_DIR}/{file}");
        let name = format!(
            "{REACH_PREFIX}{}",
            hex::encode(fctl_domain::random_bytes::<4>())
        );
        let within = network::REACH_WITHIN.as_secs().to_string();
        for image in images {
            if !self.has_image(image).await {
                continue;
            }
            let args = [
                "run",
                "--rm",
                "--name",
                &name,
                "--cpus",
                "1",
                "--memory",
                "512M",
                "--mount",
                &mount,
                "--entrypoint",
                &entrypoint,
                image,
                "reach",
                &self.network.target,
                "--within",
                &within,
            ];
            let limit = self.pace.command + network::REACH_WITHIN;
            return match run_cmd_within(&self.bin, &args, limit).await {
                Ok(out) => Reach::parse(&out).ok_or_else(|| "its fctl-agent didn't say".into()),
                Err(e) => {
                    tracing::warn!("asking a fresh sandbox whether it reaches the network: {e:#}");
                    // `--rm` removes it once it ends: one that ran out of
                    // time may still run.
                    let delete = ["delete", "--force", &name];
                    if let Err(e) = run_cmd_within(&self.bin, &delete, self.pace.command).await {
                        tracing::debug!("removing {name}: {e:#}");
                    }
                    Err(match e.downcast_ref::<TimedOut>() {
                        Some(t) => format!(
                            "it didn't answer within {} seconds, so the host stopped it",
                            t.after.as_secs()
                        ),
                        None => format!("{e:#}"),
                    })
                }
            };
        }
        Err(match images {
            [] => "no image to start one from".to_owned(),
            [one] => format!("{one} isn't here"),
            many => format!("none of {} is here", many.join(", ")),
        })
    }

    /// Whether fresh sandboxes reach the network, a moment after the first
    /// didn't: a second asked then says. A network whose bridge has just
    /// come, as after a restart, may carry nothing for a moment.
    async fn reach_fresh_again(&self, agent: Option<&Path>, images: &[String]) -> Option<Reach> {
        tokio::time::sleep(self.pace.confirm_after).await;
        self.reach_fresh(agent, images).await
    }

    /// Brings back the network of Apple's `container`, whose fresh sandbox
    /// didn't reach [`fctl_domain::reach::TARGET`] (`first`) while this Mac
    /// does, holding [`Network::looking`]: when a second one doesn't either
    /// (asked when it should `confirm`), the host restarts Apple's
    /// `container`, unless it did lately, saying so in `log`, and asks fresh
    /// sandboxes again. An error, and the driver not ready
    /// ([`Network::down`]), while sandboxes don't reach it.
    async fn bring_back(
        &self,
        first: &str,
        confirm: bool,
        agent: Option<&Path>,
        images: &[String],
        log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<()> {
        let target = self.network.target.clone();
        let why = if confirm {
            let Some(Reach::Unreachable(why)) = self.reach_fresh_again(agent, images).await else {
                tracing::info!(
                    "a fresh sandbox didn't reach {} ({first}), and the next did",
                    fctl_domain::reach::host_of(&target)
                );
                return Ok(());
            };
            why
        } else {
            first.to_owned()
        };
        let now = Instant::now();
        self.network.note_look(now);
        if !self.network.may_restart(now, self.pace.restart_every) {
            let ago = self
                .network
                .restarted()
                .map(|at| now.saturating_duration_since(at));
            let down = network::down_line(&target, &why, ago, None);
            self.network.set_down(Some(down.clone()));
            return Err(network::Down(down).into());
        }
        let line = network::restarting_line(&target, &why);
        tracing::warn!("{line}");
        log(format!("{line}."));
        if let Err(e) = self.restart().await {
            let down = network::down_line(&target, &why, None, Some(&format!("{e:#}")));
            tracing::warn!("Apple's `container`: {down}");
            self.network.set_down(Some(down.clone()));
            return Err(network::Down(down).into());
        }
        let mut after = self.reach_fresh_again(agent, images).await;
        if matches!(after, Some(Reach::Unreachable(_))) {
            after = self.reach_fresh_again(agent, images).await;
        }
        self.network.note_look(Instant::now());
        if let Some(Reach::Unreachable(after)) = after {
            let down = network::down_line(&target, &after, Some(Duration::ZERO), None);
            tracing::warn!("Apple's `container`: {down}");
            self.network.set_down(Some(down.clone()));
            return Err(network::Down(down).into());
        }
        self.network.set_down(None);
        let line = network::restarted_line(&target);
        tracing::info!("{line}");
        log(format!("{line}."));
        Ok(())
    }

    /// Whether the sandbox `sb` runs again after a restart of Apple's
    /// `container`, which stopped it: the restart starts again what ran,
    /// and the host tries once more here what it couldn't ([`start_left`]).
    /// A [`network::Down`] error while `sb` still doesn't run: its session
    /// goes back to the queue rather than fail on its first command, and
    /// the host's next look starts it again.
    async fn started_again(&self, sb: &Sandbox) -> Result<()> {
        if !self.network.left().contains(&sb.name) {
            return Ok(());
        }
        let started = run_cmd_within(&self.bin, &["start", &sb.name], self.pace.command).await;
        match started {
            Ok(_) => {
                self.network.started(&sb.name);
                Ok(())
            }
            Err(e) => {
                Err(network::Down(network::not_started_line(&sb.name, &format!("{e:#}"))).into())
            }
        }
    }

    /// Restarts Apple's `container` ([`restart_apple`]) in a task of its
    /// own: a caller that goes meanwhile (a session stopped as it started)
    /// leaves it to finish, rather than leave Apple's `container` and its
    /// containers stopped.
    async fn restart(&self) -> Result<()> {
        let (bin, network, limit) = (self.bin.clone(), self.network.clone(), self.pace.command);
        tokio::spawn(async move { restart_apple(&bin, &network, limit).await })
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!("restarting Apple's `container`: {e}")))
    }

    pub async fn probe(&self) -> DriverInfo {
        let isolation = match self.flavor {
            Flavor::Apple => "vm",
            Flavor::Docker => "container",
        };
        // Elsewhere only a stand-in (`FCTL_CONTAINER_BIN`, tests) can play Apple's CLI.
        if cfg!(not(target_os = "macos")) && self.flavor == Flavor::Apple && self.bin == "container"
        {
            return DriverInfo {
                name: "apple".into(),
                available: false,
                isolation: isolation.into(),
                version: None,
                detail: Some("Apple container needs macOS 26 on Apple silicon".into()),
            };
        }
        // Not installed and not running need different fixes.
        if !installed(&self.bin) {
            return DriverInfo {
                name: self.flavor_name().into(),
                available: false,
                isolation: isolation.into(),
                version: None,
                detail: Some(match self.flavor {
                    Flavor::Apple => "Apple's `container` is not installed (get it from https://github.com/apple/container/releases, then run `container system start`)".into(),
                    Flavor::Docker => docker_missing(),
                }),
            };
        }
        // The service must be up, not just the CLI installed. What keeps the
        // docker CLI from it, when that's why it isn't.
        let mut refused = None;
        let (version, ready, hung) = match self.flavor {
            Flavor::Apple => {
                let version = self.run(&["system", "version", "--format", "json"]).await;
                // A service that doesn't answer one command won't answer the next.
                let (ready, hung) = if timed_out(&version) {
                    (false, true)
                } else {
                    let status = self.run(&["system", "status"]).await;
                    (status.is_ok(), timed_out(&status))
                };
                let version = version.ok().and_then(|s| {
                    let v: Value = serde_json::from_str(&s).ok()?;
                    v.get("version")
                        .or_else(|| v.pointer("/0/version"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or(Some(s.trim().to_owned()))
                });
                (version, ready, hung)
            }
            Flavor::Docker => {
                let version = self
                    .run(&["version", "--format", "{{.Server.Version}}"])
                    .await;
                let hung = timed_out(&version);
                refused = version
                    .as_ref()
                    .err()
                    .and_then(|e| e.downcast_ref::<Unreachable>())
                    .map(|u| u.0.to_string());
                let version = version.ok().map(|s| s.trim().to_owned());
                (version.clone(), version.is_some(), hung)
            }
        };
        // A VM that doesn't answer, which the host leaves, holds up Apple's
        // `container` ([`stuck`]).
        let held_up = match ready {
            true => self.held_up().await,
            false => None,
        };
        let ready = ready && held_up.is_none();
        DriverInfo {
            name: self.flavor_name().into(),
            available: ready,
            isolation: isolation.into(),
            detail: Some(match (self.flavor, ready, hung, refused) {
                (_, true, ..) => "ready".into(),
                (_, false, ..) if let Some(why) = held_up => why,
                (Flavor::Apple, false, true, _) => {
                    "the `container` service is not answering".into()
                }
                (Flavor::Apple, false, false, _) => {
                    "the `container` service is not running (run `container system start`; a host on the apple driver starts it itself)".into()
                }
                (Flavor::Docker, false, true, _) => "the Docker daemon is not answering".into(),
                (Flavor::Docker, false, false, Some(refused)) => refused,
                (Flavor::Docker, false, false, None) => "the Docker daemon isn't running".into(),
            }),
            version,
        }
    }

    /// Starts Apple's `container` service when its CLI is here and the
    /// service isn't running, as after the Mac restarts: `container system
    /// start` registers it with launchd only until then. It never installs
    /// a kernel, which the first start offers to download. Says whether it
    /// started the service; Docker's daemon is left to its owner.
    pub async fn start_service(&self) -> Result<bool> {
        if self.flavor != Flavor::Apple
            || (cfg!(not(target_os = "macos")) && self.bin == "container")
            || !installed(&self.bin)
        {
            return Ok(false);
        }
        // A restart for the network starts it again itself.
        self.after_restart().await;
        let status = self.run(&["system", "status"]).await;
        // A service that doesn't answer is there, stuck: starting it again
        // won't help.
        if status.is_ok() || timed_out(&status) {
            return Ok(false);
        }
        run_cmd_within(
            &self.bin,
            &["system", "start", "--disable-kernel-install"],
            SERVICE_START_TIMEOUT,
        )
        .await?;
        Ok(true)
    }

    /// The Docker daemon's CPUs and memory: on macOS, its VM's rather than
    /// the Mac's. `None` for Apple's `container`, whose sandboxes are VMs of
    /// their own.
    pub async fn resources(&self) -> Option<SandboxSize> {
        if self.flavor != Flavor::Docker {
            return None;
        }
        let out = self
            .run(&["info", "--format", "{{.NCPU}} {{.MemTotal}}"])
            .await
            .ok()?;
        docker_resources(&out)
    }

    /// Where the runtime keeps its sandboxes' disks. Apple's `container`
    /// keeps each one's disk image in its app root (or, when that can't be
    /// found, `data_dir`'s disk is the Mac's), Docker its containers in its
    /// root directory, which on macOS is inside its VM. `None` when the
    /// Docker daemon doesn't answer.
    pub async fn disk_spot(&self, data_dir: &Path) -> Option<DiskSpot> {
        match self.flavor {
            Flavor::Apple => {
                let status = self.run(&["system", "status", "--format", "json"]).await;
                let root = status
                    .ok()
                    .as_deref()
                    .and_then(apple_app_root)
                    .or_else(|| std::env::var_os("CONTAINER_APP_ROOT").map(PathBuf::from))
                    .or_else(|| {
                        std::env::var_os("HOME").map(|h| {
                            PathBuf::from(h).join("Library/Application Support/com.apple.container")
                        })
                    })
                    .filter(|root| root.is_dir());
                Some(DiskSpot::Dir(root.unwrap_or_else(|| data_dir.to_owned())))
            }
            Flavor::Docker => {
                let out = self
                    .run(&["info", "--format", "{{.DockerRootDir}}"])
                    .await
                    .ok()?;
                let root = PathBuf::from(out.trim());
                // On macOS the path is the VM's; on Linux the daemon may run
                // elsewhere too (a VM, DOCKER_HOST), and then it isn't here.
                Some(
                    if cfg!(target_os = "linux") && root.is_absolute() && root.is_dir() {
                        DiskSpot::Dir(root)
                    } else {
                        DiskSpot::DockerVm
                    },
                )
            }
        }
    }

    /// Free MiB where the Docker daemon keeps containers, from `df` in a
    /// short-lived container of the first of `images` that is here: its root
    /// is an overlay on that disk. `None` when none can run.
    pub async fn vm_disk_free_mb(&self, images: &[String]) -> Option<u64> {
        for image in images {
            let args = [
                "run",
                "--rm",
                "--pull",
                "never",
                "--network",
                "none",
                "--entrypoint",
                "df",
                image,
                "-Pk",
                "/",
            ];
            match run_cmd_within(&self.bin, &args, COMMAND_TIMEOUT).await {
                Ok(out) => return fctl_domain::disk::df_free_mb(&out),
                Err(e) if e.is::<TimedOut>() => return None,
                Err(_) => {}
            }
        }
        None
    }

    /// `running`, `stopped`, … or `None` when it does not exist. An error
    /// only when the runtime doesn't answer.
    async fn state(&self, name: &str) -> Result<Option<String>> {
        let inspect: &[&str] = match self.flavor {
            Flavor::Apple => &["inspect", name],
            Flavor::Docker => &["inspect", "--format", "{{.State.Status}}", name],
        };
        let out = match self.run(inspect).await {
            Ok(out) => out,
            Err(e) if unanswered(&e) => return Err(e),
            Err(_) => return Ok(None),
        };
        Ok(match self.flavor {
            Flavor::Apple => serde_json::from_str::<Value>(&out).ok().and_then(|v| {
                v.pointer("/0/status/state")
                    .or_else(|| v.pointer("/0/status"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }),
            Flavor::Docker => Some(out.trim().to_owned()),
        })
    }

    pub async fn ensure(
        &self,
        spec: &SandboxSpec,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<Sandbox> {
        self.after_restart().await;
        let sb = Sandbox {
            name: spec.name.clone(),
            root: None,
        };
        match self.state(&spec.name).await?.as_deref() {
            Some("running") => {
                // Apple's `container` lists a sandbox it failed to stop as
                // running, and refuses commands in it (see `halt`). A
                // runtime that doesn't answer says nothing about that,
                // unless the host found the sandbox's VM stuck and stopped
                // it meanwhile ([`stuck`]).
                let mut again = true;
                let e = loop {
                    let tried = Instant::now();
                    match self.run(&["exec", &spec.name, "true"]).await {
                        // It answers, whatever the host stopped it for before.
                        Ok(_) => {
                            self.stuck.forget(&spec.name);
                            return Ok(sb);
                        }
                        Err(e) if self.stuck.stopped(&spec.name) => {
                            tracing::info!("starting {} again: {e:#}", spec.name);
                            log(format!(
                                "Starting the sandbox {} again: its VM stopped answering, so the host stopped it",
                                spec.name
                            ));
                            self.start(&spec.name).await?;
                            return Ok(sb);
                        }
                        // Another sandbox's VM held it up, and the host
                        // stopped that one: it may answer now.
                        Err(_) if again && self.stuck.stopped_since(tried) => again = false,
                        Err(e) if unanswered(&e) => return Err(e),
                        Err(e) => break e,
                    }
                };
                tracing::warn!(
                    "{} is listed as running but takes no commands, so the host starts it again: {e:#}",
                    spec.name
                );
                log(format!(
                    "Starting the sandbox {} again: it is listed as running but takes no commands",
                    spec.name
                ));
                self.halt(&spec.name).await?;
                self.start(&spec.name).await?;
                return Ok(sb);
            }
            Some(_) => {
                log(format!("Starting the existing sandbox {}", spec.name));
                self.start(&spec.name).await?;
                return Ok(sb);
            }
            None => self.stuck.forget(&spec.name),
        }
        log(format!(
            "Creating sandbox {} from {}",
            spec.name, spec.image
        ));
        let pull_error = match self.create(spec, &spec.image, log).await {
            Ok(()) => return Ok(sb),
            Err(Create::Failed(e)) => return Err(e),
            Err(Create::NoImage(e)) => e,
        };
        let missing = format!("{} is not on this host and can't be pulled", spec.image);
        // A download that broke off would for the fallback too, whose
        // blobs are mostly the same: only one that is here takes its place.
        // Nor would a runtime that couldn't start or answer pull it.
        let fallback = match &spec.fallback_image {
            Some(f) if !may_fall_back(&pull_error) && !self.has_image(f).await => None,
            f => f.as_ref(),
        };
        if let Some(fallback) = fallback {
            log(format!("{missing}; starting from {fallback} instead"));
            match self.create(spec, fallback, log).await {
                Ok(()) => return Ok(sb),
                Err(Create::Failed(e)) => return Err(e),
                Err(Create::NoImage(_)) => {}
            }
            return Err(pull_error.context(format!(
                "{missing} (`fctl host image build` builds it here)"
            )));
        }
        Err(pull_error.context(missing))
    }

    /// Starts the stopped sandbox `name`: why the host stopped it is past,
    /// and a start that fails says why itself.
    async fn start(&self, name: &str) -> Result<()> {
        self.stuck.forget(name);
        self.run(&["start", name]).await.map(drop)
    }

    /// Starts the sandbox from `image`, pulling the image when it isn't here.
    async fn create(
        &self,
        spec: &SandboxSpec,
        image: &str,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<(), Create> {
        self.start_new(spec, image, log).await?;
        if let Some(Spot::Volume(_)) = &spec.cache {
            self.give_cache_to_user(&spec.name).await;
        }
        Ok(())
    }

    async fn start_new(
        &self,
        spec: &SandboxSpec,
        image: &str,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<(), Create> {
        let cpus = spec.cpus.max(1).to_string();
        let memory = match self.flavor {
            Flavor::Apple => format!("{}M", spec.memory_mb.max(512)),
            Flavor::Docker => format!("{}m", spec.memory_mb.max(512)),
        };
        let label = "sh.fctl.sandbox=1".to_owned();
        let mut args: Vec<&str> = vec![
            "run", "-d", "--name", &spec.name, "--label", &label, "--cpus", &cpus, "--memory",
            &memory, "--init",
        ];
        if let Some(network) = self.sandbox_network().await {
            args.extend(["--network", network]);
        }
        // No raw sockets, which would send frames around the routes that
        // keep the sandbox off cloud metadata services
        // ([`Self::keep_off_metadata`]). `ping` uses ICMP sockets, which
        // Docker lets containers have.
        if self.flavor == Flavor::Docker && !self.cloud_metadata {
            args.extend(["--cap-drop", "NET_RAW"]);
        }
        let cache = spec.cache.as_ref().map(cache_mount);
        if let Some(mount) = &cache {
            args.extend(["--mount", mount.as_str()]);
        }
        args.extend(["--entrypoint", "tail", image, "-f", "/dev/null"]);
        let failed =
            |e: anyhow::Error| Create::Failed(e.context(format!("starting {}", spec.name)));
        // The host pulls a missing image itself, rather than leave it to
        // `run`, which would pull it without a word in the log. A runtime
        // that doesn't answer isn't missing the image.
        if !self.find_image(image).await.map_err(failed)? {
            log(format!("Pulling {image}"));
            self.pull_logged(image, log, true, false)
                .await
                .map_err(Create::NoImage)?;
        }
        self.watched(self.run(&args))
            .await
            .map(drop)
            .map_err(failed)
    }

    /// `work`, which starts a sandbox: with Apple's `container`, the host
    /// looks for stuck VMs that may hold it up ([`stuck`]) once it has
    /// taken [`stuck::SLOW_START`], and again as often while it goes on.
    async fn watched<T>(&self, work: impl std::future::Future<Output = T>) -> T {
        tokio::pin!(work);
        if self.flavor != Flavor::Apple {
            return work.await;
        }
        let every = self.pace.slow_start;
        let mut looks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        loop {
            tokio::select! {
                out = &mut work => return out,
                _ = looks.tick() => {}
            }
            let look = self.unstick();
            tokio::pin!(look);
            tokio::select! {
                out = &mut work => return out,
                () = &mut look => {}
            }
        }
    }

    /// The network a new Docker sandbox joins ([`SANDBOX_NETWORK`]), made
    /// the first time. `None` with Apple's `container`, and with a runtime
    /// that can't make one, which leaves sandboxes on its default network:
    /// the host says so in its log.
    async fn sandbox_network(&self) -> Option<&'static str> {
        if self.flavor != Flavor::Docker {
            return None;
        }
        let apart = || async {
            self.run(&[
                "network",
                "inspect",
                "--format",
                ICC_FORMAT,
                SANDBOX_NETWORK,
            ])
            .await
            .map(|out| out.trim() == "false")
        };
        match apart().await {
            Ok(true) => return Some(SANDBOX_NETWORK),
            Ok(false) => {
                tracing::warn!(
                    "the {SANDBOX_NETWORK} network lets its containers reach each other: new sandboxes start on Docker's default network, where they reach each other too. Remove it (`docker network rm {SANDBOX_NETWORK}`) and fctl makes it again."
                );
                return None;
            }
            Err(_) => {}
        }
        let made = self
            .run(&[
                "network",
                "create",
                "--driver",
                "bridge",
                "--opt",
                "com.docker.network.bridge.enable_icc=false",
                SANDBOX_NETWORK,
            ])
            .await;
        match made {
            Ok(_) => Some(SANDBOX_NETWORK),
            // Made meanwhile, for another sandbox.
            Err(_) if matches!(apart().await, Ok(true)) => Some(SANDBOX_NETWORK),
            Err(e) => {
                tracing::warn!(
                    "sandboxes start on Docker's default network, where they reach each other: making the {SANDBOX_NETWORK} network failed: {e:#}"
                );
                None
            }
        }
    }

    /// Keeps the running Docker sandbox `sb` off cloud metadata services
    /// ([`fctl_domain::metadata`]), which hand out the machine's own
    /// credentials. A helper container joins the sandbox's network
    /// namespace alone, with `NET_ADMIN` alone, and runs a copy of the
    /// host's own fctl-agent, `agent`, which makes those addresses
    /// unreachable there. Nothing of the sandbox's runs with that
    /// capability, not even the helper's image, which is the sandbox's own
    /// for being here: the sandbox, which has neither it nor `NET_RAW`
    /// ([`Self::start_new`]), can neither take the routes out nor send
    /// around them. Run again on a sandbox kept off them, it changes
    /// nothing. A sandbox made with raw sockets, which its session's next
    /// run replaces ([`Self::retire_raw_sandbox`]), gets the routes all the
    /// same, and an error that says it can send around them. Apple's VMs, and
    /// hosts that let sandboxes reach them, are left as they are.
    pub async fn keep_off_metadata(&self, sb: &Sandbox, agent: &Path) -> Result<()> {
        if self.flavor != Flavor::Docker || self.cloud_metadata {
            return Ok(());
        }
        let image = self
            .run(&["inspect", "--format", "{{.Image}}", &sb.name])
            .await
            .context("finding the sandbox's image")?;
        let helper = format!("{}-guard", sb.name);
        let network = format!("container:{}", sb.name);
        let _ = self.run(&["rm", "-f", &helper]).await;
        let made = self
            .run(&[
                "create",
                "--name",
                &helper,
                "--label",
                "sh.fctl.guard=1",
                "--pull",
                "never",
                "--network",
                &network,
                "--cap-drop",
                "ALL",
                "--cap-add",
                "NET_ADMIN",
                "--user",
                "0",
                "--no-healthcheck",
                "--entrypoint",
                "/fctl-agent",
                image.trim(),
                "keep-off-metadata",
            ])
            .await;
        let ran = match made {
            Ok(_) => {
                let to = format!("{helper}:/fctl-agent");
                match self.run(&["cp", &agent.display().to_string(), &to]).await {
                    Ok(_) => self.run(&["start", "-a", &helper]).await,
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        };
        let _ = self.run(&["rm", "-f", &helper]).await;
        ran?;
        if self.keeps_raw_sockets(&sb.name).await? {
            anyhow::bail!(
                "{} was made with raw sockets, with which its root could still reach the cloud's metadata service around the routes, until the session next starts in a new sandbox",
                sb.name
            );
        }
        Ok(())
    }

    /// Removes the Docker sandbox `name` where it has raw sockets, which
    /// send frames around the routes that keep it off cloud metadata
    /// services: one made before hosts kept sandboxes off them, or while
    /// this one let them reach them. Docker can't take a capability from a
    /// container, so the session's run makes a new one, from the image it
    /// would make any from (its project's build, say). True when it did.
    /// Only as a run starts, when nothing of the session's runs in it.
    pub async fn retire_raw_sandbox(&self, name: &str) -> Result<bool> {
        if self.flavor != Flavor::Docker || self.cloud_metadata {
            return Ok(false);
        }
        if self.state(name).await?.is_none() || !self.keeps_raw_sockets(name).await? {
            return Ok(false);
        }
        self.run(&["rm", "-f", name])
            .await
            .with_context(|| format!("removing {name}"))?;
        self.stuck.forget(name);
        Ok(true)
    }

    /// Whether the Docker sandbox `name` has raw sockets: it was made
    /// without dropping `NET_RAW` ([`Self::start_new`]), whose packet
    /// sockets send frames around its routes.
    async fn keeps_raw_sockets(&self, name: &str) -> Result<bool> {
        let dropped = self
            .run(&["inspect", "--format", "{{json .HostConfig.CapDrop}}", name])
            .await
            .context("reading the sandbox's capabilities")?;
        let dropped: Option<Vec<String>> = serde_json::from_str(dropped.trim())
            .with_context(|| format!("reading the sandbox's capabilities from {dropped:?}"))?;
        Ok(!dropped.unwrap_or_default().iter().any(|cap| {
            let cap = cap.to_ascii_uppercase();
            ["NET_RAW", "CAP_NET_RAW", "ALL"].contains(&cap.as_str())
        }))
    }

    /// Gives the user of the new Docker sandbox `name` the package caches
    /// it mounts: Docker makes a new volume's root root's. Caches that
    /// another image's user made are given over whole. Where this fails,
    /// fctl-agent finds it can't write to them, and the session's package
    /// managers keep their own.
    async fn give_cache_to_user(&self, name: &str) {
        if !self.agent_as_root {
            // No root: the caches are the user's where the image's
            // /var/cache/fctl is, whose owner Docker gives a new volume.
            return;
        }
        let ids = self
            .run(&[
                "exec",
                name,
                SH,
                "-c",
                &system_script(r#"echo "$(id -u):$(id -g)""#),
            ])
            .await;
        let owner = match ids {
            Ok(out) => out.trim().to_owned(),
            Err(e) => {
                tracing::warn!("{name} may not write to its package caches: {e:#}");
                return;
            }
        };
        let numeric = owner
            .split(':')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !numeric || owner.split(':').count() != 2 || owner.starts_with("0:") {
            return;
        }
        let mount = caches::MOUNT;
        let script = system_script(&format!(
            r#"[ "$(stat -c %u:%g {mount})" = "$1" ] || chown -R "$1" {mount}"#
        ));
        let given = self
            .run(&["exec", "-u", "0", name, SH, "-c", &script, "sh", &owner])
            .await;
        if let Err(e) = given {
            tracing::warn!("{name} may not write to its package caches: {e:#}");
        }
    }

    /// The projects whose package caches have a Docker volume here.
    pub async fn cache_volumes(&self) -> Result<Vec<String>> {
        let out = self.run(&["volume", "ls", "--format", "{{.Name}}"]).await?;
        let mut projects: Vec<String> = out
            .lines()
            .filter_map(|l| caches::project_of(l.trim()))
            .map(str::to_owned)
            .collect();
        projects.sort();
        Ok(projects)
    }

    /// What the Docker volume `volume` takes, in MiB: `du` in a
    /// short-lived container of the first of `images` that is here.
    pub async fn volume_size_mb(&self, volume: &str, images: &[String]) -> Result<u64> {
        let out = self
            .in_volume(volume, false, images, "du", &["-sk", "/cache"])
            .await?;
        let kib: u64 = out
            .split_whitespace()
            .next()
            .and_then(|k| k.parse().ok())
            .with_context(|| format!("du printed {:?}", out.trim()))?;
        Ok(kib.div_ceil(1024))
    }

    /// Removes the Docker volume `volume`, or only what it holds: with
    /// `keep`, and when a container mounts it, which Docker counts even
    /// when it is stopped. Whether the volume is gone.
    pub async fn clear_volume(&self, volume: &str, keep: bool, images: &[String]) -> Result<bool> {
        if !keep {
            match self.run(&["volume", "rm", volume]).await {
                Ok(_) => return Ok(true),
                Err(e) if unanswered(&e) => return Err(e),
                Err(_) => {}
            }
        }
        // Mounting a volume that isn't here would make it.
        match self.run(&["volume", "inspect", volume]).await {
            Ok(_) => {}
            Err(e) if unanswered(&e) => return Err(e),
            Err(_) => return Ok(true),
        }
        self.in_volume(
            volume,
            true,
            images,
            "find",
            &["/cache", "-mindepth", "1", "-delete"],
        )
        .await?;
        Ok(false)
    }

    /// Runs `program` as root in a short-lived container of the first of
    /// `images` that is here, with no network and `volume` at `/cache`
    /// (read-only unless it `writes`), and returns what it printed.
    async fn in_volume(
        &self,
        volume: &str,
        writes: bool,
        images: &[String],
        program: &str,
        args: &[&str],
    ) -> Result<String> {
        let ro = if writes { "" } else { ",readonly" };
        let mount = format!("type=volume,source={volume},target=/cache{ro}");
        let mut failed = None;
        for image in images {
            let mut run = vec!["run", "--rm", "--pull", "never", "--network", "none"];
            // As root, which reaches every file; as the image's user on a
            // host that runs nothing in its sandboxes as root.
            if self.agent_as_root {
                run.extend(["--user", "0"]);
            }
            run.extend(["--mount", &mount, "--entrypoint", program, image]);
            run.extend(args);
            match self.run(&run).await {
                Ok(out) => return Ok(out),
                Err(e) if unanswered(&e) => return Err(e),
                Err(e) => failed = Some(e),
            }
        }
        Err(failed.unwrap_or_else(|| anyhow::anyhow!("no image is here to run {program} in")))
    }

    /// Whether the sandbox `name` exists. An error only when the runtime
    /// doesn't answer.
    pub async fn exists(&self, name: &str) -> Result<bool> {
        Ok(self.state(name).await?.is_some())
    }

    /// Builds `job` with `docker build` or `container build`, saying in
    /// `log` which step it is at. One still running after `job.limit` is
    /// stopped.
    pub async fn build(
        &self,
        job: &BuildJob<'_>,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<()> {
        let mut args: Vec<String> = vec![
            "build".into(),
            "--tag".into(),
            job.tag.into(),
            "--file".into(),
            job.dockerfile.display().to_string(),
        ];
        for (k, v) in job.args {
            args.extend(["--build-arg".into(), format!("{k}={v}")]);
        }
        if let Some(target) = job.target {
            args.extend(["--target".into(), target.into()]);
        }
        args.push(job.context.display().to_string());
        let mut cmd = tokio::process::Command::new(&self.bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if self.flavor == Flavor::Docker {
            // Lines rather than a redrawn screen; other builders ignore it.
            cmd.env("BUILDKIT_PROGRESS", "plain");
        }
        let mut child = cmd.spawn().map_err(|e| super::spawn_error(&self.bin, e))?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        if let Some(out) = child.stdout.take() {
            forward_lines(out, tx.clone());
        }
        if let Some(err) = child.stderr.take() {
            forward_lines(err, tx.clone());
        }
        drop(tx);
        let mut tail: VecDeque<String> = VecDeque::new();
        let run = async {
            while let Some(line) = rx.recv().await {
                if build_step(&line) {
                    log(short(&line));
                }
                if tail.len() == 20 {
                    tail.pop_front();
                }
                tail.push_back(line);
            }
            child.wait().await
        };
        let status = match tokio::time::timeout(job.limit, run).await {
            Ok(status) => status.with_context(|| format!("running {} build", self.bin))?,
            Err(_) => {
                let _ = child.kill().await;
                anyhow::bail!(
                    "The image build took longer than {} minutes, so the host stopped it (build_timeout_minutes in host.toml)",
                    job.limit.as_secs() / 60
                );
            }
        };
        if !status.success() {
            for line in &tail {
                log(line.clone());
            }
            if self.flavor == Flavor::Docker
                && let Some(why) = tail.iter().find_map(|l| Unreachable::from_output(l))
            {
                return Err(why.into());
            }
            let why = tail
                .iter()
                .rev()
                .find(|l| l.contains("ERROR") || l.contains("error"))
                .or(tail.back())
                .map(|l| format!(": {}", l.trim()))
                .unwrap_or_default();
            anyhow::bail!("Building the image failed ({status}){why}");
        }
        Ok(())
    }

    /// An image's size in bytes: Docker's, or with Apple's `container` the
    /// size of its variant for this machine.
    pub async fn image_size(&self, image: &str) -> Option<u64> {
        match self.flavor {
            Flavor::Docker => self
                .run(&["image", "inspect", "--format", "{{.Size}}", image])
                .await
                .ok()?
                .trim()
                .parse()
                .ok(),
            Flavor::Apple => {
                let out = self.run(&["image", "inspect", image]).await.ok()?;
                apple_image_size(&out, linux_arch(std::env::consts::ARCH))
            }
        }
    }

    pub async fn has_image(&self, image: &str) -> bool {
        self.find_image(image).await.unwrap_or(false)
    }

    /// Whether `image` is here; an error only when the runtime doesn't
    /// answer.
    async fn find_image(&self, image: &str) -> Result<bool> {
        let inspect: &[&str] = match self.flavor {
            Flavor::Apple => &["image", "inspect", image],
            Flavor::Docker => &["image", "inspect", "--format", "{{.Id}}", image],
        };
        match self.run(inspect).await {
            Ok(_) => Ok(true),
            Err(e) if unanswered(&e) => Err(e),
            Err(_) => Ok(false),
        }
    }

    /// Pulls `image` for the platform sandboxes run on: without one, Apple's
    /// `container` pulls every platform an image has. `progress` shows the
    /// runtime's own output; else the host's log says how far along it is
    /// ([`Self::pull_logged`]).
    pub async fn pull(&self, image: &str, progress: bool) -> Result<()> {
        let say = |line: String| {
            if progress {
                println!("{line}");
            } else {
                tracing::info!("{line}");
            }
        };
        self.pull_with(image, progress, &say).await
    }

    async fn pull_with(
        &self,
        image: &str,
        progress: bool,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<()> {
        self.pull_logged(image, log, false, progress).await
    }

    fn platform(&self) -> String {
        format!("linux/{}", linux_arch(std::env::consts::ARCH))
    }

    fn pull_args<'a>(&self, image: &'a str, platform: &'a str) -> Vec<&'a str> {
        match self.flavor {
            Flavor::Apple => vec!["image", "pull", "--platform", platform, image],
            Flavor::Docker => vec!["pull", image],
        }
    }

    /// The pull of `image`, under way or not.
    fn pulling(&self, image: &str) -> Arc<Pulling> {
        let mut pulls = self.pulls.lock().unwrap_or_else(PoisonError::into_inner);
        pulls.entry(image.to_owned()).or_default().clone()
    }

    /// Pulls `image`, reading what the runtime prints: `log` says how far
    /// along it is every [`pulls::PROGRESS_EVERY`], and once it is done
    /// how long it took. A pull of the same image under way goes first;
    /// then with `unless_here` this one pulls nothing when that one
    /// brought the image. A download that broke off is tried again, up to
    /// [`pulls::PULL_TRIES`] times in all, and then fails with
    /// [`BrokeOff`]. With `show`, a person at a terminal watches it: its
    /// progress shows on stderr rather than in `log`.
    async fn pull_logged(
        &self,
        image: &str,
        log: &(dyn Fn(String) + Send + Sync),
        unless_here: bool,
        show: bool,
    ) -> Result<()> {
        let pulling = self.pulling(image);
        // Taking the lock and numbering the pull happen under the state's
        // lock, so a pull that has to wait knows which pull it waits for:
        // the one under way, or else the next one to start, whose holder
        // may first look for the image.
        let taken = {
            let mut state = pulling.state();
            match pulling.held.try_lock() {
                Ok(held) => {
                    state.started += 1;
                    Ok((held, state.started))
                }
                Err(_) => Err(state.under_way().unwrap_or(state.started + 1)),
            }
        };
        let (_held, number) = match taken {
            Ok(taken) => taken,
            Err(waited_for) => {
                log(format!(
                    "Another pull of {image} is under way: waiting for it"
                ));
                let held = self.wait_for(&pulling, image, log).await;
                if unless_here && self.find_image(image).await? {
                    log(format!("{image} is here"));
                    return Ok(());
                }
                let mut state = pulling.state();
                if let Some((n, failure)) = &state.failed
                    && *n == waited_for
                {
                    return Err(failure.error());
                }
                state.started += 1;
                (held, state.started)
            }
        };
        let end = |failure: Option<Failure>| {
            let mut state = pulling.state();
            state.ended = number;
            state.failed = failure.map(|f| (number, f));
        };
        let started = Instant::now();
        let mut said = false;
        let mut failed = 0;
        loop {
            let attempt = self.pull_once(image, &pulling, log, show).await;
            said |= attempt.said;
            let e = match attempt.result {
                Ok(()) => {
                    if said {
                        log(format!(
                            "Pulled {image} in {}",
                            pulls::took(started.elapsed())
                        ));
                    }
                    end(None);
                    return Ok(());
                }
                Err(e) => e,
            };
            let message = format!("{e:#}");
            let why = message
                .split_once(" failed: ")
                .map_or(message.as_str(), |(_, why)| why);
            // Before it reached the image's content, the registry hasn't
            // the image, or doesn't let this host have it; and a full disk,
            // say, would fail another try too.
            if !attempt.fetching || unanswered(&e) || !pulls::broke_off(why) {
                end(Some(Failure::of(&e)));
                return Err(e);
            }
            failed += 1;
            if failed >= pulls::PULL_TRIES {
                end(Some(Failure {
                    broke_off: Some(failed),
                    falls_back: false,
                    ..Failure::of(&e)
                }));
                return Err(e.context(BrokeOff { tries: failed }));
            }
            let wait = self
                .pace
                .first_wait
                .saturating_mul(3u32.saturating_pow(failed - 1));
            let why = brief(why);
            log(format!(
                "The download of {image} broke off ({why}): trying again in {} s",
                wait.as_secs_f64().ceil()
            ));
            tokio::time::sleep(wait).await;
        }
    }

    /// Waits for the pull under way, saying how far along it is.
    async fn wait_for<'a>(
        &self,
        pulling: &'a Pulling,
        image: &str,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> tokio::sync::MutexGuard<'a, ()> {
        let every = self.pace.progress_every;
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let held = pulling.held.lock();
        tokio::pin!(held);
        let mut said = None;
        loop {
            tokio::select! {
                held = &mut held => return held,
                _ = tick.tick() => {
                    let now = pulling
                        .progress
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone();
                    if let Some(progress) = &now
                        && now != said
                    {
                        log(format!("{image}: {progress}"));
                    }
                    said = now;
                }
            }
        }
    }

    /// One try at pulling `image`, which says how far along it is.
    async fn pull_once(
        &self,
        image: &str,
        pulling: &Pulling,
        log: &(dyn Fn(String) + Send + Sync),
        show: bool,
    ) -> Attempt {
        let platform = self.platform();
        let args = self.pull_args(image, &platform);
        let mut child = match tokio::process::Command::new(&self.bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                return Attempt {
                    result: Err(super::spawn_error(&self.bin, e)),
                    fetching: false,
                    said: false,
                };
            }
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(bool, String)>();
        if let Some(out) = child.stdout.take() {
            forward_tagged(out, false, tx.clone());
        }
        if let Some(err) = child.stderr.take() {
            forward_tagged(err, true, tx.clone());
        }
        drop(tx);
        let every = self.pace.progress_every;
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut progress = PullProgress::default();
        // What it said last, and what else it printed to stderr: why it
        // failed, without the progress lines around it.
        let mut said: Option<String> = None;
        let mut errors: VecDeque<String> = VecDeque::new();
        let mut bar = Bar::new(show, self.pace.progress_every);
        let run = async {
            loop {
                tokio::select! {
                    line = rx.recv() => {
                        let Some((stderr, line)) = line else { break };
                        let far = progress.read(&line);
                        if far {
                            if let Some(now) = progress.summary() {
                                bar.draw(&now);
                            }
                        } else {
                            bar.print(&line);
                        }
                        if !far && stderr && !line.trim().is_empty() {
                            if errors.len() == 20 {
                                errors.pop_front();
                            }
                            errors.push_back(line.trim().to_owned());
                        }
                        *pulling.progress.lock().unwrap_or_else(PoisonError::into_inner) =
                            progress.summary();
                    }
                    _ = tick.tick(), if !show => {
                        let now = progress.summary();
                        if let Some(p) = &now
                            && now != said
                        {
                            log(format!("{image}: {p}"));
                            said = now;
                        }
                    }
                }
            }
            child.wait().await
        };
        let status = tokio::time::timeout(SLOW_COMMAND_TIMEOUT, run).await;
        bar.end();
        *pulling
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        let command = || super::command_line(&self.bin, &args);
        let result = match status {
            Ok(Ok(status)) if status.success() => Ok(()),
            Ok(Ok(status)) => {
                let why = Vec::from(errors).join("\n");
                let e = if why.is_empty() {
                    anyhow::anyhow!("`{}` failed ({status})", command())
                } else {
                    anyhow::anyhow!("`{}` failed: {why}", command())
                };
                Err(self.unreachable(e))
            }
            Ok(Err(e)) => Err(anyhow::Error::new(e).context(format!("running `{}`", command()))),
            Err(_) => {
                let _ = child.kill().await;
                let e = TimedOut {
                    command: command(),
                    after: SLOW_COMMAND_TIMEOUT,
                };
                tracing::warn!("{e}");
                Err(e.into())
            }
        };
        Attempt {
            result,
            fetching: progress.fetching,
            said: said.is_some(),
        }
    }

    /// Pulls `image`, or `fallback` when `image` can't be pulled and isn't
    /// here either: what sandboxes start from then. Returns the image it
    /// pulled, and says in `log` when it falls back.
    pub async fn pull_or_fallback(
        &self,
        image: &str,
        fallback: Option<&str>,
        progress: bool,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<String> {
        let error = match self.pull_with(image, progress, log).await {
            Ok(()) => return Ok(image.to_owned()),
            Err(e) => e,
        };
        let Some(fallback) = fallback else {
            return Err(error);
        };
        if !may_fall_back(&error) {
            return Err(error);
        }
        // A pull that showed its progress kept no error to tell, but the
        // runtime still says why when asked about the image.
        if self.find_image(image).await? {
            return Err(error);
        }
        log(format!(
            "{image} can't be pulled; pulling {fallback} instead"
        ));
        match self.pull_with(fallback, progress, log).await {
            Ok(()) => Ok(fallback.to_owned()),
            Err(_) => Err(error.context(format!(
                "{image} can't be pulled, and neither can {fallback} (`fctl host image build` builds it here)"
            ))),
        }
    }

    /// What the runtime says about `image`: `None` when it isn't here, and
    /// an empty [`ImageInfo`] when its description can't be read. An error
    /// only when the runtime doesn't answer.
    pub async fn image(&self, image: &str) -> Result<Option<ImageInfo>> {
        match self.run(&["image", "inspect", image]).await {
            Ok(out) => Ok(Some(image_info(&out).unwrap_or_default())),
            Err(e) if unanswered(&e) => Err(e),
            Err(_) => Ok(None),
        }
    }

    /// Gives `image` another name, `name`.
    pub async fn tag_image(&self, image: &str, name: &str) -> Result<()> {
        self.run(&["image", "tag", image, name]).await.map(drop)
    }

    /// Removes the name `image`, and the image once no other name refers to
    /// it, without force: Docker refuses while a container uses it, stopped
    /// ones included. Apple's `container` doesn't check, but each of its
    /// containers has a copy of the image's filesystem, so it still starts.
    pub async fn remove_image(&self, image: &str) -> Result<()> {
        let args: &[&str] = match self.flavor {
            Flavor::Apple => &["image", "delete", image],
            Flavor::Docker => &["image", "rm", image],
        };
        self.run(args).await.map(drop)
    }

    /// The names (`repository:tag`) of `repository`'s images on this host.
    pub async fn images(&self, repository: &str) -> Result<Vec<String>> {
        let out = match self.flavor {
            Flavor::Apple => self.run(&["image", "list", "--quiet"]).await?,
            Flavor::Docker => {
                let format = "{{.Repository}}:{{.Tag}}";
                self.run(&["image", "ls", "--format", format, repository])
                    .await?
            }
        };
        Ok(names_in(&out, repository))
    }

    /// Puts fctl-agent in the sandbox, beside it first and then in its
    /// place, so that one that runs keeps running: the host puts its own in
    /// whenever it starts fctl-agent.
    pub async fn install_agent(&self, sb: &Sandbox, binary: &Path) -> Result<()> {
        self.after_restart().await;
        if !self.agent_root(sb).await? {
            // As the user, into its home: no root.
            let bytes = tokio::fs::read(binary)
                .await
                .with_context(|| format!("reading {}", binary.display()))?;
            let script = install_as_user_script();
            self.run_with_input(&["exec", "-i", &sb.name, "sh", "-c", &script], &bytes)
                .await
                .context("copying fctl-agent into the sandbox")?;
            return Ok(());
        }
        let src = binary.display().to_string();
        let new = format!("{AGENT_PATH}.new");
        let dest = format!("{}:{new}", sb.name);
        self.run(&[
            "exec",
            "-u",
            "0",
            &sb.name,
            SH,
            "-c",
            &system_script(AGENT_DIR_SCRIPT),
        ])
        .await
        .context("readying /opt/fctl/bin in the sandbox")?;
        self.run(&["cp", &src, &dest])
            .await
            .context("copying fctl-agent into the sandbox")?;
        let script = system_script(&format!(
            "chown 0:0 {new} && chmod 755 {new} && mv -f {new} {AGENT_PATH}"
        ));
        self.run(&["exec", "-u", "0", &sb.name, SH, "-c", &script])
            .await
            .context("putting fctl-agent in place in the sandbox")?;
        Ok(())
    }

    /// Whether fctl-agent runs as root in `sb`: where the host runs it so,
    /// and where it ran so before ([`AGENT_DIR`] is there), which keeps it
    /// so, rather than start another beside one that may run.
    /// An error when the sandbox doesn't say.
    async fn agent_root(&self, sb: &Sandbox) -> Result<bool> {
        if self.agent_as_root {
            return Ok(true);
        }
        let said = self
            .run(&[
                "exec",
                &sb.name,
                SH,
                "-c",
                &system_script(RAN_AS_ROOT_SCRIPT),
            ])
            .await
            .context("asking whether fctl-agent ran as root in the sandbox")?;
        ran_as_root(&said)
    }

    /// Starts fctl-agent as root, and Claude and its commands as the
    /// image's user, who can't stop it then; as the image's user too where
    /// the host doesn't run it as root.
    pub async fn start_agent(&self, sb: &Sandbox) -> Result<()> {
        self.after_restart().await;
        if !self.agent_root(sb).await? {
            tracing::info!(
                "fctl-agent runs as {}'s user (agent_as_root = false), so the agent's commands can stop it",
                sb.name
            );
            self.run(&["exec", "-d", &sb.name, "sh", "-c", &serve_as_user_script()])
                .await?;
            return Ok(());
        }
        // The `id` of the system, not one the image's user put first on
        // its PATH: a uid of 0 would run Claude as root.
        let uid = self
            .run(&["exec", &sb.name, SH, "-c", &system_script("id -u")])
            .await
            .context("finding the sandbox's user")?;
        let uid = uid.trim();
        if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
            anyhow::bail!("`id -u` in {} said {uid:?}, not a user id", sb.name);
        }
        if uid == "0" {
            tracing::warn!(
                "{}'s image runs as root, so Claude does, and its commands can stop fctl-agent",
                sb.name
            );
        }
        let serve = serve_as_root(uid);
        let mut args = vec!["exec", "-d", "-u", "0", &sb.name];
        args.extend(serve.iter().map(String::as_str));
        self.run(&args).await?;
        Ok(())
    }

    pub async fn attach(&self, sb: &Sandbox, socket: Socket) -> Result<AgentIo> {
        self.after_restart().await;
        if !self.agent_root(sb).await? {
            let mut child = self.spawn(sb, &attach_as_user_script(socket)).await?;
            let stdout = child.stdout.take().context("exec stdout")?;
            let stdin = child.stdin.take().context("exec stdin")?;
            return Ok(AgentIo {
                reader: Box::new(stdout),
                writer: Box::new(stdin),
                child: Some(child),
            });
        }
        let mut args = vec!["exec", "-i", "-u", "0", &sb.name];
        let attach = attach_as_root(socket);
        args.extend(attach.iter().map(String::as_str));
        let mut child = tokio::process::Command::new(&self.bin)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("running {} exec", self.bin))?;
        let stdout = child.stdout.take().context("exec stdout")?;
        let stdin = child.stdin.take().context("exec stdin")?;
        Ok(AgentIo {
            reader: Box::new(stdout),
            writer: Box::new(stdin),
            child: Some(child),
        })
    }

    pub async fn exec(&self, sb: &Sandbox, script: &str) -> Result<String> {
        self.run(&["exec", &sb.name, "sh", "-c", script]).await
    }

    pub async fn spawn(&self, sb: &Sandbox, script: &str) -> Result<tokio::process::Child> {
        tokio::process::Command::new(&self.bin)
            .args(["exec", "-i", &sb.name, "sh", "-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("running {} exec", self.bin))
    }

    /// Stops the sandbox, which keeps its files. With Apple's `container`
    /// it first gives back the disk space of the files deleted in it.
    pub async fn stop(&self, sb: &Sandbox) -> Result<()> {
        // Stopped on purpose (its session ended, or went back to the
        // queue): what a restart of Apple's `container` left stopped stays so.
        self.network.started(&sb.name);
        if self.state(&sb.name).await?.as_deref() == Some("running") {
            if self.flavor == Flavor::Apple {
                self.give_back_space(&sb.name).await;
            }
            self.halt(&sb.name).await?;
        }
        Ok(())
    }

    /// Stops the running sandbox `name`. Apple's `container` can fail to,
    /// and leave it half stopped: listed as running, but refusing `exec`,
    /// `cp` and `clean`, while `start` does nothing. It does when a program
    /// in the sandbox made cgroups of its own (Podman, say) that the VM's
    /// init fails to kill. A second `stop` finishes the job, so the host
    /// stops a sandbox again while it is still listed as running.
    async fn halt(&self, name: &str) -> Result<()> {
        let stop = ["stop", "-t", "20", name];
        let tried = Instant::now();
        let e = match self.run(&stop).await {
            Ok(_) => return Ok(()),
            // Its VM stopped answering, and the host stopped it ([`stuck`]).
            Err(_) if self.stuck.stopped(name) => return Ok(()),
            // Another sandbox's VM held the stop up, and the host stopped
            // that one: this one may have stopped since, or stops now.
            Err(e) if unanswered(&e) && self.stuck.stopped_since(tried) => {
                if !self.listed_running(name).await {
                    return Ok(());
                }
                e
            }
            Err(e) if unanswered(&e) => return Err(e),
            Err(e) => e,
        };
        if self.state(name).await?.as_deref() != Some("running") {
            return Ok(());
        }
        tracing::warn!("{name} did not stop, so the host stops it again: {e:#}");
        self.run(&stop).await.map(drop)
    }

    /// Gives the Mac back the space of the files deleted in the running
    /// sandbox `name`. Its root filesystem is a sparse disk image, which
    /// shrinks only where the guest discards blocks, and the guest mounts
    /// it without `discard`. The container can't trim it, having no
    /// `CAP_SYS_ADMIN`, but the VM's init can: `container clean`, from
    /// Apple's `container` 1.4. ext4 trims only the blocks whose release
    /// its journal has committed, so `sync` goes first. Without `clean`,
    /// the sandbox keeps the space until the host removes it.
    async fn give_back_space(&self, name: &str) {
        // A VM that doesn't answer one command won't answer the next.
        if timed_out(&self.run(&["exec", name, "sync"]).await) {
            return;
        }
        if let Err(e) = self.run(&["clean", name]).await {
            let e = format!("{e:#}");
            let why = e.lines().next().unwrap_or_default();
            tracing::info!("{name} keeps the disk space of the files deleted in it: {why}");
        }
    }

    pub async fn remove(&self, sb: &Sandbox) -> Result<()> {
        self.network.started(&sb.name);
        let args: &[&str] = match self.flavor {
            Flavor::Apple => &["delete", "--force", &sb.name],
            Flavor::Docker => &["rm", "-f", &sb.name],
        };
        if self.state(&sb.name).await?.is_some() {
            match self.run(args).await {
                Ok(_) => {}
                // Deleting it waited on its VM, which stopped answering, and
                // the host stopped it ([`stuck`]): now it goes.
                Err(_) if self.stuck.stopped(&sb.name) => {
                    self.run(args).await?;
                }
                Err(e) => return Err(e),
            }
        }
        self.stuck.forget(&sb.name);
        Ok(())
    }

    pub async fn list(&self) -> Result<Vec<SandboxInfo>> {
        match self.flavor {
            Flavor::Apple => {
                let out = self.run(&["list", "--all", "--format", "json"]).await?;
                let v: Value = serde_json::from_str(&out).unwrap_or(Value::Array(vec![]));
                Ok(v.as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|c| {
                                let name = c
                                    .get("id")
                                    .or_else(|| c.pointer("/configuration/id"))
                                    .and_then(Value::as_str)?;
                                let state = c
                                    .pointer("/status/state")
                                    .or_else(|| c.get("status"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("unknown");
                                name.starts_with("fctl-").then(|| SandboxInfo {
                                    name: name.to_owned(),
                                    running: state == "running",
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default())
            }
            Flavor::Docker => {
                let out = self
                    .run(&[
                        "ps",
                        "-a",
                        "--filter",
                        "label=sh.fctl.sandbox=1",
                        "--format",
                        "{{.Names}}\t{{.State}}",
                    ])
                    .await?;
                Ok(out
                    .lines()
                    .filter_map(|l| {
                        let (name, state) = l.split_once('\t')?;
                        name.starts_with("fctl-").then(|| SandboxInfo {
                            name: name.to_owned(),
                            running: state == "running",
                        })
                    })
                    .collect())
            }
        }
    }
}

/// Restarts Apple's `container`, which makes its networks again
/// ([`network`]): `container system stop`, which stops every container,
/// and `container system start`; then it starts again the containers that
/// ran, fctl's sandboxes and any other, without what ran in them. It goes
/// on past what fails, so that what ran starts again where it can; what it
/// couldn't start yet starts once Apple's `container` answers
/// ([`start_left`]). A restart that fails counts as one: the next waits as
/// long. What starts a sandbox, or fctl-agent in one, waits for it
/// meanwhile ([`ContainerDriver::after_restart`]).
async fn restart_apple(bin: &str, network: &Network, limit: Duration) -> Result<()> {
    let _restarting = network.restarting.write().await;
    network.note_restart(Instant::now());
    let listed = run_cmd_within(bin, &["list", "--format", "json"], limit)
        .await
        .context("listing the containers that run")?;
    let running: Vec<String> = stuck::running_in(&listed)
        .into_iter()
        .filter(|name| !name.starts_with(REACH_PREFIX))
        .collect();
    network.leave(running.clone());
    let stopped = run_cmd_within(bin, &["system", "stop"], network::STOP_TIMEOUT)
        .await
        .context("stopping Apple's `container`");
    let started = run_cmd_within(
        bin,
        &["system", "start", "--disable-kernel-install"],
        SERVICE_START_TIMEOUT,
    )
    .await
    .context("starting Apple's `container` again");
    start_left(bin, network, limit).await;
    let left = network.left();
    tracing::info!(
        "restarted Apple's `container`; of what ran ({}), {}",
        if running.is_empty() {
            "nothing".to_owned()
        } else {
            running.join(", ")
        },
        if left.is_empty() {
            "everything runs again".to_owned()
        } else {
            format!("{} doesn't run yet", left.join(", "))
        }
    );
    stopped.and(started).map(drop)
}

/// Starts again the containers that ran before a restart of Apple's
/// `container` and that it hasn't started again ([`Network::left`]): those
/// that start, run already or are gone are done with, and the others wait
/// for the next try.
async fn start_left(bin: &str, network: &Network, limit: Duration) {
    for name in network.left() {
        match run_cmd_within(bin, &["start", &name], limit).await {
            Ok(_) => network.started(&name),
            Err(e) if format!("{e:#}").to_ascii_lowercase().contains("not found") => {
                network.started(&name)
            }
            Err(e) => {
                tracing::warn!("starting {name} again, after restarting Apple's `container`: {e:#}")
            }
        }
    }
}

/// How a sandbox mounts its project's package caches: a Docker volume, or
/// with Apple's `container` a directory on the Mac.
fn cache_mount(spot: &Spot) -> String {
    match spot {
        Spot::Volume(name) => format!("type=volume,source={name},target={}", caches::MOUNT),
        Spot::Dir(dir) => format!(
            "type=bind,source={},target={}",
            dir.display(),
            caches::MOUNT
        ),
    }
}

/// Sends each line `r` gives to `tx`.
pub(crate) fn forward_lines<R: AsyncRead + Unpin + Send + 'static>(
    r: R,
    tx: tokio::sync::mpsc::UnboundedSender<String>,
) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
}

/// What Apple's `container` said on stderr as a command failed, without
/// the progress it prints there a line a second while stderr isn't a
/// terminal (`[6/6] Starting container [1m 48s]`), but the last, which
/// says how far it got: a `run` that fails after minutes says little else.
fn apple_said(stderr: &str) -> String {
    let mut progress = None;
    let mut said = Vec::new();
    for line in stderr.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if apple_progress(line) {
            progress = Some(line);
        } else {
            said.push(line);
        }
    }
    progress
        .into_iter()
        .chain(said)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether `line` is one of Apple's `container`'s lines of progress: `[0/6]
/// [0s]`, `[2/6] Unpacking image [0s]`.
fn apple_progress(line: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    line.strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .and_then(|(step, _)| step.split_once('/'))
        .is_some_and(|(n, of)| digits(n) && digits(of))
}

/// `72625 72700`: process ids, for a command line.
fn words_of(pids: &[i32]) -> String {
    pids.iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The last line of `why`, at most 200 characters.
fn brief(why: &str) -> String {
    let line = why.lines().last().unwrap_or_default().trim();
    match line.char_indices().nth(200) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

/// Sends each line `r` reads to `tx` as it comes, with whether it came
/// from stderr.
fn forward_tagged<R: AsyncRead + Unpin + Send + 'static>(
    r: R,
    stderr: bool,
    tx: tokio::sync::mpsc::UnboundedSender<(bool, String)>,
) {
    use tokio::io::AsyncReadExt;
    let send = move |bytes: &[u8]| {
        pulls::lines(&String::from_utf8_lossy(bytes)).all(|line| tx.send((stderr, line)).is_ok())
    };
    tokio::spawn(async move {
        // A progress bar redrawn with carriage returns ends no line with a
        // newline: each return ends one too, as it comes.
        let mut r = r;
        let mut buf = [0u8; 8192];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            let n = match r.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            pending.extend_from_slice(&buf[..n]);
            while let Some(at) = pending.iter().position(|b| matches!(b, b'\n' | b'\r')) {
                let line: Vec<u8> = pending.drain(..=at).collect();
                if !send(&line[..at]) {
                    return;
                }
            }
        }
        send(&pending);
    });
}

/// What a person at a terminal sees of a pull: its progress on one line of
/// stderr, drawn again as it changes, and what else the runtime prints.
struct Bar {
    show: bool,
    /// Whether stderr is a terminal, where the line is drawn over.
    terminal: bool,
    /// Whether the progress line is on the screen.
    drawn: bool,
    /// Elsewhere (a file), a line every `every` at most, and when the last
    /// one was.
    every: Duration,
    printed: Option<Instant>,
}

impl Bar {
    fn new(show: bool, every: Duration) -> Self {
        use std::io::IsTerminal;
        Self {
            show,
            terminal: std::io::stderr().is_terminal(),
            drawn: false,
            every,
            printed: None,
        }
    }

    fn draw(&mut self, progress: &str) {
        if !self.show {
            return;
        }
        if self.terminal {
            eprint!("\r\u{1b}[2K{progress}");
            self.drawn = true;
        } else if self.printed.is_none_or(|at| at.elapsed() >= self.every) {
            eprintln!("{progress}");
            self.printed = Some(Instant::now());
        }
    }

    fn print(&mut self, line: &str) {
        if self.show {
            self.end();
            eprintln!("{line}");
        }
    }

    fn end(&mut self) {
        if self.drawn {
            eprintln!();
            self.drawn = false;
        }
    }
}

/// Whether a line of a build's output starts one of its steps, or says it
/// failed: BuildKit's `#5 [2/4] RUN …`, the older builder's `Step 2/4 :`,
/// Podman's `STEP 2/4:`.
pub(crate) fn build_step(line: &str) -> bool {
    let l = line.trim_start();
    let buildkit = l.strip_prefix('#').is_some_and(|rest| {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        digits > 0 && rest[digits..].starts_with(" [")
    });
    buildkit || l.starts_with("Step ") || l.starts_with("STEP ") || l.starts_with("ERROR")
}

/// A line of a build's output, cut short when it is long.
pub(crate) fn short(line: &str) -> String {
    let line = line.trim_end();
    match line.char_indices().nth(240) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

/// The size of an image's variant for `arch` in `container image inspect`'s
/// JSON, or of its largest one.
fn apple_image_size(json: &str, arch: &str) -> Option<u64> {
    let v: Value = serde_json::from_str(json).ok()?;
    let image = v.get(0).unwrap_or(&v);
    let variants = image.get("variants")?.as_array()?;
    let size = |v: &Value| v.get("size").and_then(Value::as_u64);
    variants
        .iter()
        .find(|v| v.pointer("/platform/architecture").and_then(Value::as_str) == Some(arch))
        .and_then(size)
        .or_else(|| variants.iter().filter_map(size).max())
}

/// The app root in `container system status --format json`: under `paths`
/// from Apple's `container` 1.4, at the top before.
fn apple_app_root(json: &str) -> Option<PathBuf> {
    let v: Value = serde_json::from_str(json).ok()?;
    v.pointer("/paths/appRoot")
        .or_else(|| v.get("appRoot"))
        .and_then(Value::as_str)
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
}

/// An architecture as images name it: `arm64` for Rust's `aarch64`.
fn linux_arch(arch: &str) -> &str {
    match arch {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        other => other,
    }
}

/// An image's ID and labels from `image inspect`: Docker's, or Apple's,
/// whose `index` became `configuration.descriptor` in its 1.0.
fn image_info(out: &str) -> Option<ImageInfo> {
    let v: Value = serde_json::from_str(out).ok()?;
    let image = v.get(0)?;
    let id = image
        .get("Id")
        .or_else(|| image.pointer("/configuration/descriptor/digest"))
        .or_else(|| image.pointer("/index/digest"))
        .and_then(Value::as_str)?;
    let variants = image.get("variants").and_then(Value::as_array);
    let configs = image.pointer("/Config/Labels").into_iter().chain(
        variants
            .into_iter()
            .flatten()
            .filter_map(|v| v.pointer("/config/config/Labels")),
    );
    let mut labels = BTreeMap::new();
    for (k, v) in configs.filter_map(Value::as_object).flatten() {
        if let Some(v) = v.as_str() {
            labels.insert(k.clone(), v.to_owned());
        }
    }
    Some(ImageInfo {
        id: id.to_owned(),
        labels,
    })
}

/// The tagged names of `repository` in a list of image names, one per line.
fn names_in(out: &str, repository: &str) -> Vec<String> {
    out.lines()
        .map(str::trim)
        .filter(|name| {
            name.strip_prefix(repository)
                .and_then(|rest| rest.strip_prefix(':'))
                .is_some_and(|tag| !tag.is_empty() && tag != "<none>")
        })
        .map(str::to_owned)
        .collect()
}

/// `docker info --format '{{.NCPU}} {{.MemTotal}}'`: CPUs, and memory in bytes.
fn docker_resources(out: &str) -> Option<SandboxSize> {
    let mut words = out.split_whitespace();
    let cpus: u32 = words.next()?.parse().ok()?;
    let bytes: u64 = words.next()?.parse().ok()?;
    let memory_mb = u32::try_from(bytes / 1024 / 1024).unwrap_or(u32::MAX);
    (cpus > 0 && memory_mb > 0).then_some(SandboxSize { cpus, memory_mb })
}

/// What a probe says on a machine without the docker CLI: on Linux, with
/// where Docker Engine's install guide for its distribution is.
fn docker_missing() -> String {
    if !cfg!(target_os = "linux") {
        return "the docker CLI is not installed".into();
    }
    let os = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    format!(
        "the docker CLI is not installed ({} says how to install Docker Engine)",
        crate::docker_access::install_guide(&os)
    )
}

/// Whether `bin` can be started: a path to a file, or a program on the PATH.
fn installed(bin: &str) -> bool {
    if bin.contains('/') {
        Path::new(bin).is_file()
    } else {
        super::process::which(bin).is_some()
    }
}

/// Whether a pull that failed with `e` may try the fallback image: not
/// when the CLI couldn't start or reach the daemon, as it couldn't for the
/// fallback either, nor when the image's download broke off, as the
/// fallback's would. One that ran out of time may, as after any other
/// failure.
fn may_fall_back(e: &anyhow::Error) -> bool {
    !(e.is::<NotStarted>()
        || e.is::<Unreachable>()
        || e.is::<BrokeOff>()
        || e.downcast_ref::<Failure>().is_some_and(|f| !f.falls_back))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::fake::{FakeCli, StuckApple, write_script};
    use std::sync::{Mutex, PoisonError};

    #[test]
    fn build_logs_show_the_steps() {
        for step in [
            "#5 [2/4] RUN apt-get update",
            "#12 [build 3/7] COPY . .",
            "Step 2/4 : RUN make",
            "STEP 2/4: RUN make",
            "ERROR: failed to solve: process \"/bin/sh -c make\" did not complete successfully",
        ] {
            assert!(build_step(step), "{step}");
        }
        for noise in [
            "#5 0.312 Get:1 http://deb.debian.org",
            "#5 DONE 3.1s",
            "",
            "#x [1/2]",
        ] {
            assert!(!build_step(noise), "{noise}");
        }
    }

    #[test]
    fn errors_keep_the_last_of_apples_progress() {
        // `container run` as its API server went, after a minute and more.
        let mut stderr =
            String::from("[0/6] [0s]\n[1/6] Fetching image [0s]\n[2/6] Unpacking image [0s]\n");
        for s in 0..108 {
            stderr.push_str(&format!(
                "[6/6] Starting container [{}m {}s]\n",
                s / 60,
                s % 60
            ));
        }
        stderr.push_str("Error: XPC connection error: Connection interrupted\n");
        assert_eq!(
            apple_said(&stderr),
            "[6/6] Starting container [1m 47s]\nError: XPC connection error: Connection interrupted"
        );
        assert_eq!(
            apple_said("Error: container fctl-ses-1 not found\n"),
            "Error: container fctl-ses-1 not found"
        );
        assert_eq!(apple_said(""), "");
        assert!(apple_progress(
            "[1/2] Fetching image 40% (6 of 7 blobs, 400 MB/1 GB) [1s]"
        ));
        assert!(!apple_progress("[6/6"));
        assert!(!apple_progress("[a/b] Starting"));
        assert!(!apple_progress("Error: [1/2] failed"));
    }

    #[tokio::test]
    async fn only_apples_own_progress_leaves_its_errors() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let bin = dir.path().join("cli");
        write_script(
            &bin,
            "#!/bin/sh\nprintf '[1/4] Resolving packages...\\n[2/4] Fetching packages...\\nerror An unexpected error occurred\\n' >&2\nexit 1\n",
        )?;
        let apple = ContainerDriver::with_bin(Flavor::Apple, bin.display().to_string());
        // What a script in the sandbox says stays as it said it.
        let said = error_of(
            apple
                .exec(
                    &Sandbox {
                        name: "fctl-ses-1".into(),
                        root: None,
                    },
                    "yarn",
                )
                .await,
        );
        assert!(
            said.ends_with(
                "failed: [1/4] Resolving packages...\n[2/4] Fetching packages...\nerror An unexpected error occurred"
            ),
            "{said}"
        );
        // Apple's own, as it starts a sandbox, keeps its last step.
        let said = error_of(apple.run(&["start", "fctl-ses-1"]).await);
        assert!(
            said.ends_with(
                "start failed: [2/4] Fetching packages...\nerror An unexpected error occurred"
            ),
            "{said}"
        );
        Ok(())
    }

    #[test]
    fn reads_the_size_of_apples_images() {
        let json = r#"[{"name":"fctl-build-prj_1:abc","index":{"size":1024},"variants":[
            {"platform":{"os":"linux","architecture":"amd64"},"size":900},
            {"platform":{"os":"linux","architecture":"arm64"},"size":800}]}]"#;
        assert_eq!(apple_image_size(json, "arm64"), Some(800));
        assert_eq!(apple_image_size(json, "riscv64"), Some(900));
        assert_eq!(apple_image_size("[{\"name\":\"x\"}]", "arm64"), None);
        assert_eq!(apple_image_size("not json", "arm64"), None);
    }

    #[test]
    fn reads_the_docker_vms_size() {
        // OrbStack's VM in #14's session: 10 CPUs and 15.6 GiB.
        assert_eq!(
            docker_resources("10 16766767104\n"),
            Some(SandboxSize {
                cpus: 10,
                memory_mb: 15_990
            })
        );
        for bad in [
            "",
            "10",
            "ten 1024",
            "0 16766767104",
            "<no value> <no value>",
        ] {
            assert_eq!(docker_resources(bad), None, "{bad}");
        }
    }

    #[test]
    fn reads_an_images_id_and_labels() {
        let labels = BTreeMap::from([
            (
                "org.opencontainers.image.revision".to_owned(),
                "12685ad".to_owned(),
            ),
            (
                "sh.fctl.claude-code.version".to_owned(),
                "2.1.302".to_owned(),
            ),
        ]);
        let published = |id: &str| ImageInfo {
            id: id.into(),
            labels: labels.clone(),
        };
        let docker = r#"[{
            "Id": "sha256:4f1c",
            "RepoTags": ["ghcr.io/hyperstructure/sandbox:0.5.0"],
            "Config": {"User": "agent", "Labels": {
                "org.opencontainers.image.revision": "12685ad",
                "sh.fctl.claude-code.version": "2.1.302"
            }}
        }]"#;
        assert_eq!(image_info(docker), Some(published("sha256:4f1c")));
        let built = r#"[{"Id": "sha256:77aa", "Config": {"User": "agent", "Labels": null}}]"#;
        assert_eq!(
            image_info(built),
            Some(ImageInfo {
                id: "sha256:77aa".into(),
                labels: BTreeMap::new(),
            })
        );
        // Apple's `container` from 1.0: an attestation has no image config.
        let apple = r#"[{
            "id": "9a8b",
            "configuration": {
                "name": "ghcr.io/hyperstructure/sandbox:0.5.0",
                "descriptor": {"digest": "sha256:9a8b", "size": 1609}
            },
            "variants": [
                {"platform": {"os": "linux", "architecture": "arm64"}, "digest": "sha256:01", "size": 1,
                 "config": {"os": "linux", "architecture": "arm64", "config": {"User": "agent", "Labels": {
                    "org.opencontainers.image.revision": "12685ad",
                    "sh.fctl.claude-code.version": "2.1.302"
                 }}}},
                {"platform": {"os": "unknown", "architecture": "unknown"}, "digest": "sha256:02", "size": 1,
                 "config": {"os": "unknown", "architecture": "unknown"}}
            ]
        }]"#;
        assert_eq!(image_info(apple), Some(published("sha256:9a8b")));
        // …and before it.
        let apple_0 = r#"[{
            "name": "ghcr.io/hyperstructure/sandbox:0.5.0",
            "index": {"digest": "sha256:9a8b", "size": 1609},
            "variants": [{"platform": {"os": "linux", "architecture": "arm64"}, "size": 1,
                "config": {"os": "linux", "architecture": "arm64", "config": {"Labels": {
                    "org.opencontainers.image.revision": "12685ad",
                    "sh.fctl.claude-code.version": "2.1.302"
                }}}}]
        }]"#;
        assert_eq!(image_info(apple_0), Some(published("sha256:9a8b")));
        for unreadable in ["", "[]", "{}", "[{\"Config\": {}}]", "Error: no such image"] {
            assert_eq!(image_info(unreadable), None, "{unreadable}");
        }
    }

    #[test]
    fn lists_the_tagged_names_of_a_repository() {
        let repository = "ghcr.io/hyperstructure/sandbox";
        // `docker image ls` lists a build without a tag as `<none>`, and
        // Apple's `container image list --quiet` lists every image.
        let out = "ghcr.io/hyperstructure/sandbox:0.5.0\n\
                   ghcr.io/hyperstructure/sandbox:<none>\n\
                   ghcr.io/hyperstructure/sandbox-dev:1\n\
                   ghcr.io/hyperstructure/sandbox@sha256:9a8b\n\
                   docker.io/library/debian:bookworm-slim\n\
                   ghcr.io/hyperstructure/sandbox:latest\n";
        assert_eq!(
            names_in(out, repository),
            [
                "ghcr.io/hyperstructure/sandbox:0.5.0",
                "ghcr.io/hyperstructure/sandbox:latest"
            ]
        );
    }

    const VERSION_IMAGE: &str = "ghcr.io/hyperstructure/sandbox:0.3.0";
    const LATEST_IMAGE: &str = "ghcr.io/hyperstructure/sandbox:latest";

    /// The ID of the build `name` is on a stand-in, as `docker inspect`
    /// gives a container's image.
    fn cli_image(name: &'static str) -> impl Fn(&FakeCli) -> Result<String> {
        move |cli: &FakeCli| {
            cli.images()?
                .into_iter()
                .find(|(n, _)| n == name)
                .map(|(_, id)| id)
                .context("no such image")
        }
    }

    fn spec(image: &str, fallback: Option<&str>) -> SandboxSpec {
        SandboxSpec {
            name: "fctl-ses-1".into(),
            image: image.into(),
            fallback_image: fallback.map(str::to_owned),
            cpus: 2,
            memory_mb: 2048,
            cache: None,
        }
    }

    fn error_of<T: std::fmt::Debug>(result: Result<T>) -> String {
        match result {
            Ok(v) => format!("no error: {v:?}"),
            Err(e) => format!("{e:#}"),
        }
    }

    #[tokio::test]
    async fn sandboxes_pull_their_image_when_it_is_not_here() -> Result<()> {
        let default = spec(VERSION_IMAGE, Some(LATEST_IMAGE));
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        let (image, log) = cli.ensure(Flavor::Docker, &default).await?;
        assert_eq!(image, VERSION_IMAGE);
        assert_eq!(
            log,
            [format!("Creating sandbox fctl-ses-1 from {VERSION_IMAGE}")]
        );

        let cli = FakeCli::new(&[], &[VERSION_IMAGE, LATEST_IMAGE])?;
        let (image, log) = cli.ensure(Flavor::Docker, &default).await?;
        assert_eq!(image, VERSION_IMAGE);
        assert_eq!(log[1], format!("Pulling {VERSION_IMAGE}"));
        assert!(cli.calls().contains(&format!("pull {VERSION_IMAGE}")));

        // Apple's CLI pulls every platform of an image unless told one.
        let cli = FakeCli::new(&[], &[VERSION_IMAGE])?;
        let (image, _) = cli
            .ensure(Flavor::Apple, &spec(VERSION_IMAGE, None))
            .await?;
        assert_eq!(image, VERSION_IMAGE);
        let platform = format!("linux/{}", linux_arch(std::env::consts::ARCH));
        let pull = format!("image pull --platform {platform} {VERSION_IMAGE}");
        assert!(cli.calls().contains(&pull), "{:?}", cli.calls());
        Ok(())
    }

    /// A log to read back.
    #[derive(Default)]
    struct Lines(Mutex<Vec<String>>);

    impl Lines {
        fn log(&self) -> impl Fn(String) + Send + Sync + '_ {
            |line| {
                self.0
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(line)
            }
        }

        fn all(&self) -> Vec<String> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    fn quick(cli: &FakeCli, flavor: Flavor) -> ContainerDriver {
        cli.driver(flavor)
            .paced(Duration::from_millis(150), Duration::from_millis(10))
    }

    #[tokio::test]
    async fn pulls_say_how_far_along_they_are() -> Result<()> {
        let cli = FakeCli::new(&[], &[VERSION_IMAGE])?;
        cli.slow_pulls()?;
        let driver = quick(&cli, Flavor::Apple);
        let lines = Lines::default();
        driver
            .ensure(&spec(VERSION_IMAGE, None), &lines.log())
            .await?;
        let log = lines.all();
        assert_eq!(log[1], format!("Pulling {VERSION_IMAGE}"));
        let far = format!("{VERSION_IMAGE}: Fetching image ");
        assert!(log.iter().any(|l| l.starts_with(&far)), "{log:?}");
        assert!(
            log.last()
                .is_some_and(|l| l.starts_with(&format!("Pulled {VERSION_IMAGE} in "))),
            "{log:?}"
        );
        // It pulled once, before `run`, which would have pulled it silently.
        let calls = cli.calls();
        let pulls = calls.iter().filter(|c| c.starts_with("image pull")).count();
        assert_eq!(pulls, 1, "{calls:?}");
        let pulled = calls.iter().position(|c| c.starts_with("image pull"));
        let ran = calls.iter().position(|c| c.starts_with("run "));
        assert!(pulled < ran, "{calls:?}");
        Ok(())
    }

    #[tokio::test]
    async fn pulls_whose_download_broke_off_are_tried_again() -> Result<()> {
        let cli = FakeCli::new(&[], &[VERSION_IMAGE, LATEST_IMAGE])?;
        cli.break_pulls(2)?;
        let driver = quick(&cli, Flavor::Apple);
        let lines = Lines::default();
        let default = spec(VERSION_IMAGE, Some(LATEST_IMAGE));
        driver.ensure(&default, &lines.log()).await?;
        let log = lines.all();
        let again = format!(
            "The download of {VERSION_IMAGE} broke off (Error: StreamClosed(streamID: HTTP2StreamID(5), errorCode: HTTP2ErrorCode<0x1 ProtocolError>, location: \"NIOHTTP2/HTTP2StreamChannel.swift:892\")): trying again in 1 s"
        );
        assert_eq!(log.iter().filter(|l| **l == again).count(), 2, "{log:?}");
        assert!(cli.images()?.iter().any(|(name, _)| name == VERSION_IMAGE));

        // One that keeps breaking off fails without its progress, and
        // without pulling the fallback, whose download would break off too.
        let cli = FakeCli::new(&[], &[VERSION_IMAGE, LATEST_IMAGE])?;
        cli.break_pulls(9)?;
        let driver = quick(&cli, Flavor::Apple);
        let error = error_of(driver.ensure(&default, &|_| {}).await);
        assert_eq!(
            error,
            format!(
                "{VERSION_IMAGE} is not on this host and can't be pulled: its download broke off 3 times: `{} image pull --platform {} {VERSION_IMAGE}` failed: Error: StreamClosed(streamID: HTTP2StreamID(5), errorCode: HTTP2ErrorCode<0x1 ProtocolError>, location: \"NIOHTTP2/HTTP2StreamChannel.swift:892\")",
                cli.driver(Flavor::Apple).bin,
                driver.platform()
            )
        );
        let pulls: Vec<_> = cli
            .calls()
            .into_iter()
            .filter(|c| c.contains("pull"))
            .collect();
        assert_eq!(pulls.len(), 3, "{pulls:?}");
        assert!(
            pulls.iter().all(|c| c.ends_with(VERSION_IMAGE)),
            "{pulls:?}"
        );

        // A fallback that is here takes the image's place.
        let cli = FakeCli::new(&[LATEST_IMAGE], &[VERSION_IMAGE])?;
        cli.break_pulls(9)?;
        let driver = quick(&cli, Flavor::Apple);
        driver.ensure(&default, &|_| {}).await?;
        assert!(
            cli.calls()
                .iter()
                .any(|c| c.starts_with("run ") && c.contains(LATEST_IMAGE))
        );

        // So is one that a person watches, `fctl host image pull`.
        let cli = FakeCli::new(&[], &[VERSION_IMAGE])?;
        cli.break_pulls(1)?;
        let driver = quick(&cli, Flavor::Apple);
        driver.pull_with(VERSION_IMAGE, true, &|_| {}).await?;
        assert!(cli.images()?.iter().any(|(name, _)| name == VERSION_IMAGE));

        // A full disk would fail another try too, and isn't the network's.
        let cli = FakeCli::new(&[], &[VERSION_IMAGE])?;
        cli.break_pulls(9)?;
        let full = "Error: failed to write /var/lib/blobs/sha256/4f1c: no space left on device";
        cli.break_with(full)?;
        let driver = quick(&cli, Flavor::Apple);
        let lines = Lines::default();
        let error = error_of(driver.pull_with(VERSION_IMAGE, false, &lines.log()).await);
        assert!(error.ends_with(&format!("failed: {full}")), "{error}");
        assert!(!error.contains("broke off"), "{error}");
        assert_eq!(cli.calls().len(), 1, "{:?}", cli.calls());
        assert!(!lines.all().iter().any(|l| l.contains("trying again")));

        // An image the registry doesn't have is tried once.
        let cli = FakeCli::new(&[], &[LATEST_IMAGE])?;
        cli.break_pulls(9)?;
        let driver = quick(&cli, Flavor::Docker);
        let error = error_of(driver.pull("ghcr.io/acme/agent:1", false).await);
        assert!(
            error.ends_with("ghcr.io/acme/agent:1: manifest unknown"),
            "{error}"
        );
        assert_eq!(cli.calls().len(), 1, "{:?}", cli.calls());
        Ok(())
    }

    #[tokio::test]
    async fn sandboxes_wait_for_a_pull_of_their_image_under_way() -> Result<()> {
        let cli = FakeCli::new(&[], &[VERSION_IMAGE])?;
        cli.slow_pulls()?;
        let driver = quick(&cli, Flavor::Apple);
        let (first, second) = (Lines::default(), Lines::default());
        let mut other = spec(VERSION_IMAGE, None);
        other.name = "fctl-ses-2".into();
        let one = spec(VERSION_IMAGE, None);
        let (log_one, log_other) = (first.log(), second.log());
        // The second starts once the first is pulling.
        let pulling = || cli.calls().iter().any(|c| c.starts_with("image pull"));
        let (a, b) = tokio::join!(driver.ensure(&one, &log_one), async {
            while !pulling() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            driver.ensure(&other, &log_other).await
        });
        a?;
        b?;
        let calls = cli.calls();
        let pulls = calls.iter().filter(|c| c.starts_with("image pull")).count();
        assert_eq!(pulls, 1, "{calls:?}");
        let log = second.all();
        let waits = format!("Another pull of {VERSION_IMAGE} is under way: waiting for it");
        assert!(log.contains(&waits), "{log:?}");
        let far = format!("{VERSION_IMAGE}: Fetching image ");
        assert!(log.iter().any(|l| l.starts_with(&far)), "{log:?}");
        assert_eq!(log.last(), Some(&format!("{VERSION_IMAGE} is here")));
        Ok(())
    }

    #[tokio::test]
    async fn sandboxes_that_waited_for_a_failed_pull_fail_with_it() -> Result<()> {
        let cli = FakeCli::new(&[], &[VERSION_IMAGE])?;
        cli.slow_pulls()?;
        cli.break_pulls(9)?;
        let driver = quick(&cli, Flavor::Apple);
        let one = spec(VERSION_IMAGE, None);
        let mut other = spec(VERSION_IMAGE, None);
        other.name = "fctl-ses-2".into();
        let pulling = || cli.calls().iter().any(|c| c.starts_with("image pull"));
        let (a, b) = tokio::join!(driver.ensure(&one, &|_| {}), async {
            while !pulling() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            driver.ensure(&other, &|_| {}).await
        });
        let (a, b) = (error_of(a), error_of(b));
        assert!(a.contains("its download broke off 3 times"), "{a}");
        assert_eq!(a, b);
        // Only the first one's three tries.
        let pulls = cli
            .calls()
            .iter()
            .filter(|c| c.starts_with("image pull"))
            .count();
        assert_eq!(pulls, 3, "{:?}", cli.calls());

        // A later session tries again.
        cli.break_pulls(0)?;
        driver.ensure(&other, &|_| {}).await?;
        Ok(())
    }

    #[tokio::test]
    async fn docker_sandboxes_are_kept_off_cloud_metadata() -> Result<()> {
        let default = spec(VERSION_IMAGE, None);
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.ensure(Flavor::Docker, &default).await?;
        // No raw sockets, which would send around the routes.
        let run = cli.calls().into_iter().find(|c| c.starts_with("run -d "));
        assert!(
            run.as_deref()
                .is_some_and(|r| r.contains(" --cap-drop NET_RAW ")),
            "{run:?}"
        );

        let driver = cli.driver(Flavor::Docker);
        let sb = Sandbox {
            name: default.name.clone(),
            root: None,
        };
        let agent = cli.dir.path().join("fctl-agent");
        driver.keep_off_metadata(&sb, &agent).await?;
        let calls = cli.calls();
        let helper = "fctl-ses-1-guard";
        // A helper in the sandbox's network namespace alone, with
        // NET_ADMIN alone, runs the host's fctl-agent copied into it, from
        // the sandbox's own image (by its ID), and goes.
        let create = calls.iter().find(|c| c.starts_with("create ")).cloned();
        let image = std::fs::read_to_string(cli.dir.path().join("containers/fctl-ses-1"))?;
        assert_eq!(
            create.as_deref(),
            Some(
                format!(
                    "create --name {helper} --label sh.fctl.guard=1 --pull never --network container:fctl-ses-1 --cap-drop ALL --cap-add NET_ADMIN --user 0 --no-healthcheck --entrypoint /fctl-agent {} keep-off-metadata",
                    image.trim()
                )
                .as_str()
            ),
            "{calls:?}"
        );
        let after_create: Vec<&String> = calls
            .iter()
            .skip_while(|c| !c.starts_with("create "))
            .collect();
        assert_eq!(
            after_create,
            [
                &create.clone().unwrap_or_default(),
                &format!("cp {} {helper}:/fctl-agent", agent.display()),
                &format!("start -a {helper}"),
                &format!("rm -f {helper}"),
                &"inspect --format {{json .HostConfig.CapDrop}} fctl-ses-1".to_owned(),
            ],
            "{calls:?}"
        );
        // Nothing of the sandbox's runs with a capability it lacks.
        assert!(
            !calls.iter().any(|c| c.contains("--privileged")),
            "{calls:?}"
        );

        // When the helper fails, it goes all the same, and the error says so.
        cli.fail_guards()?;
        assert!(driver.keep_off_metadata(&sb, &agent).await.is_err());
        assert_eq!(
            cli.calls().last().map(String::as_str),
            Some(format!("rm -f {helper}").as_str())
        );

        // A host that lets its sandboxes reach them leaves them as they were.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        let driver = cli.driver(Flavor::Docker).allow_cloud_metadata(true);
        driver.ensure(&default, &|_| {}).await?;
        driver.keep_off_metadata(&sb, &agent).await?;
        let calls = cli.calls();
        assert!(!calls.iter().any(|c| c.contains("NET_RAW")), "{calls:?}");
        assert!(!calls.iter().any(|c| c.starts_with("create ")), "{calls:?}");

        // Apple's VMs aren't Docker's.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        let driver = cli.driver(Flavor::Apple);
        driver.ensure(&default, &|_| {}).await?;
        driver.keep_off_metadata(&sb, &agent).await?;
        let calls = cli.calls();
        assert!(!calls.iter().any(|c| c.contains("NET_RAW")), "{calls:?}");
        assert!(!calls.iter().any(|c| c.starts_with("create ")), "{calls:?}");
        Ok(())
    }

    #[tokio::test]
    async fn docker_sandboxes_with_raw_sockets_go_as_their_session_starts() -> Result<()> {
        let default = spec(VERSION_IMAGE, None);
        let image = cli_image(VERSION_IMAGE);
        // One made before, with raw sockets, which stopped: it goes as a run
        // starts, before anything goes by its being here, so that the run
        // makes a new one as it would any (its project's build, say).
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.uses(&default.name, &image(&cli)?)?;
        cli.stopped(&default.name)?;
        let driver = cli.driver(Flavor::Docker);
        assert!(driver.retire_raw_sandbox(&default.name).await?);
        assert!(cli.calls().contains(&"rm -f fctl-ses-1".to_owned()));
        assert!(!driver.exists(&default.name).await?);
        cli.ensure(Flavor::Docker, &default).await?;
        let made = cli.calls().into_iter().find(|c| c.starts_with("run -d "));
        assert!(
            made.as_deref()
                .is_some_and(|r| r.contains(" --cap-drop NET_RAW ")),
            "{made:?}"
        );
        // One made since, which stopped, stays, and starts again as it was.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.ensure(Flavor::Docker, &default).await?;
        cli.stopped(&default.name)?;
        assert!(
            !cli.driver(Flavor::Docker)
                .retire_raw_sandbox(&default.name)
                .await?
        );
        cli.ensure(Flavor::Docker, &default).await?;
        let calls = cli.calls();
        assert!(calls.contains(&"start fctl-ses-1".to_owned()), "{calls:?}");
        assert!(!calls.contains(&"rm -f fctl-ses-1".to_owned()), "{calls:?}");
        // No sandbox, nothing to remove; and a host that lets sandboxes
        // reach metadata keeps those with raw sockets.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        assert!(
            !cli.driver(Flavor::Docker)
                .retire_raw_sandbox(&default.name)
                .await?
        );
        cli.uses(&default.name, &image(&cli)?)?;
        cli.stopped(&default.name)?;
        let driver = cli.driver(Flavor::Docker).allow_cloud_metadata(true);
        assert!(!driver.retire_raw_sandbox(&default.name).await?);
        assert!(!cli.calls().contains(&"rm -f fctl-ses-1".to_owned()));
        // Nor does ensure remove anything, whatever the image it is given.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.uses(&default.name, &image(&cli)?)?;
        cli.stopped(&default.name)?;
        cli.ensure(Flavor::Docker, &default).await?;
        assert!(!cli.calls().contains(&"rm -f fctl-ses-1".to_owned()));

        // One that runs with raw sockets gets the routes all the same, and
        // an error that says it can still send around them.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.uses(&default.name, &image(&cli)?)?;
        let sb = Sandbox {
            name: default.name.clone(),
            root: None,
        };
        let e = cli
            .driver(Flavor::Docker)
            .keep_off_metadata(&sb, &cli.dir.path().join("fctl-agent"))
            .await
            .err()
            .map(|e| format!("{e:#}"));
        assert!(
            e.as_deref().is_some_and(|e| e.contains("raw sockets")),
            "{e:?}"
        );
        assert!(
            cli.calls()
                .contains(&"start -a fctl-ses-1-guard".to_owned()),
            "{:?}",
            cli.calls()
        );
        Ok(())
    }

    #[tokio::test]
    async fn docker_sandboxes_join_a_network_that_keeps_them_apart() -> Result<()> {
        let default = spec(VERSION_IMAGE, None);
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.ensure(Flavor::Docker, &default).await?;
        let calls = cli.calls();
        let create = format!(
            "network create --driver bridge --opt com.docker.network.bridge.enable_icc=false {SANDBOX_NETWORK}"
        );
        assert!(calls.contains(&create), "{calls:?}");
        let run = calls.iter().find(|c| c.starts_with("run ")).cloned();
        assert!(
            run.as_deref()
                .is_some_and(|r| r.contains(&format!(" --network {SANDBOX_NETWORK} "))),
            "{run:?}"
        );
        // The next sandbox finds it.
        let other = SandboxSpec {
            name: "fctl-ses-2".into(),
            ..default.clone()
        };
        cli.ensure(Flavor::Docker, &other).await?;
        assert_eq!(
            cli.calls().iter().filter(|c| **c == create).count(),
            1,
            "{:?}",
            cli.calls()
        );

        // A runtime that can't make it still starts sandboxes, as before.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.no_networks()?;
        cli.ensure(Flavor::Docker, &default).await?;
        let run = cli.calls().into_iter().find(|c| c.starts_with("run "));
        assert!(
            run.as_deref().is_some_and(|r| !r.contains("--network")),
            "{run:?}"
        );

        // Apple's VMs don't take Docker's networks.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.ensure(Flavor::Apple, &default).await?;
        assert!(
            !cli.calls().iter().any(|c| c.contains("network")),
            "{:?}",
            cli.calls()
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_default_image_falls_back_to_the_latest_published_one() -> Result<()> {
        // A release's image is published a few minutes after the release.
        let default = spec(VERSION_IMAGE, Some(LATEST_IMAGE));
        let cli = FakeCli::new(&[], &[LATEST_IMAGE])?;
        let (image, log) = cli.ensure(Flavor::Docker, &default).await?;
        assert_eq!(image, LATEST_IMAGE);
        let note = format!(
            "{VERSION_IMAGE} is not on this host and can't be pulled; starting from {LATEST_IMAGE} instead"
        );
        assert!(log.contains(&note), "{log:?}");

        let cli = FakeCli::new(&[], &[])?;
        let error = error_of(cli.ensure(Flavor::Docker, &default).await);
        let missing = format!("{VERSION_IMAGE} is not on this host and can't be pulled");
        assert!(
            error.starts_with(&format!(
                "{missing} (`fctl host image build` builds it here): "
            )),
            "{error}"
        );
        assert!(
            error.ends_with(&format!("{VERSION_IMAGE}: manifest unknown")),
            "{error}"
        );

        // A project's own image has nothing to fall back to.
        let project = spec("ghcr.io/acme/agent:1", None);
        let error = error_of(cli.ensure(Flavor::Docker, &project).await);
        let missing = "ghcr.io/acme/agent:1 is not on this host and can't be pulled: ";
        assert!(error.starts_with(missing), "{error}");
        Ok(())
    }

    #[tokio::test]
    async fn pulling_the_default_image_falls_back_to_the_latest_published_one() -> Result<()> {
        let lines = Mutex::new(Vec::new());
        let log = |line: String| {
            lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line)
        };
        let logged = || lines.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let fallback = Some(LATEST_IMAGE);

        let cli = FakeCli::new(&[], &[VERSION_IMAGE, LATEST_IMAGE])?;
        let docker = cli.driver(Flavor::Docker);
        let pulled = docker
            .pull_or_fallback(VERSION_IMAGE, fallback, false, &log)
            .await?;
        assert_eq!(pulled, VERSION_IMAGE);
        assert_eq!(cli.calls(), [format!("pull {VERSION_IMAGE}")]);
        assert!(logged().is_empty());

        // A release's image is published minutes after the release.
        let cli = FakeCli::new(&[], &[LATEST_IMAGE])?;
        let docker = cli.driver(Flavor::Docker);
        let pulled = docker
            .pull_or_fallback(VERSION_IMAGE, fallback, false, &log)
            .await?;
        assert_eq!(pulled, LATEST_IMAGE);
        assert!(
            cli.calls().contains(&format!("pull {LATEST_IMAGE}")),
            "{:?}",
            cli.calls()
        );
        let note = format!("{VERSION_IMAGE} can't be pulled; pulling {LATEST_IMAGE} instead");
        assert_eq!(logged(), [note]);

        // Sessions start from an image that is here, a build of it say.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[LATEST_IMAGE])?;
        let docker = cli.driver(Flavor::Docker);
        let error = error_of(
            docker
                .pull_or_fallback(VERSION_IMAGE, fallback, false, &log)
                .await,
        );
        assert!(
            error.ends_with(&format!("{VERSION_IMAGE}: manifest unknown")),
            "{error}"
        );
        assert!(!cli.calls().contains(&format!("pull {LATEST_IMAGE}")));

        let cli = FakeCli::new(&[], &[])?;
        let docker = cli.driver(Flavor::Docker);
        let error = error_of(
            docker
                .pull_or_fallback(VERSION_IMAGE, fallback, false, &log)
                .await,
        );
        assert!(
            error.starts_with(&format!(
                "{VERSION_IMAGE} can't be pulled, and neither can {LATEST_IMAGE} (`fctl host image build` builds it here): "
            )),
            "{error}"
        );
        assert!(
            error.ends_with(&format!("{VERSION_IMAGE}: manifest unknown")),
            "{error}"
        );

        // An image set in host.toml has nothing to fall back to.
        let error = error_of(
            docker
                .pull_or_fallback("ghcr.io/acme/agent:1", None, false, &log)
                .await,
        );
        assert!(
            error.ends_with("ghcr.io/acme/agent:1: manifest unknown"),
            "{error}"
        );
        assert_eq!(
            cli.calls(),
            [
                format!("pull {VERSION_IMAGE}"),
                format!("image inspect --format {{{{.Id}}}} {VERSION_IMAGE}"),
                format!("pull {LATEST_IMAGE}"),
                "pull ghcr.io/acme/agent:1".to_owned(),
            ]
        );
        Ok(())
    }

    #[test]
    fn pulls_that_ran_out_of_time_still_fall_back() {
        let timed_out = anyhow::Error::new(TimedOut {
            command: format!("docker pull {VERSION_IMAGE}"),
            after: SLOW_COMMAND_TIMEOUT,
        });
        assert!(may_fall_back(&timed_out));
        assert!(may_fall_back(&anyhow::anyhow!("manifest unknown")));
        // Neither would the fallback's pull get an answer.
        let not_started = anyhow::Error::new(NotStarted {
            program: "docker".into(),
            error: std::io::ErrorKind::PermissionDenied.into(),
        });
        assert!(!may_fall_back(&not_started));
        // Nor for the sessions that waited for such a pull.
        assert!(!may_fall_back(&Failure::of(&not_started).error()));
        assert!(may_fall_back(&Failure::of(&timed_out).error()));
        let refused = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";
        let unreachable = Unreachable::from_output(refused).map(anyhow::Error::new);
        assert!(unreachable.is_some_and(|e| !may_fall_back(&e)));
    }

    #[tokio::test]
    async fn pull_output_comes_line_by_line_also_when_redrawn() -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let (mut cli, out) = tokio::io::duplex(1024);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        forward_tagged(out, true, tx);
        // A redrawn bar: no newline comes until the pull ends.
        cli.write_all(b"[1/2] Fetching image 3% (5 of 7 blobs) [2s]\r")
            .await?;
        let first = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await?;
        assert_eq!(
            first,
            Some((
                true,
                "[1/2] Fetching image 3% (5 of 7 blobs) [2s]".to_owned()
            ))
        );
        cli.write_all(b"Error: StreamClosed").await?;
        drop(cli);
        assert_eq!(
            rx.recv().await,
            Some((true, "Error: StreamClosed".to_owned()))
        );
        assert_eq!(rx.recv().await, None);
        Ok(())
    }

    #[tokio::test]
    async fn other_failures_are_not_about_the_image() -> Result<()> {
        let cli = FakeCli::new(&[VERSION_IMAGE], &[LATEST_IMAGE])?;
        cli.fail_runs()?;
        let default = spec(VERSION_IMAGE, Some(LATEST_IMAGE));
        let error = error_of(cli.ensure(Flavor::Docker, &default).await);
        assert!(error.starts_with("starting fctl-ses-1: "), "{error}");
        assert!(error.contains("no room for it"), "{error}");
        assert!(
            !cli.calls().iter().any(|c| c.contains("pull")),
            "{:?}",
            cli.calls()
        );
        Ok(())
    }

    #[tokio::test]
    async fn docker_that_refuses_the_host_is_named_rather_than_the_image() -> Result<()> {
        for (refused, why) in [
            (
                "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock: Get \"http://%2Fvar%2Frun%2Fdocker.sock/v1.47/containers/json\": dial unix /var/run/docker.sock: connect: permission denied",
                "can't connect",
            ),
            (
                "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
                "the Docker daemon isn't running",
            ),
        ] {
            let cli = FakeCli::new(&[], &[VERSION_IMAGE, LATEST_IMAGE])?;
            cli.refuse(refused)?;
            let unreachable = |e: &anyhow::Error| {
                let text = format!("{e:#}");
                e.is::<Unreachable>()
                    && text.starts_with(&format!("fctl can't use Docker: {why}"))
                    && !text.contains("image build")
            };
            // Sessions and sign-ins say why, and pull nothing.
            let default = spec(VERSION_IMAGE, Some(LATEST_IMAGE));
            let ensured = cli.ensure(Flavor::Docker, &default).await;
            assert!(ensured.as_ref().is_err_and(unreachable), "{ensured:?}");
            let pulled = cli
                .driver(Flavor::Docker)
                .pull_or_fallback(VERSION_IMAGE, Some(LATEST_IMAGE), true, &|_| {})
                .await;
            assert!(pulled.as_ref().is_err_and(unreachable), "{pulled:?}");
            let calls = cli.calls();
            assert!(!calls.iter().any(|c| c.starts_with("run")), "{calls:?}");
            assert_eq!(
                calls.iter().filter(|c| c.starts_with("pull")).count(),
                1,
                "{calls:?}"
            );
            // The driver's state says so too: the host's hello, `fctl host
            // status` and doctor show it.
            let info = cli.driver(Flavor::Docker).probe().await;
            assert!(!info.available);
            let detail = info.detail.unwrap_or_default();
            assert!(detail.starts_with(why), "{detail}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn nothing_is_missing_when_the_cli_cannot_start() -> Result<()> {
        // The image is here and published, but the system won't run the CLI.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[VERSION_IMAGE, LATEST_IMAGE])?;
        cli.wont_start()?;
        let refused = format!(
            "running {}: Permission denied (os error 13)",
            cli.dir.path().join("cli").display()
        );
        let docker = cli.driver(Flavor::Docker);
        let not_started = |e: anyhow::Error| e.is::<NotStarted>();
        assert!(docker.image(VERSION_IMAGE).await.is_err_and(not_started));
        // A sandbox it can't stop or remove isn't gone.
        let sb = Sandbox {
            name: "fctl-ses-1".into(),
            root: None,
        };
        assert!(docker.exists(&sb.name).await.is_err_and(not_started));
        assert!(docker.stop(&sb).await.is_err_and(not_started));
        assert!(docker.remove(&sb).await.is_err_and(not_started));

        // The host pulls neither the image nor `latest` in its place.
        let default = spec(VERSION_IMAGE, Some(LATEST_IMAGE));
        assert_eq!(
            error_of(cli.ensure(Flavor::Docker, &default).await),
            refused
        );
        let lines = Mutex::new(Vec::new());
        let log = |line: String| {
            lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line)
        };
        let created = docker.create(&default, VERSION_IMAGE, &log).await;
        assert!(matches!(&created, Err(Create::Failed(e)) if e.is::<NotStarted>()));
        let pulled = docker
            .pull_or_fallback(VERSION_IMAGE, Some(LATEST_IMAGE), false, &log)
            .await;
        assert_eq!(error_of(pulled), refused);
        assert!(
            lines
                .into_inner()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        Ok(())
    }

    /// A stand-in CLI that prints `info` for `docker info` and for
    /// `container system status`, and `df` for a `run` of an image in
    /// `have`, logging every call in `calls`.
    fn disk_cli(dir: &Path, info: &str, have: &str) -> Result<ContainerDriver> {
        let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\\noverlay 61202244 40000000 18066668 69%% /\\n";
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{calls}'\ncase \"$1\" in\n  info|system) echo '{info}' ;;\n  run) case \" $* \" in *\" {have} -Pk / \"*) printf '{df}' ;; *) echo 'Unable to find image' >&2; exit 125 ;; esac ;;\n  *) exit 2 ;;\nesac\n",
            calls = dir.join("calls").display(),
        );
        let bin = dir.join("cli");
        write_script(&bin, &script)?;
        Ok(ContainerDriver::with_bin(
            Flavor::Docker,
            bin.display().to_string(),
        ))
    }

    #[test]
    fn apples_app_root_comes_from_its_status() {
        let now = r#"{"status": "running", "paths": {"appRoot": "/Volumes/Big/container/", "installRoot": "/usr/local/"}}"#;
        let before = r#"{"status": "running", "appRoot": "/Users/ada/Library/Application Support/com.apple.container/"}"#;
        assert_eq!(
            apple_app_root(now),
            Some(PathBuf::from("/Volumes/Big/container/"))
        );
        assert_eq!(
            apple_app_root(before),
            Some(PathBuf::from(
                "/Users/ada/Library/Application Support/com.apple.container/"
            ))
        );
        assert_eq!(apple_app_root(r#"{"status": "unregistered"}"#), None);
        assert_eq!(apple_app_root(r#"{"appRoot": ""}"#), None);
        assert_eq!(apple_app_root("apiserver is not running"), None);
    }

    #[tokio::test]
    async fn apple_sandboxes_are_measured_in_the_app_root() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("container");
        std::fs::create_dir(&root)?;
        let status = format!(
            r#"{{"status": "running", "paths": {{"appRoot": "{}"}}}}"#,
            root.display()
        );
        let mut driver = disk_cli(dir.path(), &status, "-")?;
        driver.flavor = Flavor::Apple;
        let data = dir.path().join("data");
        assert_eq!(driver.disk_spot(&data).await, Some(DiskSpot::Dir(root)));
        // A runtime too old to say measures the Mac's disk anyway.
        let older = ContainerDriver::with_bin(Flavor::Apple, "false".into());
        assert!(matches!(
            older.disk_spot(&data).await,
            Some(DiskSpot::Dir(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn docker_is_measured_where_it_keeps_containers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("data");
        // Its root directory, when it is on this machine.
        let here = dir.path().display().to_string();
        let driver = disk_cli(dir.path(), &here, "-")?;
        let spot = driver.disk_spot(&data).await;
        if cfg!(target_os = "linux") {
            assert_eq!(spot, Some(DiskSpot::Dir(dir.path().to_owned())));
        } else {
            assert_eq!(spot, Some(DiskSpot::DockerVm));
        }
        // Otherwise inside its VM, as on macOS.
        let driver = disk_cli(dir.path(), "/var/lib/fctl-test-not-here", "-")?;
        assert_eq!(driver.disk_spot(&data).await, Some(DiskSpot::DockerVm));
        // A daemon that doesn't answer leaves it as it was.
        let down = ContainerDriver::with_bin(Flavor::Docker, "false".into());
        assert_eq!(down.disk_spot(&data).await, None);
        Ok(())
    }

    #[tokio::test]
    async fn the_docker_vm_is_measured_in_a_short_lived_container() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let latest = "ghcr.io/hyperstructure/sandbox:latest";
        let driver = disk_cli(dir.path(), "-", latest)?;
        // The host's image isn't here yet; the one it falls back to is.
        let images = [
            "ghcr.io/hyperstructure/sandbox:0.6.0".to_owned(),
            latest.to_owned(),
        ];
        assert_eq!(driver.vm_disk_free_mb(&images).await, Some(17_643));
        let calls = std::fs::read_to_string(dir.path().join("calls"))?;
        let calls: Vec<&str> = calls.lines().collect();
        assert_eq!(
            calls,
            [
                "run --rm --pull never --network none --entrypoint df ghcr.io/hyperstructure/sandbox:0.6.0 -Pk /",
                "run --rm --pull never --network none --entrypoint df ghcr.io/hyperstructure/sandbox:latest -Pk /",
            ]
        );
        assert_eq!(driver.vm_disk_free_mb(&images[..1]).await, None);
        Ok(())
    }

    /// A stand-in CLI whose one sandbox runs, logging every call in
    /// `calls`. Its `clean` runs `clean`.
    fn running_cli(dir: &Path, flavor: Flavor, clean: &str) -> Result<ContainerDriver> {
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{calls}'\ncase \"$1\" in\n  inspect) if [ \"$2\" = --format ]; then echo running; else echo '[{{\"status\": {{\"state\": \"running\"}}}}]'; fi ;;\n  exec|stop) ;;\n  clean) {clean} ;;\n  *) exit 2 ;;\nesac\n",
            calls = dir.join("calls").display(),
        );
        let bin = dir.join("cli");
        write_script(&bin, &script)?;
        Ok(ContainerDriver::with_bin(flavor, bin.display().to_string()))
    }

    fn calls_in(dir: &Path) -> Result<Vec<String>> {
        let calls = std::fs::read_to_string(dir.join("calls"))?;
        Ok(calls.lines().map(str::to_owned).collect())
    }

    #[tokio::test]
    async fn apple_sandboxes_give_back_the_space_of_deleted_files_as_they_stop() -> Result<()> {
        let sb = Sandbox {
            name: "fctl-ses-1".into(),
            root: None,
        };
        let cleans = "echo \"$2\"";
        // Apple's `container` before 1.4 looks for a plugin.
        let has_no_clean = "echo \"Error: Plugin 'container-clean' not found.\" >&2; exit 64";
        for clean in [cleans, has_no_clean] {
            let dir = tempfile::tempdir()?;
            running_cli(dir.path(), Flavor::Apple, clean)?
                .stop(&sb)
                .await?;
            // While it runs, after a `sync`: ext4 trims only what its
            // journal has committed.
            assert_eq!(
                calls_in(dir.path())?,
                [
                    "inspect fctl-ses-1",
                    "exec fctl-ses-1 sync",
                    "clean fctl-ses-1",
                    "stop -t 20 fctl-ses-1"
                ]
            );
        }
        // Docker's containers share a filesystem, which frees what they delete.
        let dir = tempfile::tempdir()?;
        running_cli(dir.path(), Flavor::Docker, cleans)?
            .stop(&sb)
            .await?;
        assert_eq!(
            calls_in(dir.path())?,
            [
                "inspect --format {{.State.Status}} fctl-ses-1",
                "stop -t 20 fctl-ses-1"
            ]
        );
        Ok(())
    }

    /// A stand-in for Apple's `container` with one sandbox, whose state its
    /// API server (`listed`) and the VM's runtime (`runtime`) keep apart, as
    /// Apple's do. With `wedge` there, a `stop` fails as Apple's did when
    /// the VM's init couldn't kill the cgroups Podman had made in the
    /// sandbox: the runtime is left stopping, and the API server lists the
    /// sandbox as running. Then `exec`, `cp` and `clean` are refused, and
    /// `start` does nothing, until a `stop` succeeds. With `stuck` there,
    /// every `stop` fails. With `lost` there, it can't be started again once
    /// it has answered an `inspect`.
    const APPLE: &str = r##"#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/calls"
for last in "$@"; do :; done
listed=$(cat "$d/listed")
runtime=$(cat "$d/runtime")
refuse() {
  printf 'Error: failed to %s (cause: "invalidState: "cannot %s: container is not running"")\n' "$1" "$2" >&2
  exit 1
}
case "$1" in
  inspect)
    printf '[{"configuration": {"id": "%s"}, "status": "%s"}]\n' "$last" "$listed"
    [ ! -e "$d/lost" ] || chmod 644 "$0" ;;
  exec) [ "$runtime" = running ] || refuse "create process in container" exec ;;
  cp) [ "$runtime" = running ] || refuse "copy into container" copyIn ;;
  clean) [ "$runtime" = running ] || refuse "clean container" clean ;;
  stop)
    if [ -e "$d/stuck" ] || { [ -e "$d/wedge" ] && [ "$runtime" = running ]; }; then
      [ "$runtime" != running ] || echo stopping > "$d/runtime"
      printf 'Error: internalError: "failed to stop container" (cause: "internalError: "failed to stop container %s (cause: "internalError: "failed to delete process (cause: "internalError: "deleteProcess: failed with errno 95: failed to write to /sys/fs/cgroup/container/%s/libpod_parent/cgroup.kill"")"")"")\n' "$last" "$last" >&2
      exit 1
    fi
    echo stopped > "$d/listed"
    echo stopped > "$d/runtime"
    echo "$last" ;;
  start)
    if [ "$listed" != running ]; then
      echo running > "$d/listed"
      echo running > "$d/runtime"
    fi
    echo "$last" ;;
  *) echo "unexpected: $*" >&2; exit 2 ;;
esac
"##;

    /// [`APPLE`] in `dir`, its sandbox `listed` as it says and its runtime
    /// in the state `runtime`.
    fn apple_cli(dir: &Path, listed: &str, runtime: &str) -> Result<ContainerDriver> {
        std::fs::write(dir.join("listed"), listed)?;
        std::fs::write(dir.join("runtime"), runtime)?;
        let bin = dir.join("cli");
        write_script(&bin, APPLE)?;
        Ok(ContainerDriver::with_bin(
            Flavor::Apple,
            bin.display().to_string(),
        ))
    }

    /// Readies the sandbox of [`spec`] with `driver`, and puts fctl-agent
    /// in it: what it said in the session's log.
    async fn ready(driver: &ContainerDriver) -> Result<Vec<String>> {
        let lines = Mutex::new(Vec::new());
        let log = |line: String| {
            lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line)
        };
        let sb = driver.ensure(&spec(VERSION_IMAGE, None), &log).await?;
        driver.install_agent(&sb, Path::new("fctl-agent")).await?;
        Ok(lines.into_inner().unwrap_or_else(PoisonError::into_inner))
    }

    #[tokio::test]
    async fn apple_sandboxes_that_fail_to_stop_are_stopped_again() -> Result<()> {
        let sb = Sandbox {
            name: "fctl-ses-1".into(),
            root: None,
        };
        let dir = tempfile::tempdir()?;
        let apple = apple_cli(dir.path(), "running", "running")?;
        std::fs::write(dir.path().join("wedge"), "")?;
        apple.stop(&sb).await?;
        assert_eq!(
            calls_in(dir.path())?,
            [
                "inspect fctl-ses-1",
                "exec fctl-ses-1 sync",
                "clean fctl-ses-1",
                "stop -t 20 fctl-ses-1",
                "inspect fctl-ses-1",
                "stop -t 20 fctl-ses-1"
            ]
        );
        // The session resumes in it.
        assert_eq!(
            ready(&apple).await?,
            ["Starting the existing sandbox fctl-ses-1"]
        );

        // One that doesn't stop the second time either is reported.
        let dir = tempfile::tempdir()?;
        let apple = apple_cli(dir.path(), "running", "running")?;
        std::fs::write(dir.path().join("stuck"), "")?;
        let error = error_of(apple.stop(&sb).await);
        assert!(
            error.ends_with("libpod_parent/cgroup.kill\"\")\"\")\"\")"),
            "{error}"
        );
        let stops = calls_in(dir.path())?
            .into_iter()
            .filter(|c| c.starts_with("stop "))
            .count();
        assert_eq!(stops, 2);
        Ok(())
    }

    #[tokio::test]
    async fn sandboxes_listed_as_running_that_take_no_commands_start_again() -> Result<()> {
        // As hosts before this left the sandboxes they failed to stop.
        let dir = tempfile::tempdir()?;
        let apple = apple_cli(dir.path(), "running", "stopping")?;
        assert_eq!(
            ready(&apple).await?,
            [
                "Starting the sandbox fctl-ses-1 again: it is listed as running but takes no commands"
            ]
        );
        assert_eq!(
            calls_in(dir.path())?[..4],
            [
                "inspect fctl-ses-1",
                "exec fctl-ses-1 true",
                "stop -t 20 fctl-ses-1",
                "start fctl-ses-1"
            ]
        );

        // One that runs is taken as it is.
        let dir = tempfile::tempdir()?;
        let apple = apple_cli(dir.path(), "running", "running")?;
        assert!(ready(&apple).await?.is_empty());
        assert_eq!(
            calls_in(dir.path())?[..2],
            ["inspect fctl-ses-1", "exec fctl-ses-1 true"]
        );
        assert!(!calls_in(dir.path())?.contains(&"start fctl-ses-1".to_owned()));

        // One whose runtime stops answering is left as it is.
        let dir = tempfile::tempdir()?;
        let apple = apple_cli(dir.path(), "running", "stopping")?;
        std::fs::write(dir.path().join("lost"), "")?;
        let lines = Mutex::new(Vec::new());
        let log = |line: String| {
            lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line)
        };
        let ensured = apple.ensure(&spec(VERSION_IMAGE, None), &log).await;
        assert!(ensured.is_err_and(|e| e.is::<NotStarted>()));
        assert!(
            lines
                .into_inner()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test]
    async fn says_whether_the_runtime_is_missing_or_stopped() {
        // `true` and `false` stand in for a CLI whose every command succeeds or fails.
        for (flavor, bin, available, detail) in [
            (
                Flavor::Apple,
                "fctl-test-missing",
                false,
                "Apple's `container` is not installed",
            ),
            (
                Flavor::Apple,
                "false",
                false,
                "the `container` service is not running",
            ),
            (Flavor::Apple, "true", true, "ready"),
            (
                Flavor::Docker,
                "fctl-test-missing",
                false,
                "the docker CLI is not installed",
            ),
            (
                Flavor::Docker,
                "false",
                false,
                "the Docker daemon isn't running",
            ),
        ] {
            let driver = ContainerDriver::with_bin(flavor, bin.into());
            let info = driver.probe().await;
            assert_eq!(info.available, available, "{bin}");
            let got = info.detail.unwrap_or_default();
            assert!(got.starts_with(detail), "{bin}: {got}");
        }
    }

    #[tokio::test]
    async fn starts_apples_service_when_it_is_not_running() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let bin = dir.path().join("container");
        // `system status` fails until `system start` has run.
        let script = format!(
            r#"#!/bin/sh
echo "$*" >> '{dir}/calls'
case "$*" in
  "system status") test -e '{dir}/up' ;;
  "system start --disable-kernel-install") touch '{dir}/up' ;;
  *) exit 1 ;;
esac
"#,
            dir = dir.path().display()
        );
        write_script(&bin, &script)?;
        let apple = ContainerDriver::with_bin(Flavor::Apple, bin.display().to_string());
        assert!(!apple.probe().await.available);
        assert!(apple.start_service().await?);
        assert!(apple.probe().await.available);
        // Once it runs, it is left alone.
        assert!(!apple.start_service().await?);
        let calls = std::fs::read_to_string(dir.path().join("calls"))?;
        assert_eq!(
            calls
                .lines()
                .filter(|c| c.starts_with("system start"))
                .count(),
            1,
            "{calls}"
        );
        // Docker's daemon is its owner's to start.
        let docker = ContainerDriver::with_bin(Flavor::Docker, bin.display().to_string());
        std::fs::remove_file(dir.path().join("up"))?;
        assert!(!docker.start_service().await?);
        // A CLI that is missing, or whose service won't start, starts nothing.
        let missing = ContainerDriver::with_bin(Flavor::Apple, "fctl-test-missing".into());
        assert!(!missing.start_service().await?);
        let broken = ContainerDriver::with_bin(Flavor::Apple, "false".into());
        assert!(broken.start_service().await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn fctl_agent_runs_as_root_and_claude_as_the_images_user() -> Result<()> {
        let sb = Sandbox {
            name: "fctl-ses-1".into(),
            root: None,
        };
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        let docker = cli.driver(Flavor::Docker);
        docker.install_agent(&sb, Path::new("fctl-agent")).await?;
        docker.start_agent(&sb).await?;
        assert_eq!(
            cli.calls(),
            [
                // Root's, as fctl-agent runs as root from there.
                format!("exec -u 0 fctl-ses-1 /bin/sh -c PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH; {AGENT_DIR_SCRIPT}").as_str(),
                // Beside the one that may run, then in its place.
                "cp fctl-agent fctl-ses-1:/opt/fctl/bin/fctl-agent.new",
                "exec -u 0 fctl-ses-1 /bin/sh -c PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH; chown 0:0 /opt/fctl/bin/fctl-agent.new && chmod 755 /opt/fctl/bin/fctl-agent.new && mv -f /opt/fctl/bin/fctl-agent.new /opt/fctl/bin/fctl-agent",
                "exec fctl-ses-1 /bin/sh -c PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH; id -u",
                "exec -d -u 0 fctl-ses-1 /opt/fctl/bin/fctl-agent serve --user 1000 --socket /var/lib/fctl-agent/agent.sock --state /var/lib/fctl-agent/state --log /var/lib/fctl-agent/agent.log",
            ]
        );
        // The host reaches it as root.
        if let Some(mut exec) = docker.attach(&sb, Socket::Host).await?.child {
            exec.wait().await?;
        }
        assert_eq!(
            cli.calls().last().map(String::as_str),
            Some(
                "exec -i -u 0 fctl-ses-1 /opt/fctl/bin/fctl-agent attach --socket /var/lib/fctl-agent/agent.sock"
            )
        );

        // An image that runs as root runs Claude as root.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.user("0:0")?;
        cli.driver(Flavor::Docker).start_agent(&sb).await?;
        assert!(
            cli.calls()
                .last()
                .is_some_and(|c| c.contains(" serve --user 0 ")),
            "{:?}",
            cli.calls()
        );
        // One whose user can't be told stops there.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.user("nobody knows")?;
        assert!(cli.driver(Flavor::Docker).start_agent(&sb).await.is_err());
        assert!(!cli.calls().iter().any(|c| c.contains(" serve ")));
        Ok(())
    }

    #[tokio::test]
    async fn hosts_that_want_no_root_agent_run_it_as_the_images_user() -> Result<()> {
        let sb = Sandbox {
            name: "fctl-ses-1".into(),
            root: None,
        };
        let dir = tempfile::tempdir()?;
        let binary = dir.path().join("fctl-agent");
        std::fs::write(&binary, "a fctl-agent")?;
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        let docker = cli.driver(Flavor::Docker).agent_as_root(false);
        docker.install_agent(&sb, &binary).await?;
        docker.start_agent(&sb).await?;
        if let Some(mut exec) = docker.attach(&sb, Socket::Host).await?.child {
            exec.wait().await?;
        }
        // Nothing as root: the user puts fctl-agent in its home itself.
        assert_eq!(
            cli.calls(),
            [
                "exec fctl-ses-1 /bin/sh -c PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH; if [ -d /var/lib/fctl-agent ]; then echo root; else echo user; fi",
                r#"exec -i fctl-ses-1 sh -c mkdir -p "$HOME/.fctl/bin" && cat > "$HOME/.fctl/bin/fctl-agent.new" && chmod 755 "$HOME/.fctl/bin/fctl-agent.new" && mv -f "$HOME/.fctl/bin/fctl-agent.new" "$HOME/.fctl/bin/fctl-agent""#,
                "exec fctl-ses-1 /bin/sh -c PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH; if [ -d /var/lib/fctl-agent ]; then echo root; else echo user; fi",
                r#"exec -d fctl-ses-1 sh -c mkdir -p "$HOME/.fctl" && exec "$HOME/.fctl/bin/fctl-agent" serve --socket "$HOME/.fctl/agent.sock" --state "$HOME/.fctl/state" --log "$HOME/.fctl/agent.log""#,
                "exec fctl-ses-1 /bin/sh -c PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH; if [ -d /var/lib/fctl-agent ]; then echo root; else echo user; fi",
                r#"exec -i fctl-ses-1 sh -c a="$HOME/.fctl/bin/fctl-agent"; [ -x "$a" ] || a=/opt/fctl/bin/fctl-agent; exec "$a" attach --socket "$HOME/.fctl/agent.sock""#,
            ]
        );
        // A sandbox that doesn't say gets no supervisor beside one that may
        // run as root: the host tries again.
        let silent = ContainerDriver::with_bin(Flavor::Docker, "fctl-test-missing".into())
            .agent_as_root(false);
        assert!(silent.start_agent(&sb).await.is_err());
        assert!(silent.attach(&sb, Socket::Host).await.is_err());
        // One that ran it as root keeps doing so, rather than start another.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.ran_agent_as_root()?;
        let docker = cli.driver(Flavor::Docker).agent_as_root(false);
        docker.start_agent(&sb).await?;
        assert!(
            cli.calls().last().is_some_and(|c| c.starts_with(
                "exec -d -u 0 fctl-ses-1 /opt/fctl/bin/fctl-agent serve --user 1000 "
            )),
            "{:?}",
            cli.calls()
        );

        // Package caches: no chown of a new volume, and no root to measure
        // or empty them.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        let cached = SandboxSpec {
            cache: Some(Spot::Volume(caches::volume("prj_1"))),
            ..spec(VERSION_IMAGE, None)
        };
        let docker = cli.driver(Flavor::Docker).agent_as_root(false);
        docker.ensure(&cached, &|_| {}).await?;
        let images = [VERSION_IMAGE.to_owned()];
        docker
            .volume_size_mb(&caches::volume("prj_1"), &images)
            .await?;
        let calls = cli.calls();
        assert!(
            !calls.iter().any(|c| c.starts_with("exec -u 0")),
            "{calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|c| c.starts_with("run --rm --pull never --network none --mount ")),
            "{calls:?}"
        );
        assert!(!calls.iter().any(|c| c.contains("--user 0")), "{calls:?}");
        Ok(())
    }

    #[tokio::test]
    async fn docker_sandboxes_mount_their_projects_caches_and_get_to_write_them() -> Result<()> {
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        let cached = SandboxSpec {
            cache: Some(Spot::Volume(caches::volume("prj_1"))),
            ..spec(VERSION_IMAGE, None)
        };
        cli.ensure(Flavor::Docker, &cached).await?;
        let calls = cli.calls();
        let run = calls
            .iter()
            .find(|c| c.starts_with("run "))
            .cloned()
            .unwrap_or_default();
        assert!(
            run.contains(
                " --mount type=volume,source=fctl-cache-prj_1,target=/var/cache/fctl --entrypoint tail "
            ),
            "{run}"
        );
        // Docker makes a new volume root's: the sandbox's user gets it.
        let given = calls.iter().find(|c| c.starts_with("exec -u 0 ")).cloned();
        assert_eq!(
            given.as_deref(),
            Some(
                r#"exec -u 0 fctl-ses-1 /bin/sh -c PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH; [ "$(stat -c %u:%g /var/cache/fctl)" = "$1" ] || chown -R "$1" /var/cache/fctl sh 1000:1000"#
            )
        );
        assert_eq!(cli.volumes()?, [("fctl-cache-prj_1".to_owned(), 0)]);

        // An image whose user is root has nothing to give.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.user("0:0")?;
        cli.ensure(Flavor::Docker, &cached).await?;
        assert!(!cli.calls().iter().any(|c| c.starts_with("exec -u 0")));

        // Without caches, nothing is mounted or given.
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        cli.ensure(Flavor::Docker, &spec(VERSION_IMAGE, None))
            .await?;
        assert!(
            !cli.calls()
                .iter()
                .any(|c| c.contains("--mount") || c.starts_with("exec"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn apple_sandboxes_mount_their_projects_cache_directory() -> Result<()> {
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        let dir = PathBuf::from("/Users/ada/Library/Application Support/fctl/host/caches/prj_1");
        let cached = SandboxSpec {
            cache: Some(Spot::Dir(dir.clone())),
            ..spec(VERSION_IMAGE, None)
        };
        cli.ensure(Flavor::Apple, &cached).await?;
        let run = cli
            .calls()
            .into_iter()
            .find(|c| c.starts_with("run "))
            .unwrap_or_default();
        let mount = format!(
            " --mount type=bind,source={},target=/var/cache/fctl ",
            dir.display()
        );
        assert!(run.contains(&mount), "{run}");
        // A share of the Mac's needs no owner.
        assert!(!cli.calls().iter().any(|c| c.starts_with("exec")));
        Ok(())
    }

    #[tokio::test]
    async fn docker_volumes_are_listed_measured_and_cleared() -> Result<()> {
        let cli = FakeCli::new(&[VERSION_IMAGE], &[])?;
        let docker = cli.driver(Flavor::Docker);
        let images = [LATEST_IMAGE.to_owned(), VERSION_IMAGE.to_owned()];
        cli.volume("fctl-cache-prj_1", 3 * 1024 * 1024 + 1)?;
        cli.volume("fctl-cache-prj_2", 10)?;
        cli.volume("buildx_buildkit_state", 10)?;
        assert_eq!(docker.cache_volumes().await?, ["prj_1", "prj_2"]);
        // In the first of the host's images that is here, without its network.
        assert_eq!(
            docker.volume_size_mb("fctl-cache-prj_1", &images).await?,
            3073
        );
        let du = cli
            .calls()
            .into_iter()
            .rfind(|c| c.contains(" du "))
            .unwrap_or_default();
        assert_eq!(
            du,
            format!(
                "run --rm --pull never --network none --user 0 --mount type=volume,source=fctl-cache-prj_1,target=/cache,readonly --entrypoint du {VERSION_IMAGE} -sk /cache"
            )
        );
        // A sandbox mounts prj_1's, stopped or not: it stays, emptied.
        cli.uses("fctl-ses-1", "sha256:1")?;
        std::fs::write(
            cli.dir.path().join("mounts/fctl-ses-1"),
            "fctl-cache-prj_1\n",
        )?;
        assert!(
            !docker
                .clear_volume("fctl-cache-prj_1", false, &images)
                .await?
        );
        // Nothing mounts prj_2's: it goes.
        assert!(
            docker
                .clear_volume("fctl-cache-prj_2", false, &images)
                .await?
        );
        assert_eq!(
            cli.volumes()?,
            [
                ("buildx_buildkit_state".to_owned(), 10),
                ("fctl-cache-prj_1".to_owned(), 0)
            ]
        );
        // Kept, it is only emptied; gone, nothing makes it again.
        cli.volume("fctl-cache-prj_2", 10)?;
        assert!(
            !docker
                .clear_volume("fctl-cache-prj_2", true, &images)
                .await?
        );
        assert_eq!(cli.volumes()?[2], ("fctl-cache-prj_2".to_owned(), 0));
        assert!(
            docker
                .clear_volume("fctl-cache-prj_9", true, &images)
                .await?
        );
        assert_eq!(cli.volumes()?.len(), 3);
        Ok(())
    }

    fn named(name: &str) -> SandboxSpec {
        SandboxSpec {
            name: name.into(),
            ..spec(VERSION_IMAGE, None)
        }
    }

    fn sandbox(name: &str) -> Sandbox {
        Sandbox {
            name: name.into(),
            root: None,
        }
    }

    /// Readies the sandbox `spec` names: what it said in the session's log.
    async fn ensured(driver: &ContainerDriver, spec: &SandboxSpec) -> Result<Vec<String>> {
        let lines = Mutex::new(Vec::new());
        let log = |line: String| {
            lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line)
        };
        driver.ensure(spec, &log).await?;
        Ok(lines.into_inner().unwrap_or_else(PoisonError::into_inner))
    }

    #[tokio::test]
    async fn the_host_stops_a_sandbox_whose_vm_stopped_answering() -> Result<()> {
        let (frozen, fine) = ("fctl-ses-stuck-a1", "fctl-ses-stuck-a2");
        let apple = StuckApple::new(&[frozen, fine], &[frozen])?;
        let driver = apple.driver();
        let (its, others) = (apple.helper(frozen)?, apple.helper(fine)?);

        // An `exec` in it waits for ever, and runs out of time: the host
        // asks each sandbox's VM for its numbers, and stops the one that
        // doesn't answer, killing the process that runs its VM.
        let r = driver.exec(&sandbox(frozen), "true").await;
        assert!(timed_out(&r), "{}", error_of(r));
        assert!(driver.stopped_as_stuck(frozen));
        assert!(!apple.runs(frozen)?);
        assert!(stuck::helpers_of(&ps()?, frozen).is_empty(), "{its} runs");
        // The other runs on, and takes commands again.
        assert!(!driver.stopped_as_stuck(fine));
        assert!(apple.runs(fine)?);
        assert_eq!(stuck::helpers_of(&ps()?, fine), [others]);
        assert!(driver.exec(&sandbox(fine), "true").await.is_ok());

        // A session resumes in it: it starts again.
        assert_eq!(
            ensured(&driver, &named(frozen)).await?,
            [format!("Starting the existing sandbox {frozen}")]
        );
        assert!(apple.runs(frozen)?);
        assert!(!driver.stopped_as_stuck(frozen));
        Ok(())
    }

    #[tokio::test]
    async fn sessions_resume_in_sandboxes_whose_vms_stopped_answering() -> Result<()> {
        let frozen = "fctl-ses-stuck-b1";
        let apple = StuckApple::new(&[frozen], &[frozen])?;
        let driver = apple.driver();
        let before = apple.helper(frozen)?;
        assert_eq!(
            ensured(&driver, &named(frozen)).await?,
            [format!(
                "Starting the sandbox {frozen} again: its VM stopped answering, so the host stopped it"
            )]
        );
        assert!(apple.runs(frozen)?);
        assert_ne!(apple.helper(frozen)?, before);
        assert!(!driver.stopped_as_stuck(frozen));
        Ok(())
    }

    #[tokio::test]
    async fn commands_that_a_stuck_vm_held_up_go_through_once_the_host_stops_it() -> Result<()> {
        let (frozen, fine, new) = (
            "fctl-ses-stuck-c1",
            "fctl-ses-stuck-c2",
            "fctl-ses-stuck-c3",
        );
        let apple = StuckApple::new(&[frozen, fine], &[frozen])?;
        let driver = apple.driver();
        apple.held_by(frozen)?;

        // A session resumes in a sandbox that answers: its `exec` waits on
        // the API server, which waits on the frozen VM, until the host
        // stops that one. Then it goes through.
        assert!(ensured(&driver, &named(fine)).await?.is_empty());
        assert!(driver.stopped_as_stuck(frozen));
        let tries = apple
            .calls()?
            .into_iter()
            .filter(|c| *c == format!("exec {fine} true"))
            .count();
        assert_eq!(tries, 2);

        // A new sandbox waits on it too, and starts once the host stops it.
        let apple = StuckApple::new(&[frozen], &[frozen])?;
        let driver = apple.driver();
        apple.held_by(frozen)?;
        assert!(ensured(&driver, &named(new)).await?[0].starts_with("Creating sandbox"));
        assert!(apple.runs(new)?);
        assert!(driver.stopped_as_stuck(frozen));
        assert!(!apple.runs(frozen)?);
        Ok(())
    }

    #[tokio::test]
    async fn sandboxes_the_host_stopped_are_known_so_until_they_start_again() -> Result<()> {
        let frozen = "fctl-ses-stuck-f1";
        let apple = StuckApple::new(&[frozen], &[frozen])?;
        let driver = apple.driver();
        assert!(timed_out(&driver.exec(&sandbox(frozen), "true").await));
        assert!(driver.stopped_as_stuck(frozen));
        // Someone starts it outside fctl: it answers, and a session
        // resumes in it as it is.
        apple.cli(&["start", frozen])?;
        assert!(ensured(&driver, &named(frozen)).await?.is_empty());
        assert!(!driver.stopped_as_stuck(frozen));

        // A start that fails for another reason says so, not that the
        // sandbox stopped answering.
        apple.freeze(frozen)?;
        assert!(timed_out(&driver.exec(&sandbox(frozen), "true").await));
        assert!(driver.stopped_as_stuck(frozen));
        apple.refuse_starts()?;
        let said = error_of(ensured(&driver, &named(frozen)).await);
        assert!(
            said.ends_with("Error: failed to bootstrap container"),
            "{said}"
        );
        assert!(!driver.stopped_as_stuck(frozen));
        Ok(())
    }

    #[tokio::test]
    async fn sandboxes_whose_vms_stopped_answering_stop() -> Result<()> {
        let frozen = "fctl-ses-stuck-d1";
        let apple = StuckApple::new(&[frozen], &[frozen])?;
        let driver = apple.driver();
        driver.stop(&sandbox(frozen)).await?;
        assert!(!apple.runs(frozen)?);
        assert!(driver.stopped_as_stuck(frozen));
        // And go.
        driver.remove(&sandbox(frozen)).await?;
        assert!(!driver.stopped_as_stuck(frozen));
        Ok(())
    }

    #[tokio::test]
    async fn containers_that_arent_fctls_are_left_to_their_owner() -> Result<()> {
        let (theirs, fine) = ("stuck-e1-dev", "fctl-ses-stuck-e2");
        let apple = StuckApple::new(&[theirs, fine], &[theirs])?;
        let driver = apple.driver();
        apple.held_by(theirs)?;
        let r = driver.exec(&sandbox(fine), "true").await;
        assert!(timed_out(&r), "{}", error_of(r));
        assert!(apple.runs(theirs)?);
        assert!(!driver.stopped_as_stuck(theirs));
        assert!(!driver.stopped_as_stuck(fine));
        // `fctl host doctor` names it, with what runs its VM.
        let pid = apple.helper(theirs)?;
        assert_eq!(
            driver.not_answering(Duration::from_secs(1)).await?,
            [(theirs.to_owned(), vec![pid])]
        );
        // The driver isn't ready meanwhile, and says why…
        let probed = driver.probe().await;
        assert!(!probed.available);
        assert_eq!(
            probed.detail.unwrap_or_default(),
            format!(
                "{theirs}'s VM does not answer, which holds up every sandbox of Apple's `container`; it isn't one of fctl's, so the host leaves it to you: `kill -9 {pid}` stops it"
            )
        );
        // …until its owner stops it, as it says.
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGKILL,
        )?;
        let until = Instant::now() + Duration::from_secs(10);
        while apple.runs(theirs)? && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let probed = driver.probe().await;
        assert!(probed.available, "{:?}", probed.detail);
        assert_eq!(probed.detail.as_deref(), Some("ready"));
        Ok(())
    }

    /// The images fresh sandboxes may start from.
    const IMAGES: [&str; 1] = [VERSION_IMAGE];

    /// Something that answers on this machine, as GitHub would: where the
    /// host asks sandboxes to reach, in these tests.
    fn github() -> Result<(std::net::TcpListener, String)> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let at = listener.local_addr()?.to_string();
        Ok((listener, at))
    }

    /// Readies the network of the sandbox `name` with `driver`, as its
    /// session starts on `apple`: what it said in the session's log.
    async fn readied(
        apple: &StuckApple,
        driver: &ContainerDriver,
        name: &str,
    ) -> Result<Vec<String>> {
        let lines = Mutex::new(Vec::new());
        let log = |line: String| {
            lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line)
        };
        let images = IMAGES.map(str::to_owned);
        driver
            .ready_network(&sandbox(name), &apple.agent()?, &images, &log)
            .await?;
        Ok(lines.into_inner().unwrap_or_else(PoisonError::into_inner))
    }

    /// What the host's look by itself finds, on `apple`.
    async fn network_down(apple: &StuckApple, driver: &ContainerDriver) -> Result<Option<String>> {
        Ok(driver
            .network_down(Some(&apple.agent()?), &IMAGES.map(str::to_owned))
            .await)
    }

    fn count(calls: &[String], start: &str) -> usize {
        calls.iter().filter(|c| c.starts_with(start)).count()
    }

    #[tokio::test]
    async fn sandboxes_that_reach_the_network_start_as_ever() -> Result<()> {
        let (_github, at) = github()?;
        let ours = "fctl-ses-net-a1";
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        assert!(readied(&apple, &driver, ours).await?.is_empty());
        // fctl-agent in the sandbox says so, and nothing else runs.
        let calls = apple.calls()?;
        assert_eq!(
            calls.last().map(String::as_str),
            Some(format!("exec {ours} {AGENT_PATH} reach {at} --within 10").as_str())
        );
        assert_eq!(count(&calls, "run "), 0);

        // One whose fctl-agent knows no `reach` says nothing: it starts as
        // it did before hosts asked.
        apple.old_agents()?;
        apple.lose_network()?;
        assert!(readied(&apple, &driver, ours).await?.is_empty());
        let calls = apple.calls()?;
        assert_eq!(count(&calls, "run "), 0);
        assert_eq!(count(&calls, "system stop"), 0);
        Ok(())
    }

    #[tokio::test]
    async fn sandboxes_whose_agent_runs_as_their_user_are_asked_too() -> Result<()> {
        let (_github, at) = github()?;
        let ours = "fctl-ses-net-a2";
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple
            .networked(&at, Duration::ZERO, network::RESTART_EVERY)
            .agent_as_root(false);
        assert!(readied(&apple, &driver, ours).await?.is_empty());
        let asked = apple.calls()?.into_iter().find(|c| c.contains(" reach "));
        assert!(
            asked
                .as_deref()
                .is_some_and(|c| c.starts_with(&format!("exec {ours} sh -c a=\"{USER_AGENT}\""))),
            "{asked:?}"
        );
        // And when they don't reach it, the host finds out.
        apple.lose_network()?;
        apple.mends_on_restart()?;
        assert_eq!(readied(&apple, &driver, ours).await?.len(), 2);
        assert_eq!(count(&apple.calls()?, "system stop"), 1);
        Ok(())
    }

    #[tokio::test]
    async fn the_host_restarts_apples_container_when_its_sandboxes_lose_the_network() -> Result<()>
    {
        let (_github, at) = github()?;
        let (ours, other, theirs) = ("fctl-ses-net-b1", "fctl-ses-net-b2", "net-b3-dev");
        let apple = StuckApple::new(&[ours, other, theirs], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.lose_network()?;
        apple.mends_on_restart()?;
        assert_eq!(
            readied(&apple, &driver, ours).await?,
            [
                format!(
                    "{}.",
                    network::restarting_line(&at, "github.com didn't resolve: Try again")
                ),
                format!("{}.", network::restarted_line(&at)),
            ]
        );
        // Two fresh sandboxes didn't reach it either, while this Mac did:
        // the host restarted Apple's `container`, and started again what
        // ran, its own sandboxes and any other.
        let calls = apple.calls()?;
        let at_restart = calls
            .iter()
            .position(|c| c == "system stop")
            .context("no restart")?;
        assert_eq!(
            count(&calls[..at_restart], "run --rm --name fctl-reach-"),
            2
        );
        let mut started: Vec<&str> = calls[at_restart..]
            .iter()
            .filter_map(|c| c.strip_prefix("start "))
            .collect();
        started.sort_unstable();
        assert_eq!(started, [ours, other, theirs]);
        assert_eq!(
            calls[at_restart + 1],
            "system start --disable-kernel-install"
        );
        for name in [ours, other, theirs] {
            assert!(apple.runs(name)?, "{name} doesn't run");
        }
        // A fresh sandbox said it reaches the network again: the driver is
        // ready.
        assert_eq!(
            count(&calls[at_restart..], "run --rm --name fctl-reach-"),
            1
        );
        assert_eq!(network_down(&apple, &driver).await?, None);

        // Fresh sandboxes mount a directory that holds the host's
        // fctl-agent alone, read-only.
        let fresh = calls
            .iter()
            .find(|c| c.starts_with("run --rm"))
            .context("no fresh sandbox")?;
        let dir = apple.reach_dir();
        assert!(
            fresh.contains(&format!(
                "--mount type=bind,source={},target={REACH_DIR},readonly --entrypoint {REACH_DIR}/fctl-agent "
            , dir.display())),
            "{fresh}"
        );
        let names: Vec<_> = std::fs::read_dir(&dir)?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<Result<_, _>>()?;
        assert_eq!(names, ["fctl-agent"]);
        Ok(())
    }

    #[tokio::test]
    async fn sandboxes_that_a_restart_doesnt_bring_back_wait_for_their_network() -> Result<()> {
        let (_github, at) = github()?;
        let ours = "fctl-ses-net-c1";
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.lose_network()?;
        let said = error_of(readied(&apple, &driver, ours).await);
        assert!(
            said.starts_with("its sandboxes don't reach 127.0.0.1, though this Mac does (github.com didn't resolve: Try again), and restarting Apple's `container` just now didn't bring their network back."),
            "{said}"
        );
        // After the restart, it asked two fresh sandboxes, a moment apart.
        let calls = apple.calls()?;
        let at_restart = calls
            .iter()
            .position(|c| c == "system stop")
            .context("no restart")?;
        assert_eq!(
            count(&calls[at_restart..], "run --rm --name fctl-reach-"),
            2
        );
        // The driver isn't ready meanwhile, saying why.
        let down = network_down(&apple, &driver).await?.unwrap_or_default();
        assert!(down.contains("didn't bring their network back"), "{down}");
        // A session that starts meanwhile waits too, and doesn't restart
        // Apple's `container` again so soon.
        assert!(readied(&apple, &driver, ours).await.is_err());
        assert_eq!(count(&apple.calls()?, "system stop"), 1);

        // The network comes back: the host's next look finds it.
        apple.mend_network()?;
        assert_eq!(network_down(&apple, &driver).await?, None);
        assert!(readied(&apple, &driver, ours).await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_restart_that_fails_still_starts_again_what_ran() -> Result<()> {
        let (_github, at) = github()?;
        let (ours, theirs) = ("fctl-ses-net-g1", "net-g2-dev");

        // `system stop` fails: the host starts it all the same, and what
        // ran runs.
        let apple = StuckApple::new(&[ours, theirs], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.lose_network()?;
        apple.fail_stops()?;
        let said = error_of(readied(&apple, &driver, ours).await);
        assert!(
            said.contains(
                "and restarting Apple's `container` failed (stopping Apple's `container`: "
            ),
            "{said}"
        );
        let calls = apple.calls()?;
        assert!(calls.contains(&"system start --disable-kernel-install".to_owned()));
        assert!(apple.runs(ours)? && apple.runs(theirs)?);
        // The next session doesn't try again so soon either.
        let said = error_of(readied(&apple, &driver, ours).await);
        assert!(said.contains("didn't bring their network back"), "{said}");
        assert_eq!(count(&apple.calls()?, "system stop"), 1);

        // `system start` fails: what ran is stopped, and starts once Apple's
        // `container` answers again.
        let apple = StuckApple::new(&[ours, theirs], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.lose_network()?;
        apple.fail_starts()?;
        let said = error_of(readied(&apple, &driver, ours).await);
        assert!(
            said.contains("starting Apple's `container` again: "),
            "{said}"
        );
        assert!(!apple.runs(ours)? && !apple.runs(theirs)?);
        assert!(network_down(&apple, &driver).await?.is_some());
        assert!(!apple.runs(ours)?);
        apple.serve_again()?;
        let _ = network_down(&apple, &driver).await?;
        assert!(apple.runs(ours)? && apple.runs(theirs)?);
        Ok(())
    }

    #[tokio::test]
    async fn a_session_whose_sandbox_a_restart_left_stopped_waits() -> Result<()> {
        let (_github, at) = github()?;
        let ours = "fctl-ses-net-k1";
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.lose_network()?;
        apple.mends_on_restart()?;
        apple.refuse_starts()?;
        // The restart brought the network back, but didn't start the
        // session's sandbox again: the session waits rather than fail.
        let e = readied(&apple, &driver, ours)
            .await
            .err()
            .context("the session went on")?;
        let down = e.downcast_ref::<network::Down>().context("not a wait")?;
        assert!(
            down.0.starts_with(&format!(
                "{ours} didn't start again after the host restarted Apple's `container`"
            )),
            "{}",
            down.0
        );
        assert!(!apple.runs(ours)?);
        // The session, going back to the queue, stops it: the host's next
        // look leaves it so, as another runner may start the session.
        driver.stop(&sandbox(ours)).await?;
        apple.accept_starts()?;
        assert_eq!(network_down(&apple, &driver).await?, None);
        assert!(!apple.runs(ours)?);

        // A sandbox whose session waits for it, and that nothing stopped,
        // the host's next look starts.
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.lose_network()?;
        apple.mends_on_restart()?;
        apple.refuse_starts()?;
        assert!(readied(&apple, &driver, ours).await.is_err());
        apple.accept_starts()?;
        assert_eq!(network_down(&apple, &driver).await?, None);
        assert!(apple.runs(ours)?);
        assert!(readied(&apple, &driver, ours).await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_restart_finishes_when_what_asked_for_it_goes() -> Result<()> {
        let (_github, at) = github()?;
        let ours = "fctl-ses-net-h1";
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.slow_stops()?;
        // The session stops as the host restarts Apple's `container` for it.
        let asked = tokio::time::timeout(Duration::from_millis(300), driver.restart()).await;
        assert!(asked.is_err(), "the restart ended too soon");
        let until = Instant::now() + Duration::from_secs(10);
        while !apple.runs(ours)? || !apple.calls()?.contains(&format!("start {ours}")) {
            anyhow::ensure!(Instant::now() < until, "{ours} wasn't started again");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_sandbox_that_keeps_itself_off_the_network_is_left_as_it_is() -> Result<()> {
        let (_github, at) = github()?;
        let ours = "fctl-ses-net-d1";
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.keep_off(ours)?;
        assert_eq!(
            readied(&apple, &driver, ours).await?,
            [format!(
                "{}.",
                network::own_doing_line(&at, "github.com didn't resolve: Try again")
            )]
        );
        let calls = apple.calls()?;
        assert_eq!(count(&calls, "run --rm --name fctl-reach-"), 1);
        assert_eq!(count(&calls, "system stop"), 0);
        // While it runs, the host's looks leave it out, rather than start a
        // fresh sandbox each time.
        assert_eq!(network_down(&apple, &driver).await?, None);
        assert_eq!(
            apple.calls()?.len(),
            calls.len() + 1,
            "{:?}",
            apple.calls()?
        );

        // One found so as it runs is left out likewise.
        let other = "fctl-ses-net-d2";
        let apple = StuckApple::new(&[other], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.keep_off(other)?;
        assert_eq!(network_down(&apple, &driver).await?, None);
        assert_eq!(network_down(&apple, &driver).await?, None);
        let calls = apple.calls()?;
        assert_eq!(count(&calls, &format!("exec {other} ")), 1);
        assert_eq!(count(&calls, "run --rm --name fctl-reach-"), 1);
        assert_eq!(count(&calls, "system stop"), 0);
        Ok(())
    }

    #[tokio::test]
    async fn nothing_restarts_while_the_mac_itself_is_off_the_network() -> Result<()> {
        // Nothing answers there.
        let (github, at) = github()?;
        drop(github);
        let ours = "fctl-ses-net-e1";
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.lose_network()?;
        let said = readied(&apple, &driver, ours).await?;
        assert!(
            said.len() == 1 && said[0].starts_with("Neither this sandbox nor its runner reaches 127.0.0.1 (connecting to 127.0.0.1 failed"),
            "{said:?}"
        );
        // It started no fresh sandbox, and doesn't look again for a while:
        // not as sessions start, nor by itself.
        let calls = apple.calls()?;
        assert_eq!(count(&calls, "run "), 0);
        assert_eq!(count(&calls, "system stop"), 0);
        assert!(readied(&apple, &driver, ours).await?.is_empty());
        assert_eq!(network_down(&apple, &driver).await?, None);
        assert_eq!(apple.calls()?.len(), calls.len());
        Ok(())
    }

    #[tokio::test]
    async fn running_sandboxes_that_lose_the_network_get_it_back() -> Result<()> {
        let (_github, at) = github()?;
        let ours = "fctl-ses-net-f1";
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        // While they reach it, the host asks one of them, and nothing else.
        assert_eq!(network_down(&apple, &driver).await?, None);
        assert_eq!(count(&apple.calls()?, "run "), 0);
        // Then they lose it.
        apple.lose_network()?;
        apple.mends_on_restart()?;
        assert_eq!(network_down(&apple, &driver).await?, None);
        let calls = apple.calls()?;
        assert_eq!(count(&calls, "system stop"), 1);
        assert!(apple.runs(ours)?);
        // It looks once a minute.
        let driver = apple.networked(&at, network::LOOK_EVERY, network::RESTART_EVERY);
        assert_eq!(network_down(&apple, &driver).await?, None);
        let looked = apple.calls()?.len();
        assert_eq!(network_down(&apple, &driver).await?, None);
        assert_eq!(apple.calls()?.len(), looked);

        // Without a session's sandbox running, there is nothing to look at.
        let apple = StuckApple::new(&["net-f2-dev"], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.lose_network()?;
        assert_eq!(network_down(&apple, &driver).await?, None);
        assert_eq!(count(&apple.calls()?, "run "), 0);
        assert_eq!(count(&apple.calls()?, "exec "), 0);
        Ok(())
    }

    #[tokio::test]
    async fn fresh_sandboxes_that_fail_go() -> Result<()> {
        let (_github, at) = github()?;
        let ours = "fctl-ses-net-i1";
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        apple.lose_network()?;
        apple.fail_fresh()?;
        // No fresh sandbox can tell: the session starts as it is.
        assert!(readied(&apple, &driver, ours).await?.is_empty());
        let calls = apple.calls()?;
        let fresh = calls
            .iter()
            .find_map(|c| {
                c.strip_prefix("run --rm --name ")
                    .and_then(|r| r.split(' ').next())
            })
            .context("no fresh sandbox")?;
        assert!(
            calls.contains(&format!("delete --force {fresh}")),
            "{calls:?}"
        );
        assert_eq!(count(&calls, "system stop"), 0);
        Ok(())
    }

    #[tokio::test]
    async fn doctor_hears_why_no_fresh_sandbox_can_tell() -> Result<()> {
        let (_github, at) = github()?;
        let apple = StuckApple::new(&[], &[])?;
        let driver = apple.networked(&at, Duration::ZERO, network::RESTART_EVERY);
        let images = IMAGES.map(str::to_owned);
        let agent = apple.agent()?;
        assert_eq!(
            driver.fresh_reaches(Some(&agent), &images).await,
            Some(Ok(Reach::Reached))
        );
        assert_eq!(
            driver.fresh_reaches(None, &images).await,
            Some(Err(
                "there is no fctl-agent for sandboxes on this Mac yet".into()
            ))
        );
        apple.no_images()?;
        assert_eq!(
            driver.fresh_reaches(Some(&agent), &images).await,
            Some(Err(format!("{VERSION_IMAGE} isn't here")))
        );
        apple.images_back()?;
        apple.fail_fresh()?;
        let said = driver.fresh_reaches(Some(&agent), &images).await;
        assert!(
            matches!(&said, Some(Err(why)) if why.ends_with("Error: failed to bootstrap container")),
            "{said:?}"
        );
        // Docker's sandboxes don't lose the network so.
        let docker = ContainerDriver::with_bin(Flavor::Docker, "docker".into());
        assert_eq!(docker.fresh_reaches(Some(&agent), &images).await, None);
        Ok(())
    }

    #[tokio::test]
    async fn sandboxes_start_again_once_no_fresh_one_can_tell_for_a_while() -> Result<()> {
        let (_github, at) = github()?;
        let ours = "fctl-ses-net-j1";
        let apple = StuckApple::new(&[ours], &[])?;
        let driver = apple
            .networked(&at, Duration::ZERO, network::RESTART_EVERY)
            .holding_down(Duration::from_secs(3600));
        apple.lose_network()?;
        assert!(readied(&apple, &driver, ours).await.is_err());
        // Its images go: no fresh sandbox can tell any more.
        apple.no_images()?;
        assert!(network_down(&apple, &driver).await?.is_some());
        // Once that has gone on for a while, sessions start, and look
        // themselves.
        apple.images_back()?;
        let driver = apple
            .networked(&at, Duration::ZERO, network::RESTART_EVERY)
            .holding_down(Duration::ZERO);
        assert!(readied(&apple, &driver, ours).await.is_err());
        apple.no_images()?;
        assert_eq!(network_down(&apple, &driver).await?, None);
        Ok(())
    }

    /// Every process, as the host lists them to find VMs' helpers.
    fn ps() -> Result<String> {
        let out = std::process::Command::new("ps")
            .args(["-A", "-ww", "-o", "pid=", "-o", "command="])
            .output()?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}
