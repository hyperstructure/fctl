//! AWS Lambda MicroVMs: the settings a runner whose host uses the `lambda`
//! driver runs its sessions' microVMs with, which the people who manage the
//! runner keep in the control plane, and what its host says of them.
//!
//! A runner of the `lambda` driver is one host (`fctl host`, on a machine
//! that may manage the account's microVMs) that runs each session in a
//! microVM of its own: it takes one from its warm pool or runs a new one,
//! suspends it once the session has waited `suspend_after_secs` with
//! nothing running, resumes it as soon as something comes for the agent,
//! and lets it go `terminate_after_minutes` after it suspended, when the
//! session stops and a message carries it on in a new microVM from its
//! snapshot (docs/architecture.md#aws-lambda-microvms).
//!
//! The control plane sends a host its runner's settings
//! ([`crate::runner::FleetToHost::Microvms`]) after its welcome and
//! whenever they change; the host says how its microVMs are
//! ([`MicrovmReport`]) in its hello and in the heartbeats after a change.
//! In the microVM, `fctl-agent microvm-serve` answers Lambda's lifecycle
//! hooks on [`HOOKS_PORT`] and serves [`crate::vm`]'s requests on
//! [`SERVE_PORT`], over WebSockets that the host opens through the
//! microVM's endpoint.

use crate::{Millis, SessionId};
use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

/// What hosts that run sessions in AWS Lambda MicroVMs announce in their
/// hello ([`crate::runner::HostHello::features`]): FleetDO sends them their
/// runner's settings, and counts the sessions they say are suspended
/// ([`crate::runner::HostSessionReport::suspended_since`]) as room, since
/// the host lets the longest suspended go to make room for a new one.
pub const FEATURE_MICROVMS: &str = "microvms";

/// The driver's name, as hosts say it.
pub const DRIVER: &str = "lambda";

/// The port in the microVM where `fctl-agent microvm-serve` takes the
/// host's WebSockets, each carrying one [`crate::vm::Request`] and what
/// follows it, as a vsock connection does for Firecracker's VMs. Lambda
/// sends the endpoint's traffic here unless a request names another port.
pub const SERVE_PORT: u16 = 8080;

/// The port where `fctl-agent microvm-serve` answers Lambda's lifecycle
/// hooks. The auth tokens the host makes don't reach it.
pub const HOOKS_PORT: u16 = 9000;

/// The path of the WebSocket on [`SERVE_PORT`].
pub const SERVE_PATH: &str = "/fctl/v1/vm";

/// The header that carries the key the host gave the microVM as it ran it
/// ([`RunPayload::key`]): `microvm-serve` takes no request without it, so
/// that a program in the microVM can't ask it to run what it likes as root.
pub const KEY_HEADER: &str = "x-fctl-microvm-key";

/// Where Lambda calls the lifecycle hooks, before each hook's name.
pub const HOOKS_PATH: &str = "/aws/lambda-microvms/runtime/v1";

/// The longest a microVM lives, running and suspended together: Lambda's
/// limit, after which it terminates it.
pub const MAX_LIFETIME_SECS: u32 = 28_800;

/// What a runner's settings start from, where the people who set them
/// choose nothing else.
pub const DEFAULT_SUSPEND_AFTER_SECS: u32 = 90;
pub const DEFAULT_TERMINATE_AFTER_MINUTES: u32 = 60;
pub const DEFAULT_WARM: u32 = 2;
pub const DEFAULT_MAX_MICROVMS: u32 = 20;
pub const DEFAULT_MEMORY_MB: u32 = 2048;

/// The ranges they take, both ends included.
pub const SUSPEND_AFTER_SECS: (u32, u32) = (60, 3600);
pub const TERMINATE_AFTER_MINUTES: (u32, u32) = (5, 420);
pub const WARM: (u32, u32) = (0, 20);
pub const MAX_MICROVMS: (u32, u32) = (1, 1000);

/// The image fctl builds, unless its settings name another.
pub const DEFAULT_IMAGE_NAME: &str = "fctl-sandbox";

/// What the host hands a microVM as it runs it, as the `/run` hook's
/// `runHookPayload`: who runs it, and the key `microvm-serve` asks for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunPayload {
    /// The payload's version.
    pub fctl: u32,
    /// The runner whose host ran it.
    pub runner: String,
    /// What the host calls it, until a session takes it: `warm-…`.
    pub name: String,
    /// 32 random bytes, hex: [`KEY_HEADER`]'s value.
    pub key: String,
}

