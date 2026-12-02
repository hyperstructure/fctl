//! Host configuration: `host.toml` in the fctl config directory.
//!
//! ```toml
//! server = "https://app.fctl.sh"
//! name = "studio-mac"
//! driver = "auto"          # apple | docker | firecracker | lambda | lima | process | auto
//! capacity = 4
//! image = "ghcr.io/acme/agent:1"  # unset: the published image of this version
//! cpus = 4                 # per sandbox, when its project sets none
//! memory_mb = 8192         # per sandbox, when its project sets none
//! max_cpus = 8             # per sandbox (default: what the machine has)
//! max_memory_mb = 16384    # per sandbox (default: what the machine has)
//! # Images projects may choose (unset: any): references, or prefixes in /*.
//! allowed_images = ["ghcr.io/hyperstructure/sandbox", "ghcr.io/acme/*"]
//! # Repositories whose Dockerfile or devcontainer.json it builds (unset: none).
//! allowed_builds = ["acme/*"]
//! build_timeout_minutes = 60
//! max_build_mb = 20480     # the largest image a build may make
//! keep_stopped_hours = 72  # then remove a stopped session's sandbox (0 keeps them)
//! min_free_disk_gb = 20    # below it, remove stopped sandboxes early (0: never)
//! max_cache_gb = 10        # past it, empty a project's package caches (0: keep none)
//! keep_caches_days = 14    # then remove the caches of a project with no session here (0 keeps them)
//! # Where `fctl host claude set-token` keeps your Claude token (unset: claude-token here).
//! claude_token_file = "/run/secrets/claude-token"
//! auto_update = true      # update fctl to the version the control plane runs
//! agent_as_root = true    # fctl-agent as root in sandboxes, out of the agent's reach
//! allow_cloud_metadata = false  # sandboxes reach the cloud's instance metadata service
//! # A machine of a pool that grows and shrinks: once its runner has run nothing
//! # for this long, it drains, runs retire_command, and leaves (0: never).
//! retire_idle_minutes = 20
//! retire_command = "systemctl poweroff"
//!
//! [kubernetes]             # a host in a Kubernetes pod
//! pod_deletion_cost = true # keep the pod's deletion cost at its number of sessions
//!
//! [snapshots]              # sessions' snapshots in a bucket of the organization's own
//! url = "s3://acme-fctl/sessions"
//! region = "eu-north-1"    # unset: AWS_REGION, the machine's own on EC2, else us-east-1
//!
//! [lambda]                 # the lambda driver: sessions in AWS Lambda MicroVMs
//! region = "us-east-1"     # unset: the image's, AWS_REGION, the machine's own on EC2
//! role_arn = "arn:aws:iam::123456789012:role/fctl-microvms"  # assume it (unset: the machine's keys)
//!
//! [firecracker]            # the firecracker driver
//! firecracker = "/usr/local/bin/firecracker"  # unset: the release fctl pins, downloaded
//! kernel = "/var/lib/fctl/vmlinux"            # a file, or an image with /vmlinux (unset: the published one)
//! disk_gb = 64             # each sandbox's own disk, which takes only what it holds
//! jailer = true            # as root: each VM as a user of its own, in a chroot and a cgroup
//! snapshots = true         # a stopped sandbox keeps its VM's memory, and resumes as it was
//! ```
//!
//! The runner token lives next to it in `host-token`, and the Claude token
//! the host keeps for its runner's owner, if any, in `claude-token` (both
//! mode 0600).

use anyhow::{Context, Result};
use fctl_proto::runner::{SandboxLimits, SandboxSize};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where the default sandbox image is published, by the Image workflow of
/// https://github.com/hyperstructure/sandbox: a tag for every release.
pub const IMAGE_REPOSITORY: &str = "ghcr.io/hyperstructure/sandbox";

/// The published sandbox image of this version of fctl.
pub fn default_image() -> String {
    format!("{IMAGE_REPOSITORY}:{}", crate::agentbin::VERSION)
}

