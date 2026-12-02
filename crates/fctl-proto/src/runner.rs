//! FleetDO ⇄ host: the control connection, over
//! `GET /api/v1/runner/connect` with the runner token (`fctl_rt_…`).
//!
//! The host says `Hello` (capabilities and the sessions it still runs),
//! FleetDO answers `Welcome`, and from then on assigns sessions with
//! `StartSession`. Session events do not use this connection; each session has
//! its own uplink (see [`crate::uplink`]).

use crate::event::Attachment;
use crate::session::{
    GithubAccess, Memory, ProjectSettings, PullRequestRef, RepoAccess, RepoGrant, RepoRef,
    RunnerRef, SessionStatus, UserRef,
};
use crate::{CredentialId, LoginJobId, Millis, ProjectId, SessionId};
use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;
use std::collections::BTreeMap;

/// A sandbox driver the host knows about.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct DriverInfo {
    /// `apple`, `lima`, `docker` or `process`.
    pub name: String,
    pub available: bool,
    /// `vm`, `container` or `none`.
    pub isolation: String,
    pub version: Option<String>,
    /// Why it is unavailable, or other details.
    pub detail: Option<String>,
}

/// A sandbox's CPUs and memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SandboxSize {
    pub cpus: u32,
    /// MiB.
    pub memory_mb: u32,
}

/// The sizes a host gives sandboxes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SandboxLimits {
    /// For sessions whose project sets no size.
    pub default: SandboxSize,
    /// The most one sandbox may have: what the host was given, within what
    /// the machine (or, with Docker on macOS, the Docker VM) has.
    pub max: SandboxSize,
}

/// A session the host has a sandbox for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct HostSessionReport {
    pub session_id: SessionId,
    pub status: SessionStatus,
    /// The last event sequence number the agent produced.
    pub agent_seq: u64,
    /// Since when its sandbox has been suspended, a microVM its host
    /// suspended as the session waited with nothing running
    /// ([`crate::microvm`]): it costs no compute, and the host lets it go
    /// to make room for a new session. Absent while it runs, and from
    /// other hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub suspended_since: Option<Millis>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct HostHello {
    pub protocol: u32,
    /// fctl version of the host.
    pub version: String,
    pub hostname: String,
    /// `macos` or `linux`.
    pub os: String,
    /// `aarch64` or `x86_64`.
    pub arch: String,
    pub cpus: u32,
    pub memory_mb: u64,
    pub drivers: Vec<DriverInfo>,
    /// The driver this host uses for new sessions.
    pub driver: String,
    /// Maximum concurrent sessions.
    pub capacity: u32,
    pub labels: Vec<String>,
    pub sessions: Vec<HostSessionReport>,
    /// The default sandbox image the host uses.
    pub image: Option<String>,
    /// What the host gives each sandbox. Older hosts send none and get
    /// sessions of any size.
    pub sandbox: Option<SandboxLimits>,
    /// The images it runs for projects that choose their own, besides
    /// `image`: references, or prefixes ending in `/*`. Absent, as from
    /// older hosts: any image.
    pub allowed_images: Option<Vec<String>>,
    /// The repositories (`owner/name`, `owner/*`) whose files it builds
    /// images from, for projects that build theirs. Absent, as from older
    /// hosts and hosts whose driver uses no images: none.
    pub allowed_builds: Option<Vec<String>>,
    /// The free disk (MiB) it keeps where its sandboxes are. While its
    /// heartbeats' `disk_available_mb` is below it, it removes stopped
    /// sandboxes, those stopped longest first, and takes no new sessions,
    /// only resumes of the ones whose sandboxes it has. Absent when it
    /// keeps none, and from older hosts.
    pub min_free_disk_mb: Option<u64>,
    /// What its agents can do beyond the protocol version, for example
    /// [`FEATURE_REVIEWS`]. Older hosts send none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub features: Vec<String>,
    /// The Claude token it keeps for its runner's owner. Hosts that can
    /// keep one always send it; older hosts send none, and get no sessions
    /// on a Claude connection whose token is kept on runners.
    pub claude_token: Option<RunnerClaudeToken>,
    /// Whether it updates its fctl to the control plane's version by
    /// itself: its `host.toml` doesn't turn that off, and it can replace
    /// its fctl (Homebrew didn't install it). Absent from older hosts.
    pub auto_update: Option<bool>,
    /// The bucket it keeps its sessions' snapshots in, when its `host.toml`
    /// has one (`[snapshots] url`): the control plane then keeps only where
    /// each is. Absent where they go to the control plane, and from older
    /// hosts.
    pub snapshot_store: Option<SnapshotStore>,
    /// How its microVMs are, for a host of the `lambda` driver
    /// ([`crate::microvm`]). Absent from other hosts.
    pub microvms: Option<crate::microvm::MicrovmReport>,
}

/// A bucket of an organization's own that a host keeps its sessions'
/// snapshots in, in place of the control plane.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SnapshotStore {
    /// `s3://bucket/prefix`.
    pub url: String,
    /// Why the host's last upload to it, or download from it, failed, while
    /// it does: the bucket refused (a permission), or didn't answer.
    pub error: Option<String>,
    /// When that was.
    pub failed_at: Option<crate::Millis>,
}