/// The settings of a runner's microVMs.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct MicrovmSettings {
    /// The image its microVMs run from.
    pub image: MicrovmImage,
    /// Each microVM's baseline memory, in MiB, with half a vCPU per GiB:
    /// 512, 1024, 2048, 4096 or 8192 ([`MICROVM_SIZES`]). A microVM bursts to
    /// four times as much when it needs it. Images fctl builds get it; an
    /// image of your own says its own.
    pub memory_mb: u32,
    /// The CPU architecture of the images fctl builds. Absent: arm64.
    pub arch: Option<MicrovmArch>,
    /// The IAM role the microVMs run as, whose permissions the agents in
    /// them have. Absent: none, and no AWS credentials in the microVMs.
    pub execution_role_arn: Option<String>,
    /// The egress network connectors the microVMs reach out through: a
    /// connector of your VPC's, say. Empty: Lambda's public internet
    /// (`INTERNET_EGRESS`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub egress_connectors: Vec<String>,
    /// The KMS key that encrypts the microVMs' configuration and the
    /// images fctl builds. Absent: an AWS owned key.
    pub kms_key_arn: Option<String>,
    /// The CloudWatch Logs log group the microVMs' output goes to. Absent:
    /// Lambda's own for the image (`/aws/lambda-microvms/<image>`).
    pub log_group: Option<String>,
    /// How long a session waits for a message, with nothing running,
    /// before its host suspends its microVM: 60 to 3,600 seconds.
    pub suspend_after_secs: u32,
    /// How long a microVM stays suspended before its host lets it go, its
    /// session stopping: 5 to 420 minutes. A message before then resumes it
    /// as it was, in a second or two; one after, in a new microVM from the
    /// session's snapshot.
    pub terminate_after_minutes: u32,
    /// How many microVMs the host keeps started and suspended, waiting for
    /// a session: 0 to 20.
    pub warm: u32,
    /// The most microVMs it has at once, running and suspended, warm ones
    /// included: what fits the account's quota. 1 to 1,000.
    pub max_microvms: u32,
    /// Sessions that could run on another of the workspace's runners run
    /// here first. Absent or false: as on any runner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub first: bool,
}

/// The image a runner's microVMs run from.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MicrovmImage {
    /// fctl builds it, from the sandbox image of its host's version, and
    /// builds it again as the host updates: the host uploads what Lambda
    /// builds it from to `artifacts` and has Lambda build it as
    /// `build_role_arn`.
    Managed {
        /// `s3://bucket/prefix`, in the image's region.
        artifacts: String,
        /// The role Lambda builds the image as, which reads `artifacts`.
        build_role_arn: String,
        /// The image's name in the account. Absent: [`DEFAULT_IMAGE_NAME`].
        name: Option<String>,
    },
    /// One of your own, from fctl's template (`fctl host microvm-image`).
    Own {
        /// `arn:aws:lambda:<region>:<account>:microvm-image:<name>`.
        arn: String,
        /// Its version to run. Absent: its latest active one.
        version: Option<String>,
    },
}

/// A CPU architecture of Lambda's microVMs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MicrovmArch {
    #[default]
    Arm64,
    X86_64,
}

impl MicrovmArch {
    /// As Lambda's API says it.
    pub fn api(self) -> &'static str {
        match self {
            Self::Arm64 => "ARM_64",
            Self::X86_64 => "X86_64",
        }
    }

    /// As Rust (and fctl's release archives) say it.
    pub fn rust(self) -> &'static str {
        match self {
            Self::Arm64 => "aarch64",
            Self::X86_64 => "x86_64",
        }
    }

    /// From Lambda's API, or Rust's word.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ARM_64" | "arm64" | "aarch64" => Some(Self::Arm64),
            "X86_64" | "x86_64" | "amd64" => Some(Self::X86_64),
            _ => None,
        }
    }
}

/// One of the sizes Lambda's microVMs come in: a baseline, which the
/// microVM bursts to four times when it needs to, and its disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MicrovmSize {
    /// Baseline memory, MiB.
    pub memory_mb: u32,
    /// Baseline vCPUs, in thousandths: 250 is a quarter of one.
    pub vcpu_milli: u32,
    /// The most disk it has, GiB.
    pub disk_gb: u32,
}