/// Whether an image setting, the host's or a project's, means the host's
/// default: empty, or the name the default had before it was published.
pub fn means_default_image(image: &str) -> bool {
    fctl_domain::image::means_default(image)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct HostConfig {
    /// The instance URL, e.g. `https://app.fctl.sh`.
    pub server: String,
    /// Display name of this runner.
    pub name: String,
    pub driver: String,
    /// Maximum concurrent sessions.
    pub capacity: u32,
    /// Sandbox image for sessions whose project sets none. Unset: the
    /// published image of this host's version ([`default_image`]).
    pub image: Option<String>,
    /// CPUs and memory (MiB) for sandboxes whose project sets none.
    pub cpus: u32,
    pub memory_mb: u32,
    /// The most CPUs and memory (MiB) one sandbox may have. Unset: all that
    /// the machine has, or the Docker VM with Docker on macOS.
    pub max_cpus: Option<u32>,
    pub max_memory_mb: Option<u32>,
    pub labels: Vec<String>,
    /// Where sandboxes and caches live (default: the platform data dir).
    pub data_dir: Option<PathBuf>,
    /// `claude` for the process driver.
    pub claude_bin: Option<String>,
    /// Extra arguments for `claude` (for tests: point at fake-claude).
    pub claude_args: Vec<String>,
    /// A Linux fctl-agent binary to put into sandboxes (default: found or downloaded).
    pub agent_bin: Option<PathBuf>,
    /// Where releases are downloaded from.
    pub download_base: String,
    /// The GitHub API, which builds read repositories from (for tests).
    #[serde(skip_serializing_if = "is_github")]
    pub github_api: String,
    /// Push new commits after each turn.
    pub push_on_commit: bool,
    /// Keep a stopped session's sandbox (to resume it) for this many hours.
    pub keep_stopped_hours: u32,
    /// The free disk (GiB) to keep where sandboxes are. Below it, the host
    /// empties package caches and removes stopped sandboxes before
    /// `keep_stopped_hours`, and takes no new sessions until it is above it
    /// again. 0 keeps none.
    pub min_free_disk_gb: u32,
    /// The most disk (GiB) the package caches of one project may take, for
    /// projects that share them between their sessions: past it, the host
    /// empties them once none of the project's sessions runs here. 0 keeps
    /// no caches.
    pub max_cache_gb: u32,
    /// Days a project's package caches stay after its last session here
    /// started. 0 keeps them.
    pub keep_caches_days: u32,
    /// The images this host runs for projects that choose their own,
    /// besides its own `image`: references (`ghcr.io/acme/agent:1`, pinned
    /// with `@sha256:…` or not, or without a tag for any), or prefixes that
    /// end in `/*` (`ghcr.io/acme/*`). Unset: any image.
    pub allowed_images: Option<Vec<String>>,
    /// The repositories (`owner/name`, or `owner/*` for an account's) whose
    /// Dockerfile or devcontainer.json this host builds sandbox images from,
    /// for projects that build theirs. Unset: none.
    pub allowed_builds: Option<Vec<String>>,
    /// Minutes one image build may take.
    pub build_timeout_minutes: u32,
    /// The largest image a build may make, in MiB.
    pub max_build_mb: u32,
    /// Where the Claude token the host keeps for its runner's owner is
    /// ([`crate::claude_token`]). Unset: `claude-token` next to this file.
    pub claude_token_file: Option<PathBuf>,
    /// Update fctl, and so the agents and the default sandbox image, to
    /// the version the control plane runs, once it is newer than this
    /// host's ([`crate::update`]).
    pub auto_update: bool,
    /// Run fctl-agent as root in container and VM sandboxes, where the
    /// agent's commands, which run as the sandbox's user, can't stop it.
    /// Off: as the sandbox's user, as hosts did before, for owners who want
    /// nothing to run as root in their sandboxes: the host then runs
    /// nothing as root in Docker, Apple container and Lima sandboxes, but a
    /// `kill` that matches fctl-agent by accident cuts the agent's turn
    /// short. Firecracker's VMs boot with fctl-agent as their init, as root,
    /// either way, and sandboxes that already ran it as root keep doing so.
    /// The process driver runs it as the host's user.
    pub agent_as_root: bool,
    /// Let sandboxes reach the cloud's instance metadata service
    /// (`169.254.169.254` and the others in [`fctl_domain::metadata`]),
    /// which hands out the machine's own credentials and its user data.
    /// Off: Docker sandboxes get routes that make those addresses
    /// unreachable, which they can't take out, and no raw sockets to send
    /// around them; Firecracker VMs' frames to them are dropped on the host.
    /// Apple container and Lima VMs, and the process driver, aren't kept
    /// off them either way.
    pub allow_cloud_metadata: bool,
    /// Minutes the runner runs nothing before this machine retires: it
    /// drains, runs `retire_command`, which takes the machine away (an
    /// autoscaling group's terminate call, `systemctl poweroff`), and
    /// once that worked leaves its workspace ([`crate::retire`]). 0, the
    /// default, never: for machines in a pool that grows and shrinks.
    pub retire_idle_minutes: u32,
    /// What retires this machine, run with `sh -c` as the host's user.
    /// Unset with `retire_idle_minutes`: the host drains, leaves and
    /// stops, and whatever runs it takes the machine away.
    pub retire_command: Option<String>,
    /// For a host that runs in a Kubernetes pod.
    #[serde(skip_serializing_if = "KubernetesConfig::is_default")]
    pub kubernetes: KubernetesConfig,
    /// The `firecracker` driver's settings.
    #[serde(skip_serializing_if = "FirecrackerConfig::is_default")]
    pub firecracker: FirecrackerConfig,
    /// Where it keeps its sessions' snapshots, when in a bucket of the
    /// organization's own rather than the control plane.
    #[serde(skip_serializing_if = "SnapshotsConfig::is_default")]
    pub snapshots: SnapshotsConfig,
    /// The `lambda` driver's: how the host reaches AWS. What its microVMs
    /// are comes from the control plane, where the runner's settings are.
    #[serde(skip_serializing_if = "LambdaConfig::is_default")]
    pub lambda: LambdaConfig,
}

/// How a host of the `lambda` driver reaches AWS Lambda MicroVMs:
/// `[lambda]` in `host.toml` (`crate::driver::lambda`). The image, the
/// roles, the size and the rest are the runner's settings, which its
/// managers keep in the control plane.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LambdaConfig {
    /// The region its microVMs run in. Unset: the image's, where its
    /// settings name one of the account's own; else `AWS_REGION`, the
    /// machine's own on EC2, or `us-east-1`.
    pub region: Option<String>,
    /// A role the machine's keys assume to manage microVMs: one of
    /// another account's, say. Unset: the machine's own keys (the `AWS_*`
    /// variables, a web identity or a container's credentials on EKS and
    /// ECS, the instance's role on EC2).
    pub role_arn: Option<String>,
    /// What the role's trust policy asks for (`sts:ExternalId`).
    pub external_id: Option<String>,
    /// Lambda's API somewhere else: the dev stack's stand-in
    /// (`http://127.0.0.1:8792`). Unset: AWS's.
    pub endpoint: Option<String>,
}