/// The Claude token a host keeps for its runner's owner (`fctl host claude
/// set-token`), as its hello and heartbeats say: never the token, only
/// whether it keeps one and since when. Sessions on a Claude connection
/// whose token is kept on its owner's runners
/// ([`ClaudeCredential::on_runners`]) start only on those of their runners
/// that keep one.
#[skip_serializing_none]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct RunnerClaudeToken {
    /// When it was saved on the machine. Absent while it keeps none.
    pub saved_at: Option<Millis>,
}

impl RunnerClaudeToken {
    /// Whether the host keeps a token.
    pub fn kept(&self) -> bool {
        self.saved_at.is_some()
    }
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct HostHeartbeat {
    pub sessions: Vec<HostSessionReport>,
    pub load1: Option<f32>,
    pub memory_available_mb: Option<u64>,
    /// Free disk (MiB) where its sandboxes are (see
    /// [`HostHello::min_free_disk_mb`]). Older hosts measure their data
    /// directory.
    pub disk_available_mb: Option<u64>,
    /// As in its hello ([`HostHello::claude_token`]): its owner may save
    /// or remove the token while the host runs.
    pub claude_token: Option<RunnerClaudeToken>,
    /// Its drivers, as in its hello ([`HostHello::drivers`]), when they
    /// changed since it last said: the one it uses may have become ready,
    /// or stopped being. Absent when they didn't, and from older hosts.
    pub drivers: Option<Vec<DriverInfo>>,
    /// Its snapshots' bucket, as in its hello ([`HostHello::snapshot_store`]),
    /// when what it says changed: an upload failed, or worked again.
    pub snapshot_store: Option<SnapshotStore>,
    /// How many sessions it runs at once, as in its hello
    /// ([`HostHello::capacity`]), when that changed since it last said: a
    /// host of the `lambda` driver runs as many as its runner's settings
    /// allow microVMs. Absent when it didn't, and from older hosts.
    pub capacity: Option<u32>,
    /// Its microVMs, as in its hello ([`HostHello::microvms`]), with every
    /// one of them, when they changed since it last said.
    pub microvms: Option<crate::microvm::MicrovmReport>,
}

/// How short of room a runner is on the disk where its sandboxes are
/// (`fctl_domain::disk::room`), when it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum DiskRoom {
    /// Below the floor its host keeps ([`HostHello::min_free_disk_mb`]):
    /// it takes no new sessions, and removes stopped sandboxes early.
    Low,
    /// Nearly out of disk (`fctl_domain::disk::OUT_MB`): what its sandboxes
    /// write is about to fail.
    Out,
}

/// The disk of a session's runner, while it is short of room, as its
/// heartbeats last said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunnerDisk {
    pub room: DiskRoom,
    /// Free MiB where its sandboxes are.
    pub free_mb: u64,
    /// The free disk (MiB) its host keeps.
    pub min_free_mb: u64,
    /// Since when it has been this short of room.
    pub since: Millis,
}

/// Which credential a session needs refreshed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    /// A fresh Claude access token (the old one expired or was rejected).
    Claude,
    /// Fresh GitHub installation tokens for the session's repositories.
    Github,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ClaudeCredentialKind {
    /// From `claude setup-token`: inference only, valid for a year, no refresh.
    SetupToken,
    /// From `claude auth login`: full scopes (Remote Control), refreshed by fctl.
    Oauth,
}

impl ClaudeCredentialKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SetupToken => "setup_token",
            Self::Oauth => "oauth",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "setup_token" => Some(Self::SetupToken),
            "oauth" => Some(Self::Oauth),
            _ => None,
        }
    }
}

/// The Claude account a credential belongs to, as `~/.claude.json` records it.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ClaudeAccount {
    pub account_uuid: Option<String>,
    pub email: Option<String>,
    pub organization_uuid: Option<String>,
    pub organization_name: Option<String>,
    pub display_name: Option<String>,
    /// `oauthAccount` from `~/.claude.json`, verbatim, so sandboxes can be
    /// seeded with it.
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub raw: Option<serde_json::Value>,
}

/// What a sandbox needs to run Claude on someone's subscription.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ClaudeCredential {
    pub id: CredentialId,
    pub kind: ClaudeCredentialKind,
    /// Goes into `CLAUDE_CODE_OAUTH_TOKEN`.
    pub access_token: String,
    /// Goes into `CLAUDE_CODE_OAUTH_SCOPES`.
    pub scopes: Vec<String>,
    pub expires_at: Option<Millis>,
    /// `pro`, `max`, `team` or `enterprise`.
    pub subscription_type: Option<String>,
    pub account: Option<ClaudeAccount>,
    /// Its token is the one the runner keeps for its owner, who keeps it on
    /// their runners rather than in fctl: the control plane sends none
    /// (`access_token` is empty), and the host puts its own in before the
    /// agent gets the credential. Only hosts that say they keep one
    /// ([`HostHello::claude_token`]) get such sessions, and only for the
    /// sessions of the person who registered them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub on_runners: bool,
    /// Its owner keeps their Claude token out of sandboxes
    /// ([`crate::api::Me::claude_stand_in`]): the host gives the agent
    /// [`CLAUDE_STAND_IN`] in its place, and puts the token in as Claude's
    /// requests leave for the Anthropic API
    /// ([`crate::agent::AgentConfig::claude_relay`]). Hosts that don't know
    /// it give the agent the token.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub stand_in: bool,
}