impl MicrovmSize {
    /// What it bursts to: four times its baseline.
    pub fn peak(self) -> crate::runner::SandboxSize {
        crate::runner::SandboxSize {
            cpus: (self.vcpu_milli * 4).div_ceil(1000),
            memory_mb: self.memory_mb * 4,
        }
    }
}

/// The sizes Lambda's microVMs come in, smallest first (a GiB of memory to
/// half a vCPU; Lambda's default is 2 GiB).
pub const MICROVM_SIZES: [MicrovmSize; 5] = [
    MicrovmSize {
        memory_mb: 512,
        vcpu_milli: 250,
        disk_gb: 10,
    },
    MicrovmSize {
        memory_mb: 1024,
        vcpu_milli: 500,
        disk_gb: 16,
    },
    MicrovmSize {
        memory_mb: 2048,
        vcpu_milli: 1000,
        disk_gb: 32,
    },
    MicrovmSize {
        memory_mb: 4096,
        vcpu_milli: 2000,
        disk_gb: 64,
    },
    MicrovmSize {
        memory_mb: 8192,
        vcpu_milli: 4000,
        disk_gb: 128,
    },
];

/// The size with `memory_mb` of baseline memory, if microVMs come in it.
pub fn microvm_size(memory_mb: u32) -> Option<MicrovmSize> {
    MICROVM_SIZES.into_iter().find(|s| s.memory_mb == memory_mb)
}

/// A microVM as its host knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MicrovmState {
    /// Lambda runs it from its image (`PENDING`), and the host waits for
    /// `microvm-serve` to answer.
    Starting,
    /// It runs: a session's agent works or waits in it, or a warm one is
    /// about to be suspended.
    Running,
    /// The host has asked Lambda to suspend it (`SUSPENDING`).
    Suspending,
    /// Suspended: its memory and disk are kept, and it costs no compute.
    Suspended,
    /// The host has asked Lambda to resume it, and waits for it.
    Resuming,
    /// The host has asked Lambda to terminate it (`TERMINATING`).
    Terminating,
}

/// One of a runner's microVMs.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct MicrovmVm {
    /// Lambda's id: `mvm-…`.
    pub id: String,
    pub state: MicrovmState,
    /// The session it runs. Absent for a warm one, which waits for one.
    pub session: Option<SessionId>,
    /// Since when it has been in `state`.
    pub since: Millis,
    /// When Lambda ran it.
    pub started_at: Millis,
    /// When Lambda terminates it whatever it does ([`MAX_LIFETIME_SECS`]
    /// after `started_at`).
    pub ends_at: Millis,
    /// For a suspended one, when its host lets it go.
    pub terminates_at: Option<Millis>,
    /// The image version it runs.
    pub image_version: Option<String>,
}

/// How a runner's image is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MicrovmImageStatus {
    /// MicroVMs run from it.
    Ready,
    /// Lambda builds a version of it: for a new fctl, or a new size.
    /// MicroVMs run from the version before meanwhile, where there is one.
    Building,
    /// Its last build failed (`error` says why); microVMs run from the
    /// version before, where there is one.
    Failed,
    /// It isn't there, or has no version to run.
    Missing,
}

/// A runner's image, as its host last found it.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct MicrovmImageReport {
    pub arn: String,
    pub status: MicrovmImageStatus,
    /// The version microVMs run from now.
    pub version: Option<String>,
    /// For an image fctl builds: the fctl the version it runs was built
    /// for, and the one it builds now.
    pub fctl_version: Option<String>,
    pub building: Option<String>,
    /// Since when it has been in `status`.
    pub since: Option<Millis>,
    /// Why its last build failed, or why it can't be read.
    pub error: Option<String>,
    /// What its microVMs are, as its version says: its size and
    /// architecture.
    pub size: Option<MicrovmSize>,
    pub arch: Option<MicrovmArch>,
}

/// What stops a runner's host from running microVMs as it should, as AWS
/// answered it last: a permission it lacks, the account's quota.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MicrovmProblem {
    /// `access`, `quota`, `capacity`, `throttled`, `settings`,
    /// `credentials`, `unreachable` or `other`.
    pub kind: String,
    /// What happened, in a sentence: what AWS said, and what it stops.
    pub message: String,
    pub since: Millis,
}