impl LambdaConfig {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// A bucket of the organization's own that the host keeps its sessions'
/// snapshots in: `[snapshots]` in `host.toml` (`crate::s3`). Unset, they
/// go to the control plane.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapshotsConfig {
    /// `s3://bucket/prefix`: the host keeps its sessions' snapshots there,
    /// and the control plane only where each is.
    pub url: Option<String>,
    /// An S3-compatible service's endpoint (Cloudflare R2's, Google Cloud
    /// Storage's `https://storage.googleapis.com`, a MinIO's). Unset: AWS S3.
    pub endpoint: Option<String>,
    /// The bucket's region. Unset: `AWS_REGION`, the machine's own on EC2,
    /// else `us-east-1`.
    pub region: Option<String>,
    /// Keys of its own, for a service without roles: the access key's id,
    /// and a file that holds its secret. Unset: the machine's (the
    /// `AWS_*` variables, a web identity or a container's credentials on
    /// EKS and ECS, the instance's role on EC2).
    pub access_key_id: Option<String>,
    pub secret_access_key_file: Option<PathBuf>,
    /// The largest snapshot it keeps there, in MiB: 2048 unless set.
    pub max_mb: Option<u32>,
}

impl SnapshotsConfig {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// A host in a Kubernetes pod: `[kubernetes]` in `host.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KubernetesConfig {
    /// Keep the pod's `controller.kubernetes.io/pod-deletion-cost` at the
    /// number of sessions it runs, so that a Deployment that scales down
    /// removes the pods that run none first ([`crate::kube`]). Its
    /// service account needs to patch its pod. Outside a pod, nothing.
    pub pod_deletion_cost: bool,
}

impl Default for KubernetesConfig {
    fn default() -> Self {
        Self {
            pod_deletion_cost: true,
        }
    }
}