/// The token Claude gets in place of its owner's, when they keep it out of
/// sandboxes ([`ClaudeCredential::stand_in`]). It is worth nothing:
/// Anthropic refuses it, and only the host that runs the session puts the
/// real token in its place, on the requests its sandbox's Claude sends the
/// Anthropic API. Shaped like a token from `claude setup-token`, which is
/// what Claude Code expects.
pub const CLAUDE_STAND_IN: &str =
    "sk-ant-oat01-fctl-stand-in-the-host-puts-the-real-token-in-0000000000000000000000000-AA";

/// A GitHub installation token, scoped to some of the session's
/// repositories and valid for an hour.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GithubCredential {
    pub token: String,
    pub expires_at: Millis,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SessionCredentials {
    pub claude: ClaudeCredential,
    /// For the primary repository and the project's other writable ones.
    pub github: Option<GithubCredential>,
    /// Read-only, for the project's read-only repositories (every repository
    /// of the account, for an owner-wide grant).
    #[serde(default)]
    pub github_read: Option<GithubCredential>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ProjectSpec {
    pub id: ProjectId,
    pub slug: String,
    pub name: String,
    /// The primary repository, cloned into the agent's working directory.
    pub repo: Option<RepoRef>,
    pub default_branch: String,
    pub settings: ProjectSettings,
    /// Other repositories the agent may use, cloned when it needs them.
    /// Absent when there are none. Older agents ignore it and work in the
    /// primary repository only.
    #[serde(default)]
    pub repos: Option<Vec<SessionRepo>>,
}

/// A repository a session's agent may use besides the primary one, or every
/// repository of an account (an owner-wide grant).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SessionRepo {
    pub owner: String,
    /// Absent for an owner-wide grant.
    pub name: Option<String>,
    pub access: RepoAccess,
    /// Why the session has no token for it (it left the GitHub App's
    /// installation). The agent says so and works without it.
    pub unavailable: Option<String>,
}