/// How a runner's microVMs are, as its host says in its hello and in the
/// heartbeats after they change ([`crate::runner::HostHeartbeat::microvms`]).
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct MicrovmReport {
    /// The region its microVMs run in, and the account.
    pub region: Option<String>,
    pub account: Option<String>,
    /// Whether it has settings from the control plane: without them, it
    /// runs nothing.
    #[serde(default)]
    pub configured: bool,
    pub image: Option<MicrovmImageReport>,
    /// Its microVMs by what they do: running a session (working or
    /// waiting), suspended with one, warm (waiting for one, suspended),
    /// and starting, suspending, resuming or terminating.
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub suspended: u32,
    #[serde(default)]
    pub warm: u32,
    #[serde(default)]
    pub changing: u32,
    /// The most it has at once ([`MicrovmSettings::max_microvms`]).
    #[serde(default)]
    pub max: u32,
    /// What stops it, while something does.
    pub problem: Option<MicrovmProblem>,
    /// Every microVM it has, in heartbeats and in
    /// `GET /api/v1/runners/{id}/microvms`; absent from the runner's hello
    /// as the API shows it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<MicrovmVm>>", optional))]
    pub vms: Vec<MicrovmVm>,
}

impl MicrovmReport {
    /// The report without its list of microVMs, as the runner's hello
    /// keeps it.
    pub fn summary(&self) -> Self {
        Self {
            vms: Vec::new(),
            ..self.clone()
        }
    }
}

/// The host suspended the session's sandbox, an AWS Lambda microVM, as its
/// session waited for a message with nothing running: anything for the
/// agent resumes it, in a second or two, as it was.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SandboxSuspended {
    pub since: Millis,
    /// When the host lets it go unless something comes for the agent: the
    /// session stops then, and a message carries it on in a new microVM
    /// from its snapshot.
    pub until: Option<Millis>,
    /// The microVM's id.
    pub microvm: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_read_as_the_api_writes_them() -> serde_json::Result<()> {
        let settings: MicrovmSettings = serde_json::from_value(serde_json::json!({
            "image": {
                "kind": "managed",
                "artifacts": "s3://acme-fctl/microvms",
                "build_role_arn": "arn:aws:iam::123456789012:role/fctl-microvm-build"
            },
            "memory_mb": 2048,
            "suspend_after_secs": 90,
            "terminate_after_minutes": 60,
            "warm": 2,
            "max_microvms": 20
        }))?;
        assert_eq!(settings.arch, None);
        assert!(settings.egress_connectors.is_empty());
        assert!(!settings.first);
        let json = serde_json::to_value(&settings)?;
        assert!(json.get("egress_connectors").is_none());
        assert!(json.get("first").is_none());
        assert!(json["image"].get("name").is_none());
        let own: MicrovmImage = serde_json::from_value(serde_json::json!({
            "kind": "own",
            "arn": "arn:aws:lambda:us-east-1:123456789012:microvm-image:agents"
        }))?;
        assert!(matches!(own, MicrovmImage::Own { version: None, .. }));
        Ok(())
    }

    #[test]
    fn sizes_burst_to_four_times_their_baseline() {
        let two = microvm_size(2048).map(|s| s.peak());
        assert_eq!(
            two,
            Some(crate::runner::SandboxSize {
                cpus: 4,
                memory_mb: 8192
            })
        );
        let half = microvm_size(512).map(|s| s.peak());
        assert_eq!(half.map(|p| p.cpus), Some(1));
        assert_eq!(microvm_size(3000), None);
        assert_eq!(MicrovmArch::parse("ARM_64"), Some(MicrovmArch::Arm64));
        assert_eq!(MicrovmArch::X86_64.rust(), "x86_64");
    }

    #[test]
    fn a_summary_leaves_the_microvms_out() {
        let report = MicrovmReport {
            running: 1,
            vms: vec![MicrovmVm {
                id: "mvm-1".into(),
                state: MicrovmState::Running,
                session: None,
                since: 1,
                started_at: 1,
                ends_at: 2,
                terminates_at: None,
                image_version: None,
            }],
            ..MicrovmReport::default()
        };
        assert!(report.summary().vms.is_empty());
        assert_eq!(report.summary().running, 1);
    }
}