impl KubernetesConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The `firecracker` driver's settings: `[firecracker]` in `host.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FirecrackerConfig {
    /// Firecracker's binary. Unset: the release fctl pins, which the host
    /// downloads.
    pub firecracker: Option<PathBuf>,
    /// The kernel the VMs boot: a file, or an image whose `/vmlinux` it is.
    /// Unset: the one hyperstructure/sandbox publishes.
    pub kernel: Option<String>,
    /// `passt`, which gives the VMs their network. Unset: the one on the
    /// PATH.
    pub passt: Option<PathBuf>,
    /// The disk each sandbox gets, in GiB: a sparse file, which takes only
    /// what the session writes.
    pub disk_gb: u32,
    /// Whether a host that runs as root runs each VM through Firecracker's
    /// jailer: as a user of its own, in a chroot with only its files, and
    /// in a cgroup of its own. A host that doesn't run as root can't.
    pub jailer: bool,
    /// Whether stopping a sandbox saves its VM's state, its memory with the
    /// programs in it, so that it resumes where it was rather than boot
    /// again: it takes as much disk as the memory the VM uses, until the
    /// sandbox starts again, goes, or the disk runs low.
    pub snapshots: bool,
}

impl Default for FirecrackerConfig {
    fn default() -> Self {
        Self {
            firecracker: None,
            kernel: None,
            passt: None,
            disk_gb: 64,
            jailer: true,
            snapshots: true,
        }
    }
}

impl FirecrackerConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            server: String::new(),
            name: hostname(),
            driver: "auto".into(),
            capacity: 4,
            image: None,
            cpus: 4,
            memory_mb: 8192,
            max_cpus: None,
            max_memory_mb: None,
            labels: vec![],
            data_dir: None,
            claude_bin: None,
            claude_args: vec![],
            agent_bin: None,
            download_base: "https://fctl.sh/releases".into(),
            github_api: GITHUB_API.into(),
            push_on_commit: true,
            keep_stopped_hours: 72,
            min_free_disk_gb: 20,
            max_cache_gb: 10,
            keep_caches_days: 14,
            allowed_images: None,
            allowed_builds: None,
            build_timeout_minutes: 60,
            max_build_mb: 20 * 1024,
            claude_token_file: None,
            auto_update: true,
            agent_as_root: true,
            allow_cloud_metadata: false,
            retire_idle_minutes: 0,
            retire_command: None,
            kubernetes: KubernetesConfig::default(),
            firecracker: FirecrackerConfig::default(),
            snapshots: SnapshotsConfig::default(),
            lambda: LambdaConfig::default(),
        }
    }
}

const GITHUB_API: &str = "https://api.github.com";

fn is_github(url: &String) -> bool {
    url == GITHUB_API
}

pub fn hostname() -> String {
    std::env::var("FCTL_HOSTNAME")
        .ok()
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        })
        .filter(|h| !h.is_empty())
        .map(|h| h.trim_end_matches(".local").to_owned())
        .unwrap_or_else(|| "host".into())
}

/// What commands that need the host's configuration say on a machine
/// without one.
pub const NOT_A_RUNNER: &str = "This machine isn't a runner yet: `fctl host install` makes it one";

/// `~/.config/fctl` (or `$FCTL_CONFIG_DIR`).
pub fn config_dir() -> PathBuf {
    config_dir_of(|name| std::env::var_os(name))
}

/// The configuration directory of a process whose environment variables
/// `var` reads, as [`config_dir`] finds this one's.
pub fn config_dir_of(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    if let Some(d) = var("FCTL_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    let home = var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    match var("XDG_CONFIG_HOME") {
        Some(x) => PathBuf::from(x).join("fctl"),
        None => home.join(".config/fctl"),
    }
}

/// Default data directory for sandboxes and caches.
pub fn default_data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FCTL_DATA_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/fctl/host")
    } else {
        match std::env::var_os("XDG_DATA_HOME") {
            Some(x) => PathBuf::from(x).join("fctl/host"),
            None => home.join(".local/share/fctl/host"),
        }
    }
}

impl HostConfig {
    pub fn path() -> PathBuf {
        config_dir().join("host.toml")
    }

    pub fn token_path() -> PathBuf {
        config_dir().join("host-token")
    }

    /// Where the Claude token the host keeps for its runner's owner is
    /// ([`crate::claude_token`]): `claude_token_file`, else `claude-token`
    /// next to `host.toml`.
    pub fn claude_token(&self) -> PathBuf {
        self.claude_token_file
            .clone()
            .unwrap_or_else(|| config_dir().join("claude-token"))
    }

    pub fn load() -> Result<Self> {
        Self::load_from(&Self::path())
    }

    fn load_from(path: &Path) -> Result<Self> {
        let text = read(path, NOT_A_RUNNER)?;
        Self::from_toml(&text).with_context(|| format!("parsing {}", path.display()))
    }