impl SessionRepo {
    pub fn grant(&self) -> RepoGrant {
        RepoGrant {
            owner: self.owner.clone(),
            name: self.name.clone(),
            access: self.access,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GitIdentity {
    pub name: String,
    pub email: String,
}

/// Everything a host needs to run a session. Built by FleetDO just in time,
/// so credentials are fresh.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SessionSpec {
    pub session_id: SessionId,
    pub number: u32,
    pub title: String,
    pub project: ProjectSpec,
    /// The branch the agent works on.
    pub branch: String,
    /// The branch it starts from.
    pub base_branch: String,
    /// The first message. Absent when resuming without a new message.
    pub prompt: Option<String>,
    /// The session's original task, also when resuming: an agent whose
    /// earlier conversation is gone (its sandbox expired) starts from it.
    #[serde(default)]
    pub task: Option<String>,
    /// Files attached to the task. The host fetches them like a message's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Attachment>>", optional))]
    pub task_attachments: Vec<Attachment>,
    pub author: UserRef,
    /// What its agent calls `author`: the name they chose, or else their
    /// first names (`fctl_domain::validate::called`). Absent for review
    /// agents and deleted accounts, and from older control planes; older
    /// hosts leave it out of the agent's configuration, and their agents
    /// aren't told.
    pub author_called: Option<String>,
    /// UUID passed to `claude --session-id` (or `--resume`).
    pub claude_session_id: String,
    /// Resume `claude_session_id` instead of starting a new conversation.
    pub resume: bool,
    /// Model override for this session.
    pub model: Option<String>,
    /// Effort override for this session.
    pub effort: Option<String>,
    /// Secret environment variables (project secrets).
    pub secrets: BTreeMap<String, String>,
    pub credentials: SessionCredentials,
    /// Commits are authored as this identity (the GitHub App's bot).
    pub git_author: GitIdentity,
    /// Not used, and empty. Control planes from before `co_authored_by`
    /// sent the starter's sign-in email here, which no agent may put in a
    /// commit; older agents still expect the field.
    pub co_authors: Vec<GitIdentity>,
    /// Credited in commits with `Co-authored-by` trailers: the person who
    /// started the session, with the commit email they chose. Absent when
    /// nobody chose one; older agents add no trailers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<GitIdentity>>", optional))]
    pub co_authored_by: Vec<GitIdentity>,
    /// The web URL of the session, for links in pull requests.
    pub web_url: String,
    pub idle_timeout_secs: u64,
    /// Identifies this run of the session; echoed in `SessionEnded` so a late
    /// report from an earlier run cannot end a newer one.
    pub run_id: Option<String>,
    /// The pull requests the session lists. Its agent follows them with the
    /// ones it finds, so their state stays current in a new sandbox too.
    /// Older agents ignore them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<PullRequestRef>>", optional))]
    pub pull_requests: Vec<PullRequestRef>,
    /// The project's memory as the run starts, when the project keeps one
    /// (`ProjectSettings::project_memory`): its agent starts with these
    /// notes and keeps the memory with `fctl memory`. Absent otherwise, and
    /// from older control planes; older hosts leave it out of the agent's
    /// configuration, so their agents never offer `fctl memory`.
    pub memory: Option<MemorySpec>,
    /// The project asks its agents for retrospectives
    /// (`ProjectSettings::retrospectives`), which they record with `fctl
    /// retro`. False from older control planes, and through older hosts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub retrospectives: bool,
    /// What the agent may do on GitHub (`credentials` carry it), when it
    /// may do less than push: its agent then pushes nothing, and tells
    /// Claude what it may do. Absent: push, as from older control planes.
    /// Older hosts leave it out of the agent's configuration, and their
    /// agents' pushes fail. `triage` goes only to hosts that announce
    /// [`FEATURE_TRIAGE`]; one this version doesn't know reads as `read`.
    #[serde(default, deserialize_with = "crate::session::least_if_unknown")]
    pub github_access: Option<GithubAccess>,
    /// What a review agent's session reviews, and how. Its agent checks
    /// the pull request out at the commit, reviews it, posts what it found
    /// with `fctl review submit` and takes no messages. Absent for other
    /// sessions. FleetDO gives review sessions only to hosts that announce
    /// [`FEATURE_REVIEWS`].
    pub review: Option<ReviewSpec>,
    /// The project's ticket tracker, as its agent is told of it, and the
    /// ticket the session started from (`fctl_domain::tickets`). Absent for
    /// review agents and from older control planes; older hosts leave it
    /// out of the agent's configuration, and their agents hear nothing of
    /// it, while their GitHub tokens still follow the tracker.
    pub tickets: Option<crate::tickets::TicketsSpec>,
    /// What its agent reaches in Slack, and is told of it: the thread the
    /// session started from, the channels it may read, whether it may post
    /// (`fctl_domain::slack`). Absent where its workspace works in no Slack
    /// workspace, for review agents, and from older control planes; older
    /// hosts leave it out of the agent's configuration, and their agents
    /// hear nothing of Slack.
    pub slack: Option<crate::slack::SlackSpec>,
    /// For an autopilot's own session: the autopilot, whose agent reaches
    /// the API through fctl-agent (`AgentCall::Api`). Absent for other
    /// sessions and from older control planes; older hosts leave it out of
    /// the agent's configuration, and their agents' `fctl` can't reach the
    /// API.
    pub autopilot: Option<crate::autopilot::AutopilotSpec>,
    /// For a session an autopilot started (its crew): the autopilot, which
    /// started it for `author`, its owner, as whom it acts. Its agent tells
    /// Claude so, and marks the autopilot's messages
    /// (`DeliveryKind::Message::autopilot`) apart from people's. Absent for
    /// other sessions and from older control planes; older hosts leave it
    /// out of the agent's configuration, and their agents say `author`
    /// started it.
    pub crew_of: Option<crate::autopilot::AutopilotAuthor>,
    /// For a session people started that an autopilot manages
    /// (`AutopilotPower::Others`), as the session's sandbox started: the
    /// autopilot, which may write to it beside its people. Its agent tells
    /// Claude so, and marks the autopilot's messages
    /// (`DeliveryKind::Message::autopilot`) apart from people's, whose
    /// word wins. Absent for other sessions and from older control planes;
    /// older hosts leave it out of the agent's configuration, and their
    /// agents hear of the autopilot only in its messages.
    pub managed_by: Option<crate::autopilot::AutopilotAuthor>,
    /// Where its project lets its agents mint identity tokens
    /// (`ProjectSettings::id_tokens`), its workspace's issuer and the
    /// clouds its agent reaches as itself: its agent tells Claude of `fctl
    /// id-token` and sets the clouds up. Absent for review agents, where
    /// the project turned them off, and from older control planes; older
    /// hosts leave it out of the agent's configuration, and their agents
    /// mint none.
    pub id_tokens: Option<crate::identity::IdTokensSpec>,
    /// Snapshots of the session (docs/architecture.md#session-snapshots):
    /// its agent saves one as the sandbox stops, and restores the one it
    /// names in a sandbox that doesn't have the conversation, so that the
    /// session resumes on any runner with its conversation and uncommitted
    /// work. Absent where its workspace or instance keeps none, for review
    /// agents, from older control planes, and for hosts that don't announce
    /// [`FEATURE_SNAPSHOTS`]; older agents ignore it.
    pub snapshot: Option<SnapshotSpec>,
}

/// What a session's agent does with snapshots ([`SessionSpec::snapshot`]).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SnapshotSpec {
    /// The session's key, which encrypts its snapshots: 32 bytes, base64.
    /// The control plane keeps it sealed with its master key, so that
    /// whoever stores a snapshot reads nothing of it.
    pub key: String,
    /// Save one as the sandbox stops.
    pub save: bool,
    /// The most bytes one may take: past it, the agent leaves the
    /// conversation's images out, then the uncommitted work, then saves
    /// none.
    pub max_bytes: u64,
    /// The snapshot to restore in a sandbox that doesn't have the
    /// conversation: the session's last.
    pub restore: Option<SnapshotRef>,
}

/// A session's snapshot, as the control plane keeps it.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SnapshotRef {
    /// `snp_…`.
    pub id: String,
    /// Its encrypted bytes.
    pub size: u64,
    /// Their SHA-256, hex.
    pub sha256: String,
    /// The parts it was uploaded in, of [`SNAPSHOT_PART_BYTES`] each.
    pub parts: u32,
    /// The Claude Code that wrote its conversation, `2.1.140`: one that is
    /// older, or of another major version, may not read it.
    pub claude_version: Option<String>,
    /// The last event its run journaled before it was saved: it is the
    /// session's current one only while the control plane has no later
    /// event (`AgentConfig::first_agent_seq`), when no run carried on
    /// elsewhere since.
    pub agent_seq: u64,
    pub saved_at: Millis,
    /// The runner it was saved on.
    pub saved_on: Option<String>,
    /// It holds Claude's conversation, and uncommitted work or commits
    /// not pushed.
    pub conversation: bool,
    pub changes: bool,
    /// Where it is when a host kept it in a bucket of its own
    /// (`s3://bucket/key`): only a host with that bucket restores it.
    /// Absent where the control plane keeps its parts.
    pub location: Option<String>,
}

/// What hosts whose agents save and restore session snapshots announce in
/// their hello ([`HostHello::features`]): their specs carry
/// [`SessionSpec::snapshot`].
pub const FEATURE_SNAPSHOTS: &str = "snapshots";

/// The bytes of a snapshot's parts, as its agent hands it to the host and
/// the host uploads it: the last part is shorter.
pub const SNAPSHOT_PART_BYTES: usize = 4 * 1024 * 1024;

/// What hosts whose agents run review sessions announce in their hello
/// ([`HostHello::features`]).
pub const FEATURE_REVIEWS: &str = "reviews";

/// What hosts announce whose heartbeats say their drivers again once they
/// change ([`HostHeartbeat::drivers`]), and that decline, or hand back, a
/// session while the driver they use isn't ready: FleetDO then starts no
/// session on them, and a session that has nowhere else to go waits and
/// says why. Older hosts don't decline sessions for their driver, and
/// before 0.30.0 said their drivers only in their hello, so sessions still
/// start on them, and fail while their driver isn't ready.
pub const FEATURE_DRIVERS: &str = "drivers";

/// What hosts whose agents know [`GithubAccess::Triage`] announce in their
/// hello. Older hosts can't read a spec that has it, so FleetDO tells
/// their agents they only read (`fctl_domain::limits::for_host`): their
/// tokens are the same, and the control plane still lets them label and
/// comment as their tracker's lines say.
pub const FEATURE_TRIAGE: &str = "triage";

/// The pull request a review session reviews, and what its agent is told.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ReviewSpec {
    /// The repository, which the agent's working directory holds.
    pub repo: RepoRef,
    /// The pull request's number.
    pub number: u64,
    pub url: String,
    pub title: String,
    /// The commit to review: its head when the review started.
    pub head_sha: String,
    /// The branch it comes from (in a fork, for a pull request from one).
    pub head_ref: String,
    /// The branch it goes into.
    pub base_ref: String,
    /// The commit fctl's last review of it reviewed: what changed since is
    /// what the new commits did.
    pub previous_sha: Option<String>,
    /// The review instructions the control plane gives the agent's system
    /// prompt, with the project's own after them.
    pub instructions: String,
}

/// A project's memory, as a session's agent starts with it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MemorySpec {
    /// Its current notes, newest first: as many as fit in what the agent
    /// reads as it starts (`fctl_domain::memory::for_prompt`).
    pub notes: Vec<Memory>,
    /// How many more current notes it has, which `fctl memory` lists.
    #[serde(default)]
    pub more: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// Someone pressed stop.
    User,
    /// The idle timeout passed.
    Idle,
    /// The session or project was deleted.
    Deleted,
    /// The host is shutting down or the session moves elsewhere.
    Shutdown,
}