    fn from_toml(text: &str) -> Result<Self> {
        let mut cfg: Self = toml::from_str(text)?;
        cfg.image = cfg.image.filter(|i| !means_default_image(i));
        // An empty command takes nothing away: as none, the host leaves
        // and stops, rather than wait for a machine that stays.
        cfg.retire_command = cfg
            .retire_command
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty());
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Sets `auto_update` in `host.toml`, and leaves the rest of the file
    /// as it is, comments too.
    pub fn save_auto_update(on: bool) -> Result<()> {
        let path = Self::path();
        let text = read(&path, NOT_A_RUNNER)?;
        let text = with_key(&text, "auto_update", &on.to_string());
        let saved =
            Self::from_toml(&text).with_context(|| format!("parsing {}", path.display()))?;
        anyhow::ensure!(
            saved.auto_update == on,
            "couldn't set auto_update in {}",
            path.display()
        );
        std::fs::write(&path, text)?;
        Ok(())
    }

    pub fn load_token() -> Result<String> {
        if let Ok(t) = std::env::var("FCTL_RUNNER_TOKEN") {
            return Ok(t);
        }
        let path = Self::token_path();
        let missing = format!(
            "No runner token at {}: run `fctl host install` again",
            path.display()
        );
        Ok(read(&path, &missing)?.trim().to_owned())
    }

    pub fn save_token(token: &str) -> Result<()> {
        let path = Self::token_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_private(&path, token)
    }

    /// Deletes the runner token, once the runner it was for is gone.
    pub fn remove_token() -> Result<()> {
        match std::fs::remove_file(Self::token_path()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.data_dir.clone().unwrap_or_else(default_data_dir)
    }

    /// How long the runner runs nothing before this machine retires, or
    /// `None` when it never does (`retire_idle_minutes`).
    pub fn retire_after(&self) -> Option<std::time::Duration> {
        (self.retire_idle_minutes > 0)
            .then(|| std::time::Duration::from_secs(u64::from(self.retire_idle_minutes) * 60))
    }

    /// `min_free_disk_gb` in MiB, or `None` when the host keeps none.
    pub fn min_free_disk_mb(&self) -> Option<u64> {
        (self.min_free_disk_gb > 0).then(|| u64::from(self.min_free_disk_gb) * 1024)
    }

    /// `max_cache_gb` in MiB, or `None` when the host keeps no package
    /// caches.
    pub fn max_cache_mb(&self) -> Option<u64> {
        (self.max_cache_gb > 0).then(|| u64::from(self.max_cache_gb) * 1024)
    }

    /// `keep_caches_days` in milliseconds, or `None` when the host keeps
    /// caches however long they go unused.
    pub fn keep_caches_ms(&self) -> Option<i64> {
        (self.keep_caches_days > 0).then(|| i64::from(self.keep_caches_days) * 86_400_000)
    }

    /// The sandbox image for sessions whose project sets none.
    pub fn image(&self) -> String {
        self.image.clone().unwrap_or_else(default_image)
    }

    /// What sandboxes use when [`image`](Self::image) can't be pulled: on
    /// the default image, the latest published one. A release's own image is
    /// published a few minutes after the release, and development builds may
    /// have a version with none.
    pub fn fallback_image(&self) -> Option<String> {
        self.image
            .is_none()
            .then(|| format!("{IMAGE_REPOSITORY}:latest"))
    }

    /// The images sessions whose project sets none start from:
    /// [`image`](Self::image), then [`fallback_image`](Self::fallback_image).
    pub fn own_images(&self) -> Vec<String> {
        std::iter::once(self.image())
            .chain(self.fallback_image())
            .collect()
    }

    /// The images and builds this host's sessions may start from. Builds
    /// need a driver that builds images (`driver_builds`).
    pub fn images(&self, driver_builds: bool) -> Images {
        Images {
            own: self.image(),
            allowed: self.allowed_images.clone(),
            builds: if driver_builds {
                self.allowed_builds.clone()
            } else {
                None
            },
        }
    }

    /// What is wrong with `allowed_images` and `allowed_builds`: entries
    /// that match nothing.
    pub fn image_problems(&self) -> Vec<String> {
        let images = self.allowed_images.iter().flatten();
        let builds = self.allowed_builds.iter().flatten();
        images
            .filter_map(|p| fctl_domain::image::check_image_pattern(p))
            .map(|e| format!("allowed_images: {e}"))
            .chain(
                builds
                    .filter_map(|p| fctl_domain::image::check_build_pattern(p))
                    .map(|e| format!("allowed_builds: {e}")),
            )
            .collect()
    }

    /// What this host gives each sandbox: the configured defaults and
    /// maximums, within `runtime`, what the sandboxes run on has (0: unknown).
    pub fn sandbox_limits(&self, runtime: SandboxSize) -> SandboxLimits {
        let within = |configured: Option<u32>, has: u32| match (configured, has) {
            (Some(c), 0) => c,
            (Some(c), has) => c.min(has),
            (None, 0) => u32::MAX,
            (None, has) => has,
        };
        let max = SandboxSize {
            cpus: within(self.max_cpus, runtime.cpus),
            memory_mb: within(self.max_memory_mb, runtime.memory_mb),
        };
        SandboxLimits {
            default: SandboxSize {
                cpus: self.cpus.max(1).min(max.cpus),
                memory_mb: self.memory_mb.max(512).min(max.memory_mb),
            },
            max,
        }
    }
}

/// `text`, a TOML file, with its top-level `key` set to `value`: its line
/// replaced, or a line added before the first table, or at the end.
fn with_key(text: &str, key: &str, value: &str) -> String {
    let line = format!("{key} = {value}");
    let mut out: Vec<&str> = Vec::new();
    let mut set = false;
    let mut top = true;
    for l in text.lines() {
        let t = l.trim_start();
        if t.starts_with('[') && top {
            top = false;
            if !set {
                out.push(&line);
                set = true;
            }
        } else if top && !set && t.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
            out.push(&line);
            set = true;
            continue;
        }
        out.push(l);
    }
    if !set {
        out.push(&line);
    }
    out.join("\n") + "\n"
}

/// The images a host's sessions may start from, as its hello says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Images {
    /// The image for sessions whose project sets none.
    pub own: String,
    /// `allowed_images`: `None` for any image.
    pub allowed: Option<Vec<String>>,
    /// `allowed_builds`, when the driver can build: `None` for none.
    pub builds: Option<Vec<String>>,
}

impl Images {
    pub fn policy(&self) -> fctl_domain::image::HostImages<'_> {
        fctl_domain::image::HostImages {
            own: Some(&self.own),
            allowed: self.allowed.as_deref(),
            builds: self.builds.as_deref(),
        }
    }
}

/// Reads a file the host keeps. When it isn't there, the error is `missing`
/// alone, which says what to do, without the system's "No such file or
/// directory".
fn read(path: &Path, missing: &str) -> Result<String> {
    std::fs::read_to_string(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow::anyhow!("{missing}")
        } else {
            anyhow::Error::new(e).context(format!("reading {}", path.display()))
        }
    })
}

/// Writes a secret (a token) that only its owner may read. The file is
/// made that way: written first and restricted after, it could be read in
/// between.
pub fn write_private(path: &Path, contents: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    // `mode` applies only to a file it creates.
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    std::io::Write::write_all(&mut file, contents.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fctl_agent_runs_as_root_unless_the_host_says_not() -> Result<()> {
        assert!(HostConfig::default().agent_as_root);
        assert!(HostConfig::from_toml("capacity = 2\n")?.agent_as_root);
        assert!(!HostConfig::from_toml("agent_as_root = false\n")?.agent_as_root);
        Ok(())
    }

    #[test]
    fn hosts_retire_only_when_told_to() -> Result<()> {
        assert_eq!(HostConfig::default().retire_after(), None);
        let cfg = HostConfig::from_toml(
            "retire_idle_minutes = 20\nretire_command = \"systemctl poweroff\"\n",
        )?;
        assert_eq!(
            cfg.retire_after(),
            Some(std::time::Duration::from_secs(20 * 60))
        );
        assert_eq!(cfg.retire_command.as_deref(), Some("systemctl poweroff"));
        // An empty one, written by hand, is none: the host leaves and
        // stops rather than wait for a machine that stays.
        for empty in ["\"\"", "\"   \""] {
            let cfg = HostConfig::from_toml(&format!("retire_command = {empty}\n"))?;
            assert_eq!(cfg.retire_command, None, "{empty}");
        }
        // A pod's deletion cost follows its sessions unless the host says not.
        assert!(cfg.kubernetes.pod_deletion_cost);
        let off = HostConfig::from_toml("[kubernetes]\npod_deletion_cost = false\n")?;
        assert!(!off.kubernetes.pod_deletion_cost);
        // What install writes leaves the defaults out.
        let text = toml::to_string_pretty(&HostConfig::default())?;
        assert!(!text.contains("[kubernetes]"), "{text}");
        Ok(())
    }

    #[test]
    fn sandboxes_are_kept_off_cloud_metadata_unless_the_host_says_not() -> Result<()> {
        assert!(!HostConfig::default().allow_cloud_metadata);
        assert!(!HostConfig::from_toml("capacity = 2\n")?.allow_cloud_metadata);
        assert!(HostConfig::from_toml("allow_cloud_metadata = true\n")?.allow_cloud_metadata);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_never_readable_by_others() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("fctl-private-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("host-token");
        // A leftover temporary file with looser permissions changes nothing.
        std::fs::write(path.with_extension("tmp"), "old")?;
        std::fs::set_permissions(
            path.with_extension("tmp"),
            std::fs::Permissions::from_mode(0o644),
        )?;
        write_private(&path, "fctl_rt_secret")?;
        let mode = std::fs::metadata(&path)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read_to_string(&path)?, "fctl_rt_secret");
        write_private(&path, "fctl_rt_new")?;
        assert_eq!(std::fs::read_to_string(&path)?, "fctl_rt_new");
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn a_machine_without_a_host_says_how_to_make_it_one() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("host.toml");
        // All of the error, as fctl prints it.
        let error = || {
            HostConfig::load_from(&path)
                .err()
                .map(|e| format!("{e:#}"))
                .unwrap_or_default()
        };
        assert_eq!(error(), NOT_A_RUNNER);
        // A host.toml that is there but can't be read, or parsed, says so.
        std::fs::create_dir(&path)?;
        let reading = format!("reading {}: ", path.display());
        assert!(error().starts_with(&reading), "{}", error());
        std::fs::remove_dir(&path)?;
        std::fs::write(&path, "capacity = \"four\"")?;
        let parsing = format!("parsing {}: ", path.display());
        assert!(error().starts_with(&parsing), "{}", error());
        std::fs::write(&path, "capacity = 2")?;
        assert_eq!(HostConfig::load_from(&path)?.capacity, 2);
        Ok(())
    }

    fn size(cpus: u32, memory_mb: u32) -> SandboxSize {
        SandboxSize { cpus, memory_mb }
    }

    #[test]
    fn hosts_on_the_default_image_follow_their_version() -> Result<()> {
        let published = format!(
            "ghcr.io/hyperstructure/sandbox:{}",
            crate::agentbin::VERSION
        );
        // Unset, empty, or the default's name from before it was published.
        for text in ["", "image = \"\"", "image = \"fctl-agent:latest\""] {
            let cfg = HostConfig::from_toml(text)?;
            assert_eq!(cfg.image, None, "{text}");
            assert_eq!(cfg.image(), published);
            assert_eq!(
                cfg.fallback_image().as_deref(),
                Some("ghcr.io/hyperstructure/sandbox:latest")
            );
        }
        let cfg = HostConfig::from_toml("image = \"ghcr.io/acme/agent:1\"")?;
        assert_eq!(cfg.image(), "ghcr.io/acme/agent:1");
        assert_eq!(cfg.fallback_image(), None);
        // host.toml leaves the default out, so the next version brings its own.
        let saved = toml::to_string_pretty(&HostConfig::default())?;
        assert!(!saved.lines().any(|l| l.starts_with("image")), "{saved}");
        Ok(())
    }

    #[test]
    fn hosts_say_which_images_they_run_and_build() -> Result<()> {
        let cfg = HostConfig::from_toml(
            "allowed_images = [\"ghcr.io/acme/*\", \"ghcr.io/acme*\"]\nallowed_builds = [\"acme/*\", \"acme\"]",
        )?;
        let images = cfg.images(true);
        assert_eq!(images.own, default_image());
        assert!(images.policy().runs("ghcr.io/acme/agent:1"));
        assert!(images.policy().runs(&default_image()));
        assert!(!images.policy().runs("docker.io/library/ubuntu"));
        assert_eq!(images.builds.as_deref().map(<[String]>::len), Some(2));
        // Lima and the process driver build nothing.
        assert_eq!(cfg.images(false).builds, None);
        assert_eq!(
            cfg.image_problems(),
            vec![
                "allowed_images: `ghcr.io/acme*`: a prefix ends in /*, like ghcr.io/acme/*",
                "allowed_builds: `acme` is not owner/name or owner/*",
            ]
        );
        // Unset: any image, and no builds; host.toml leaves them out.
        let cfg = HostConfig::default();
        assert!(cfg.images(true).policy().runs("docker.io/library/ubuntu"));
        assert_eq!(cfg.images(true).builds, None);
        let saved = toml::to_string_pretty(&cfg)?;
        assert!(!saved.contains("allowed_"), "{saved}");
        Ok(())
    }

    #[test]
    fn hosts_keep_20_gib_of_disk_free_unless_told_otherwise() -> Result<()> {
        // A host.toml from before the setting.
        let cfg = HostConfig::from_toml("server = \"https://app.fctl.sh\"")?;
        assert_eq!(cfg.min_free_disk_mb(), Some(20 * 1024));
        let cfg = HostConfig::from_toml("min_free_disk_gb = 50")?;
        assert_eq!(cfg.min_free_disk_mb(), Some(50 * 1024));
        let cfg = HostConfig::from_toml("min_free_disk_gb = 0")?;
        assert_eq!(cfg.min_free_disk_mb(), None);
        Ok(())
    }

    #[test]
    fn hosts_keep_10_gib_of_caches_per_project_for_two_weeks_unless_told_otherwise() -> Result<()> {
        // A host.toml from before the settings.
        let cfg = HostConfig::from_toml("server = \"https://app.fctl.sh\"")?;
        assert_eq!(cfg.max_cache_mb(), Some(10 * 1024));
        assert_eq!(cfg.keep_caches_ms(), Some(14 * 86_400_000));
        let cfg = HostConfig::from_toml("max_cache_gb = 0\nkeep_caches_days = 0")?;
        assert_eq!(cfg.max_cache_mb(), None);
        assert_eq!(cfg.keep_caches_ms(), None);
        Ok(())
    }

    #[test]
    fn hosts_update_themselves_unless_told_otherwise() -> Result<()> {
        // A host.toml from before the setting.
        assert!(HostConfig::from_toml("server = \"https://app.fctl.sh\"")?.auto_update);
        assert!(!HostConfig::from_toml("auto_update = false")?.auto_update);
        // host.toml says so, so that people find it there.
        let saved = toml::to_string_pretty(&HostConfig::default())?;
        assert!(saved.lines().any(|l| l == "auto_update = true"), "{saved}");
        Ok(())
    }

    #[test]
    fn auto_update_changes_in_host_toml_leave_the_rest_as_it_is() -> Result<()> {
        let text = "server = \"https://app.fctl.sh\"\n# Ours.\nauto_update = true # for now\ncapacity = 2\n";
        assert_eq!(
            with_key(text, "auto_update", "false"),
            "server = \"https://app.fctl.sh\"\n# Ours.\nauto_update = false\ncapacity = 2\n"
        );
        // Unset: a line of its own, at the end or before the first table.
        assert_eq!(
            with_key("capacity = 2", "auto_update", "false"),
            "capacity = 2\nauto_update = false\n"
        );
        let tables =
            "capacity = 2\nlabels = [\n  \"auto_update = no\",\n]\n\n[extra]\nauto_update = 1\n";
        let set = with_key(tables, "auto_update", "false");
        assert_eq!(
            set,
            "capacity = 2\nlabels = [\n  \"auto_update = no\",\n]\n\nauto_update = false\n[extra]\nauto_update = 1\n"
        );
        assert!(!HostConfig::from_toml(&set)?.auto_update);
        Ok(())
    }

    #[test]
    fn sandboxes_get_at_most_what_the_runtime_has() {
        let docker_vm = size(10, 15_990);
        let cfg = HostConfig::default();
        let limits = cfg.sandbox_limits(docker_vm);
        assert_eq!(limits.default, size(4, 8192));
        assert_eq!(limits.max, docker_vm);

        let cfg = HostConfig {
            max_cpus: Some(8),
            max_memory_mb: Some(65_536),
            ..HostConfig::default()
        };
        assert_eq!(cfg.sandbox_limits(docker_vm).max, size(8, 15_990));

        // A default bigger than the maximum is lowered to it.
        let small_vm = size(2, 2048);
        let limits = HostConfig::default().sandbox_limits(small_vm);
        assert_eq!(limits.default, small_vm);
        assert_eq!(limits.max, small_vm);

        // An unknown runtime leaves only what is configured.
        let cfg = HostConfig {
            max_memory_mb: Some(16_384),
            ..HostConfig::default()
        };
        let limits = cfg.sandbox_limits(size(0, 0));
        assert_eq!(limits.max, size(u32::MAX, 16_384));
        assert_eq!(limits.default, size(4, 8192));
    }
}