/// The complete result of `claude auth login`, sent once from the host to the
/// control plane, which encrypts and stores it. Never sent to sandboxes.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ClaudeOauthBundle {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: Option<Millis>,
    pub scopes: Vec<String>,
    pub subscription_type: Option<String>,
    pub rate_limit_tier: Option<String>,
    pub account: Option<ClaudeAccount>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ClaudeLoginUpdate {
    Starting,
    /// Open `url`, approve, and paste the code shown.
    AwaitingCode {
        url: String,
    },
    Verifying,
    Succeeded {
        bundle: Box<ClaudeOauthBundle>,
    },
    Failed {
        error: String,
        /// It couldn't start its sandbox because the host's driver isn't
        /// ready (Docker stopped, say), as the host found on probing it
        /// again: the control plane passes the sign-in on to another of
        /// the person's runners. Absent from older hosts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        unready: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostToFleet {
    Hello(Box<HostHello>),
    Heartbeat(HostHeartbeat),
    /// Answer to `StartSession`. A host that announces [`FEATURE_DRIVERS`]
    /// may send it again, declining, for a session it accepted but whose
    /// sandbox its driver couldn't make because the driver stopped being
    /// ready (`unready`), and, hosts after 0.40.0, for one whose sandbox it
    /// couldn't make or start for another reason (an image it can't pull, a
    /// sandbox that doesn't start), `error` saying why: FleetDO queues the session
    /// again, and sends no `SessionEnded` for that run. Declined for
    /// anything but the driver, the session goes to another runner, and
    /// fails once no other could run it.
    StartResult {
        session_id: SessionId,
        accepted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        error: Option<String>,
        /// Declined because the driver the host uses isn't ready: once it
        /// is, a resume goes back to the sandbox the session has there.
        /// Absent otherwise, and from older hosts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        unready: Option<bool>,
    },
    /// The sandbox of a session is gone (stopped, removed or crashed).
    SessionEnded {
        session_id: SessionId,
        status: SessionStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        run_id: Option<String>,
    },
    CredentialRequest {
        request_id: String,
        session_id: SessionId,
        kind: CredentialKind,
    },
    ClaudeLogin {
        job_id: LoginJobId,
        update: ClaudeLoginUpdate,
    },
    Pong,
}

/// A runner that waits for approval, by an admin of its workspace or by
/// its owner, as its `Welcome` says ([`FleetToHost::Welcome`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct PendingApproval {
    /// The workspace's name.
    pub workspace: String,
    /// When the runner is removed unless it is approved.
    pub until: Millis,
    /// The name of the person who approves it: the runner is theirs, for
    /// their own sessions. Absent: one of the workspace's admins, and from
    /// control planes before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FleetToHost {
    Welcome {
        runner: RunnerRef,
        heartbeat_secs: u32,
        server_time: Millis,
        /// The control plane's version of fctl, which hosts that update
        /// themselves update to when it is newer than theirs. Absent from
        /// control planes before it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        version: Option<String>,
        /// Set while the runner waits for an admin of its workspace to
        /// approve it: it gets no sessions until then, and another
        /// `Welcome` without it once approved. Absent otherwise, and from
        /// control planes before enrollment tokens.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        pending: Option<PendingApproval>,
    },
    StartSession {
        spec: Box<SessionSpec>,
    },
    StopSession {
        session_id: SessionId,
        reason: StopReason,
        /// Also delete the sandbox (otherwise it is kept for resuming).
        destroy: bool,
    },
    Credential {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        claude: Option<ClaudeCredential>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        github: Option<GithubCredential>,
        /// See [`SessionCredentials::github_read`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        github_read: Option<GithubCredential>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        error: Option<String>,
    },
    /// Run `claude auth login` in a fresh sandbox for this person.
    ClaudeLoginStart {
        job_id: LoginJobId,
        user: UserRef,
    },
    /// The code the person pasted after approving.
    ClaudeLoginCode {
        job_id: LoginJobId,
        code: String,
    },
    ClaudeLoginCancel {
        job_id: LoginJobId,
    },
    /// The settings of the runner's microVMs, to a host that announces
    /// [`crate::microvm::FEATURE_MICROVMS`]: after its welcome, and
    /// whenever the people who manage the runner change them. Absent while
    /// nobody has set them, when the host runs no microVMs.
    Microvms {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        settings: Option<crate::microvm::MicrovmSettings>,
    },
    Ping,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec_json() -> serde_json::Value {
        serde_json::json!({
            "session_id": "ses_1",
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
        })
    }

    #[test]
    fn microvm_hosts_say_their_microvms_in_fields_older_peers_ignore() -> serde_json::Result<()> {
        // Older hosts say nothing of microVMs, nor of suspended sessions.
        let beat: HostHeartbeat = serde_json::from_value(serde_json::json!({
            "sessions": [{ "session_id": "ses_1", "status": "idle", "agent_seq": 4 }]
        }))?;
        assert_eq!(beat.microvms, None);
        assert_eq!(beat.capacity, None);
        assert_eq!(beat.sessions[0].suspended_since, None);
        let json = serde_json::to_value(&beat)?;
        assert!(json.get("microvms").is_none() && json.get("capacity").is_none());
        assert!(json["sessions"][0].get("suspended_since").is_none());
        // A host of the lambda driver says which of its sessions are
        // suspended, and how its microVMs are.
        let report = HostSessionReport {
            suspended_since: Some(1_000),
            ..beat.sessions[0].clone()
        };
        assert_eq!(serde_json::to_value(&report)?["suspended_since"], 1_000);
        // Settings travel to it in a message older hosts log and ignore.
        let msg: FleetToHost = serde_json::from_value(serde_json::json!({ "type": "microvms" }))?;
        assert_eq!(msg, FleetToHost::Microvms { settings: None });
        assert_eq!(
            serde_json::to_string(&FleetToHost::Microvms { settings: None })?,
            r#"{"type":"microvms"}"#
        );
        Ok(())
    }

    #[test]
    fn a_sign_in_that_failed_says_so_as_older_hosts_and_control_planes_read_it()
    -> serde_json::Result<()> {
        // From an older host: no word of the driver.
        let old: ClaudeLoginUpdate =
            serde_json::from_str(r#"{"state":"failed","error":"No room"}"#)?;
        assert_eq!(
            old,
            ClaudeLoginUpdate::Failed {
                error: "No room".into(),
                unready: None,
            }
        );
        // To an older control plane, which ignores fields it doesn't know.
        let unready = serde_json::to_value(ClaudeLoginUpdate::Failed {
            error: "Docker isn't running".into(),
            unready: Some(true),
        })?;
        assert_eq!(
            unready,
            serde_json::json!({"state": "failed", "error": "Docker isn't running", "unready": true})
        );
        assert_eq!(serde_json::to_value(old)?.get("unready"), None);
        Ok(())
    }

    #[test]
    fn a_github_access_this_version_does_not_know_reads_as_reading() -> serde_json::Result<()> {
        // What a newer control plane may send: the agent reads it as the
        // least, rather than fail the whole spec.
        let mut json = spec_json();
        json["github_access"] = serde_json::json!("merge");
        let spec: SessionSpec = serde_json::from_value(json)?;
        assert_eq!(spec.github_access, Some(GithubAccess::Read));
        let mut json = spec_json();
        json["github_access"] = serde_json::json!("triage");
        let spec: SessionSpec = serde_json::from_value(json)?;
        assert_eq!(spec.github_access, Some(GithubAccess::Triage));
        let spec: SessionSpec = serde_json::from_value(spec_json())?;
        assert_eq!(spec.github_access, None);
        Ok(())
    }

    #[test]
    fn specs_without_other_repositories_read_and_write_as_before() -> serde_json::Result<()> {
        let spec: SessionSpec = serde_json::from_value(spec_json())?;
        assert_eq!(spec.project.repos, None);
        assert_eq!(spec.credentials.github_read, None);
        let json = serde_json::to_value(&spec)?;
        assert!(json["project"].get("repos").is_none());
        assert!(json["credentials"].get("github_read").is_none());
        Ok(())
    }

    #[test]
    fn specs_say_what_to_call_the_starter() -> serde_json::Result<()> {
        // Older control planes don't say.
        let spec: SessionSpec = serde_json::from_value(spec_json())?;
        assert_eq!(spec.author_called, None);
        assert!(serde_json::to_value(&spec)?.get("author_called").is_none());
        let mut json = spec_json();
        json["author_called"] = serde_json::json!("Carl Oscar");
        let spec: SessionSpec = serde_json::from_value(json)?;
        assert_eq!(spec.author_called.as_deref(), Some("Carl Oscar"));
        Ok(())
    }

    #[test]
    fn specs_carry_other_repositories_and_a_read_token() -> serde_json::Result<()> {
        let mut json = spec_json();
        json["project"]["repos"] = serde_json::json!([
            { "owner": "acme", "name": "lib", "access": "write" },
            { "owner": "acme", "access": "read" }
        ]);
        json["credentials"]["github_read"] =
            serde_json::json!({ "token": "ghs_r", "expires_at": 2 });
        let spec: SessionSpec = serde_json::from_value(json)?;
        let repos = spec.project.repos.unwrap_or_default();
        assert_eq!(repos[0].grant().label(), "acme/lib");
        assert_eq!(repos[1].grant().label(), "acme/*");
        assert_eq!(repos[1].access, RepoAccess::Read);
        assert_eq!(
            spec.credentials.github_read.map(|c| c.token),
            Some("ghs_r".into())
        );
        Ok(())
    }

    #[test]
    fn only_co_authored_by_credits_people() -> serde_json::Result<()> {
        // An older control plane's spec: the starter's sign-in email in
        // `co_authors`, which is not consent to put it in commits.
        let mut json = spec_json();
        json["co_authors"] = serde_json::json!([{ "name": "Ada", "email": "ada@example.com" }]);
        let spec: SessionSpec = serde_json::from_value(json)?;
        assert!(spec.co_authored_by.is_empty());

        let mut json = spec_json();
        json["co_authored_by"] =
            serde_json::json!([{ "name": "Ada", "email": "1+ada@users.noreply.github.com" }]);
        let spec: SessionSpec = serde_json::from_value(json)?;
        assert_eq!(
            spec.co_authored_by[0].email,
            "1+ada@users.noreply.github.com"
        );

        // Older agents need `co_authors`; nobody to credit leaves the new field out.
        let spec: SessionSpec = serde_json::from_value(spec_json())?;
        let json = serde_json::to_value(&spec)?;
        assert_eq!(json["co_authors"], serde_json::json!([]));
        assert!(json.get("co_authored_by").is_none());
        Ok(())
    }

    #[test]
    fn tokens_kept_on_runners_are_options_older_hosts_never_see() -> serde_json::Result<()> {
        // Specs and credentials from before it, and those of other
        // connections, say nothing about it.
        let spec: SessionSpec = serde_json::from_value(spec_json())?;
        assert!(!spec.credentials.claude.on_runners);
        let json = serde_json::to_value(&spec)?;
        assert!(json["credentials"]["claude"].get("on_runners").is_none());

        let mut json = spec_json();
        json["credentials"]["claude"] = serde_json::json!({
            "id": "crd_1", "kind": "setup_token", "access_token": "",
            "scopes": ["user:inference"], "on_runners": true
        });
        let spec: SessionSpec = serde_json::from_value(json)?;
        assert!(spec.credentials.claude.on_runners);
        assert_eq!(
            spec.credentials.claude.kind,
            ClaudeCredentialKind::SetupToken
        );

        // Hellos and heartbeats of older hosts have none; newer ones say
        // whether they keep one, and since when, never what it is.
        let hello: HostHello = serde_json::from_value(serde_json::json!({
            "protocol": 1, "version": "0.21.0", "hostname": "mini", "os": "macos",
            "arch": "aarch64", "cpus": 8, "memory_mb": 16384, "drivers": [], "driver": "apple",
            "capacity": 4, "labels": [], "sessions": []
        }))?;
        assert_eq!(hello.claude_token, None);
        let beat: HostHeartbeat = serde_json::from_value(serde_json::json!({ "sessions": [] }))?;
        assert_eq!(beat.claude_token, None);
        // Nor do they say their drivers again; newer ones do once they change.
        assert_eq!(beat.drivers, None);
        assert!(serde_json::to_value(&beat)?.get("drivers").is_none());
        let beat = HostHeartbeat {
            claude_token: Some(RunnerClaudeToken::default()),
            ..beat
        };
        assert_eq!(
            serde_json::to_value(&beat)?["claude_token"],
            serde_json::json!({})
        );
        let kept = RunnerClaudeToken {
            saved_at: Some(1_800_000_000_000),
        };
        assert!(kept.kept() && !RunnerClaudeToken::default().kept());
        assert_eq!(
            serde_json::to_value(kept)?,
            serde_json::json!({ "saved_at": 1_800_000_000_000_i64 })
        );
        Ok(())
    }

    #[test]
    fn welcomes_say_the_control_planes_version_and_hellos_whether_hosts_update_as_options()
    -> serde_json::Result<()> {
        // From a control plane before it, and to a host before it, which
        // ignores what it doesn't know.
        let runner = serde_json::json!({ "id": "rnr_1", "name": "mini" });
        let msg: FleetToHost = serde_json::from_value(serde_json::json!({
            "type": "welcome", "runner": runner, "heartbeat_secs": 15, "server_time": 1
        }))?;
        let FleetToHost::Welcome { version, .. } = &msg else {
            panic!("expected a welcome");
        };
        assert_eq!(version, &None);
        assert!(serde_json::to_value(&msg)?.get("version").is_none());
        let msg = FleetToHost::Welcome {
            runner: serde_json::from_value(runner.clone())?,
            heartbeat_secs: 15,
            server_time: 1,
            version: Some("0.22.0".into()),
            pending: None,
        };
        assert_eq!(serde_json::to_value(&msg)?["version"], "0.22.0");
        assert!(serde_json::to_value(&msg)?.get("pending").is_none());
        // A runner that waits for approval is told so; a host from before
        // enrollment tokens reads it as any other welcome.
        let msg = FleetToHost::Welcome {
            runner: serde_json::from_value(runner)?,
            heartbeat_secs: 15,
            server_time: 1,
            version: Some("0.28.0".into()),
            pending: Some(PendingApproval {
                workspace: "Acme".into(),
                until: 2,
                owner: None,
            }),
        };
        let json = serde_json::to_value(&msg)?;
        assert_eq!(
            json["pending"],
            serde_json::json!({ "workspace": "Acme", "until": 2 })
        );
        // One that is a member's, for their own sessions, waits for them;
        // what a control plane before it sends reads as an admin's to
        // approve.
        let theirs: PendingApproval = serde_json::from_value(
            serde_json::json!({ "workspace": "Acme", "until": 2, "owner": "Ada" }),
        )?;
        assert_eq!(theirs.owner.as_deref(), Some("Ada"));
        let before: PendingApproval =
            serde_json::from_value(serde_json::json!({ "workspace": "Acme", "until": 2 }))?;
        assert_eq!(before.owner, None);
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Older {
            Welcome {
                runner: RunnerRef,
                version: Option<String>,
            },
        }
        let Older::Welcome { runner, version } = serde_json::from_value(json)?;
        assert_eq!(
            (runner.name.as_str(), version.as_deref()),
            ("mini", Some("0.28.0"))
        );

        let mut hello: HostHello = serde_json::from_value(serde_json::json!({
            "protocol": 1, "version": "0.21.0", "hostname": "mini", "os": "macos",
            "arch": "aarch64", "cpus": 8, "memory_mb": 16384, "drivers": [], "driver": "apple",
            "capacity": 4, "labels": [], "sessions": []
        }))?;
        assert_eq!(hello.auto_update, None);
        assert!(serde_json::to_value(&hello)?.get("auto_update").is_none());
        hello.auto_update = Some(false);
        assert_eq!(serde_json::to_value(&hello)?["auto_update"], false);
        Ok(())
    }

    #[test]
    fn credentials_messages_add_the_read_token_as_an_option() -> serde_json::Result<()> {
        // From a control plane that sends one token.
        let msg: FleetToHost = serde_json::from_value(serde_json::json!({
            "type": "credential", "request_id": "r1",
            "github": { "token": "ghs_w", "expires_at": 1 }
        }))?;
        let FleetToHost::Credential { github_read, .. } = &msg else {
            panic!("expected a credential");
        };
        assert_eq!(github_read, &None);
        let json = serde_json::to_value(&msg)?;
        assert!(json.get("github_read").is_none());
        Ok(())
    }
}
