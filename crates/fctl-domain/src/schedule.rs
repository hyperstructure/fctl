//! Choosing a runner for a session.

use crate::image::{HostImages, ImageWant};
use crate::size::{self, Want};
use fctl_proto::runner::{DriverInfo, SandboxLimits, SandboxSize};
use serde::{Deserialize, Serialize};

/// A runner as the scheduler sees it.
#[derive(Clone, Debug)]
pub struct Slot<'a> {
    pub id: &'a str,
    /// What people call it, as a session that waits for it says.
    pub name: &'a str,
    pub online: bool,
    pub enabled: bool,
    /// It runs the sessions of the session's workspace.
    pub serves: bool,
    pub capacity: u32,
    pub active: u32,
    pub labels: &'a [String],
    /// What it gives each sandbox. `None` (older hosts) takes any size.
    pub sandbox: Option<SandboxLimits>,
    /// It drains: no new session starts on it, but the sessions whose
    /// sandboxes it has still resume there.
    pub draining: bool,
    /// Its disk is below the free space it keeps ([`crate::disk`]): as
    /// while it drains, only the sessions whose sandboxes it has start on
    /// it, since they need no new one.
    pub low_disk: bool,
    /// The images it runs and builds.
    pub images: HostImages<'a>,
    /// Its host runs review agents' sessions (`fctl_proto::runner::FEATURE_REVIEWS`).
    pub reviews: bool,
    /// Why the driver its host uses can't start sandboxes now, as its host
    /// last said ([`driver_problem`]); `None` while it can, and for hosts
    /// that don't keep saying (`fctl_proto::runner::FEATURE_DRIVERS`). Such
    /// a runner takes no session, not even a resume into the sandbox it
    /// has, as if it were offline.
    pub unready: Option<Unready<'a>>,
    /// Its pool packs sessions (`fctl_proto::api::Placement::Packed`):
    /// among the runners that could take a session, it takes it when it is
    /// the busiest with room, and only once no runner that spreads them
    /// can ([`pick`]).
    pub packed: bool,
    /// It takes the sessions it could run before the other runners that
    /// could: a runner of AWS Lambda microVMs whose settings say so
    /// (`fctl_proto::microvm::MicrovmSettings::first`).
    pub first: bool,
}

/// Why a runner's driver can't start sandboxes now.
#[derive(Clone, Copy, Debug)]
pub struct Unready<'a> {
    /// The driver its host uses: `docker`, say.
    pub driver: &'a str,
    /// Why, as its host says: `the Docker daemon isn't running`.
    pub why: &'a str,
}

/// A runner that would take a session once its driver is ready.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitsForDriver {
    pub name: String,
    pub driver: String,
    pub why: String,
}

impl WaitsForDriver {
    fn of(slot: &Slot) -> Option<Self> {
        slot.unready.map(|u| Self {
            name: slot.name.to_owned(),
            driver: u.driver.to_owned(),
            why: u.why.trim().trim_end_matches('.').to_owned(),
        })
    }
}

/// The runner that keeps a session's sandbox from an earlier run: there,
/// Claude continues the same conversation, with the work it left in the
/// sandbox.
#[derive(Clone, Copy, Debug)]
pub struct Home<'a> {
    pub id: &'a str,
    pub name: &'a str,
    /// Whether the session waits for it while it runs as many sessions as
    /// it may, rather than starting elsewhere in a new sandbox.
    pub wait: bool,
}

/// Why no runner takes a session now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait {
    /// No runner is online.
    NoRunner,
    /// Runners are online, but none of them runs its workspace's sessions.
    Workspace,
    /// Runners of its workspace are online, but none has every label its
    /// project asks for (`ProjectSettings::runner_labels`).
    Labels { labels: Vec<String> },
    /// The runners that could take it run as many sessions as they may.
    Busy,
    /// The runner that keeps its sandbox runs as many sessions as it may.
    Home { name: String },
    /// Every online runner that could take it drains.
    Draining,
    /// Every online runner that could take it is low on disk, or drains
    /// (`draining`: some do).
    LowDisk { draining: bool },
    /// No online runner gives a sandbox this many CPUs or this much memory.
    TooBig {
        /// The part of its size no runner gives (`None`: some runner gives it).
        cpus: Option<u32>,
        memory_mb: Option<u32>,
        /// The most CPUs, and the most memory, any one runner gives.
        most: SandboxSize,
    },
    /// Runners give its CPUs and runners give its memory, but none gives both.
    NoneGivesBoth { cpus: u32, memory_mb: u32 },
    /// No online runner runs the image its project chose.
    Image { image: String },
    /// No online runner builds images from its project's repository.
    Build { repo: String },
    /// It is a review agent's session, and no online runner of its
    /// workspace runs a version of fctl that has review agents.
    Reviews,
    /// The online runners that would take it can't start sandboxes until
    /// their driver is ready: Docker isn't running there, say.
    Driver { runners: Vec<WaitsForDriver> },
}

impl Wait {
    /// Why, in a word, as demand counts sessions that wait
    /// (`fctl_proto::api::PoolWaiting::reasons`) and the queue keeps it.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::NoRunner => "no_runner",
            Self::Workspace => "workspace",
            Self::Labels { .. } => "labels",
            Self::Busy => "busy",
            Self::Home { .. } => "home",
            Self::Draining => "draining",
            Self::LowDisk { .. } => "low_disk",
            Self::TooBig { .. } | Self::NoneGivesBoth { .. } => "too_big",
            Self::Image { .. } => "image",
            Self::Build { .. } => "build",
            Self::Reviews => "reviews",
            Self::Driver { .. } => "driver",
        }
    }

    /// What the queued session says.
    pub fn reason(&self) -> String {
        match self {
            Self::NoRunner | Self::Busy => "Waiting for a runner".into(),
            Self::Workspace => {
                "Waiting for a runner: none of this workspace's runners is online".into()
            }
            Self::Labels { labels } => format!(
                "Waiting for a runner with {}: none of the ones online has {}",
                crate::pools::labels_words(labels),
                if labels.len() == 1 { "it" } else { "them all" }
            ),
            Self::Home { name } => format!("Waiting for {name}, which has this session's sandbox"),
            Self::Draining => "Waiting for a runner: the ones online are draining".into(),
            Self::LowDisk { draining: false } => {
                "Waiting for a runner: the ones online are low on disk".into()
            }
            Self::LowDisk { draining: true } => {
                "Waiting for a runner: the ones online are draining or low on disk".into()
            }
            Self::TooBig {
                cpus,
                memory_mb,
                most,
            } => {
                let asked = parts(*cpus, *memory_mb, " of memory");
                let most = parts(
                    cpus.map(|_| most.cpus),
                    memory_mb.map(|_| most.memory_mb),
                    "",
                );
                if asked.is_empty() {
                    "No runner can give this session its sandbox size".into()
                } else {
                    format!("No runner can give this session {asked} (the most is {most})")
                }
            }
            Self::NoneGivesBoth { cpus, memory_mb } => format!(
                "No runner can give this session both {} and {} of memory",
                size::cpus(*cpus),
                size::memory((*memory_mb).into())
            ),
            Self::Image { image } => format!("No runner allows this project's image, {image}"),
            Self::Build { repo } => format!("No runner builds this project's image from {repo}"),
            Self::Reviews => "Waiting for a runner that runs review agents: the ones online run an older fctl. Update them with `fctl self update`.".into(),
            Self::Driver { runners } => match &runners[..] {
                [] => Self::NoRunner.reason(),
                [one] => format!(
                    "Waiting for {}, whose {} driver isn't ready: {}",
                    one.name, one.driver, one.why
                ),
                all => format!(
                    "Waiting for a runner: the drivers of the ones that could take it aren't ready ({})",
                    all.iter()
                        .map(|r| format!("{}: {}", r.name, r.why))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            },
        }
    }

    /// Whether no runner of those it looked at could run the session
    /// however long it waited, as for a session that some runners couldn't
    /// start, which it tries no more ([`Tried`]): none of the others online
    /// runs its workspace's sessions for its person, has its labels, runs
    /// review agents, its image or gives its size. Unless the labels are
    /// its project's for now only (`labels_fall_back`): once it has waited
    /// as long as its project lets it, any runner takes it. Runners that
    /// are busy, drain, are low on disk or whose driver isn't ready may
    /// take it later, so it waits for them.
    pub fn rules_out(&self, labels_fall_back: bool) -> bool {
        match self {
            Self::NoRunner
            | Self::Workspace
            | Self::Reviews
            | Self::Image { .. }
            | Self::Build { .. }
            | Self::TooBig { .. }
            | Self::NoneGivesBoth { .. } => true,
            Self::Labels { .. } => !labels_fall_back,
            Self::Busy
            | Self::Home { .. }
            | Self::Draining
            | Self::LowDisk { .. }
            | Self::Driver { .. } => false,
        }
    }

    /// Why no runner takes a session that wants `image`.
    fn image(image: &ImageWant) -> Self {
        match image {
            ImageWant::Build(repo) => Self::Build {
                repo: repo.full_name(),
            },
            ImageWant::Image(image) => Self::Image {
                image: image.clone(),
            },
            // Every runner runs its own image.
            ImageWant::Default => Self::NoRunner,
        }
    }
}

/// `16 CPUs and 32 GiB of memory`, or either part.
fn parts(cpus: Option<u32>, memory_mb: Option<u32>, memory_suffix: &str) -> String {
    let cpus = cpus.map(size::cpus);
    let memory = memory_mb.map(|m| format!("{}{memory_suffix}", size::memory(m.into())));
    cpus.into_iter()
        .chain(memory)
        .collect::<Vec<_>>()
        .join(" and ")
}

/// The online runner with a free slot that has every required label, runs
/// or builds the image the session wants, gives a sandbox the size it
/// wants, can start sandboxes now (its driver is ready) and, for a review
/// agent's session (`review`), runs review agents: of those, the least
/// loaded runner that spreads sessions, else the busiest one that packs
/// them ([`Slot::packed`], [`placed_before`]). Ties go to the runner listed
/// first.
///
/// A session's `home` comes first when it is online and could take it, also
/// while it drains or is low on disk: with a free slot it gets the session,
/// and without one the session waits for it if `home.wait` says so. Other
/// runners that drain or are low on disk take no sessions. A home whose
/// driver isn't ready counts as offline: the session starts elsewhere when
/// it can, and otherwise waits for a runner whose driver is.
pub fn pick<'a>(
    slots: &'a [Slot<'a>],
    required_labels: &[String],
    want: Want,
    image: &ImageWant,
    home: Option<Home<'_>>,
    review: bool,
) -> Result<&'a Slot<'a>, Wait> {
    let online: Vec<&Slot> = slots.iter().filter(|s| s.online && s.enabled).collect();
    if online.is_empty() {
        return Err(Wait::NoRunner);
    }
    let online: Vec<&Slot> = online.into_iter().filter(|s| s.serves).collect();
    if online.is_empty() {
        return Err(Wait::Workspace);
    }
    let online: Vec<&Slot> = online
        .into_iter()
        .filter(|s| has_labels(s, required_labels))
        .collect();
    if online.is_empty() {
        return Err(Wait::Labels {
            labels: required_labels.to_vec(),
        });
    }
    let online: Vec<&Slot> = online
        .into_iter()
        .filter(|s| !review || s.reviews)
        .collect();
    if online.is_empty() {
        return Err(Wait::Reviews);
    }
    let online: Vec<&Slot> = online
        .into_iter()
        .filter(|s| s.images.takes(image))
        .collect();
    if online.is_empty() {
        return Err(Wait::image(image));
    }
    // A home that would take it once its driver is ready, which a session
    // that waits names too.
    let mut home_unready = None;
    if let Some(home) = home
        && let Some(slot) = online
            .iter()
            .copied()
            .find(|s| s.id == home.id && s.sandbox.is_none_or(|l| want.fits(&l)))
    {
        if slot.unready.is_some() {
            home_unready = WaitsForDriver::of(slot);
        } else if slot.active < slot.capacity {
            return Ok(slot);
        } else if home.wait {
            return Err(Wait::Home {
                name: home.name.to_owned(),
            });
        }
    }
    let open: Vec<&Slot> = online
        .iter()
        .copied()
        .filter(|s| !s.draining && !s.low_disk)
        .collect();
    if open.is_empty() {
        if let Some(home) = home_unready {
            return Err(Wait::Driver {
                runners: vec![home],
            });
        }
        let draining = online.iter().any(|s| s.draining);
        return Err(if online.iter().all(|s| s.draining) {
            Wait::Draining
        } else {
            Wait::LowDisk { draining }
        });
    }
    let fitting: Vec<&Slot> = open
        .iter()
        .copied()
        .filter(|s| s.sandbox.is_none_or(|l| want.fits(&l)))
        .collect();
    if fitting.is_empty() {
        return Err(too_big(&open, want));
    }
    let ready: Vec<&Slot> = fitting
        .iter()
        .copied()
        .filter(|s| s.unready.is_none())
        .collect();
    if ready.is_empty() {
        let mut runners: Vec<WaitsForDriver> = fitting
            .iter()
            .filter_map(|s| WaitsForDriver::of(s))
            .collect();
        if let Some(home) = home_unready
            && !runners.contains(&home)
        {
            runners.insert(0, home);
        }
        return Err(Wait::Driver { runners });
    }
    ready
        .into_iter()
        .filter(|s| s.active < s.capacity)
        .min_by(|a, b| placed_before(a, b))
        .ok_or(Wait::Busy)
}

/// Which of two runners that could both take a session takes it first: one
/// whose settings say it goes first ([`Slot::first`]), then one that
/// spreads sessions before one that packs them, so that a fixed fleet
/// runs what it can before a pool that grows adds machines; of two that
/// spread, the less loaded; of two that pack, the busier, so that its
/// other runners empty out and can go. Load is active sessions over
/// capacity.
pub fn placed_before(a: &Slot<'_>, b: &Slot<'_>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.first, b.first) {
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        _ => {}
    }
    match (a.packed, b.packed) {
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        (packed, _) => {
            // active/capacity without floats: a.active * b.cap vs b.active * a.cap.
            let la = u64::from(a.active) * u64::from(b.capacity.max(1));
            let lb = u64::from(b.active) * u64::from(a.capacity.max(1));
            if packed { lb.cmp(&la) } else { la.cmp(&lb) }
        }
    }
}

/// Whether `slot` has every one of `labels`.
pub fn has_labels(slot: &Slot<'_>, labels: &[String]) -> bool {
    labels.iter().all(|l| slot.labels.contains(l))
}

/// Whether `slot` could run a session that wants `want` and `image` (a
/// review agent's: `review`) and needs `labels` now, its free slots aside,
/// as [`pick`] judges it: online, running the session's workspace's
/// sessions for its person, with the labels, its image and a sandbox its
/// size, with its driver ready. As the runner that keeps the session's
/// sandbox (`home`), it takes the session back even while it drains or is
/// low on disk; another runner takes it only while it does neither.
pub fn could_run(
    slot: &Slot<'_>,
    labels: &[String],
    want: Want,
    image: &ImageWant,
    review: bool,
    home: bool,
) -> bool {
    slot.online
        && slot.enabled
        && slot.serves
        && has_labels(slot, labels)
        && (!review || slot.reviews)
        && slot.images.takes(image)
        && slot.sandbox.is_none_or(|l| want.fits(&l))
        && slot.unready.is_none()
        && (home || !(slot.draining || slot.low_disk))
}

/// Why no online runner fits `want` (all of them report limits).
fn too_big(online: &[&Slot], want: Want) -> Wait {
    let limits = || online.iter().filter_map(|s| s.sandbox);
    let most = SandboxSize {
        cpus: limits().map(|l| l.max.cpus).max().unwrap_or(0),
        memory_mb: limits().map(|l| l.max.memory_mb).max().unwrap_or(0),
    };
    let cpus = want.cpus.filter(|&c| c > most.cpus);
    let memory_mb = want.memory_mb.filter(|&m| m > most.memory_mb);
    match (cpus, memory_mb, want.cpus, want.memory_mb) {
        (None, None, Some(cpus), Some(memory_mb)) => Wait::NoneGivesBoth { cpus, memory_mb },
        _ => Wait::TooBig {
            cpus,
            memory_mb,
            most,
        },
    }
}

/// Whether a runner of a session's workspace runs the session, by whose
/// sessions it runs there and whom the session runs as. `owner` registered
/// the runner, and `personal` says it runs only their sessions in the
/// workspace (they added it for their own). `person` owns the Claude
/// connection the session runs on, and with `own_runners` keeps their
/// sessions in the workspace on runners they registered, as they do too
/// when that connection's token is kept on their runners ([`only_theirs`]).
pub fn runs_for(
    owner: Option<&str>,
    personal: bool,
    person: Option<&str>,
    own_runners: bool,
) -> bool {
    let theirs = person.is_some() && owner == person;
    theirs || !(personal || own_runners)
}

/// Whether the driver a runner's host uses (`driver`) is ready, as the host
/// last said of its `drivers`: Docker answers it, say. Hosts that don't
/// list it count as ready.
pub fn driver_ready(driver: &str, drivers: &[DriverInfo]) -> bool {
    driver_problem(driver, drivers).is_none()
}

/// Why the driver a runner's host uses (`driver`) can't start sandboxes, as
/// the host last said of its `drivers`; `None` while it can, and when they
/// don't list it.
pub fn driver_problem<'a>(driver: &str, drivers: &'a [DriverInfo]) -> Option<&'a str> {
    drivers
        .iter()
        .find(|d| d.name == driver && !d.available)
        .map(|d| {
            d.detail
                .as_deref()
                .filter(|why| !why.trim().is_empty())
                .unwrap_or("not available")
        })
}

/// Whether a session runs only on its person's runners: they keep their
/// sessions in its workspace on runners they registered (`own_runners`),
/// or the Claude connection it runs on keeps its token on their runners
/// (`on_runners`), which no one else's runner has. Pass it to [`runs_for`]
/// as `own_runners`.
pub fn only_theirs(own_runners: bool, on_runners: bool) -> bool {
    own_runners || on_runners
}

/// A runner that couldn't start a session: it declined it, or took it and
/// couldn't make or start its sandbox (an image it can't pull, a sandbox
/// that doesn't start) and handed it back. Until the session starts, it
/// goes to the runners it hasn't tried, and it fails once none of those
/// could run it ([`Wait::rules_out`]), saying why each couldn't
/// ([`couldnt_start`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tried {
    pub runner_id: String,
    /// What people call it.
    pub name: String,
    /// Why it couldn't, as its host said.
    pub reason: String,
}

/// The most of a runner's reason a session says, of each runner it tried.
const SAID_MAX: usize = 1000;

/// The runners a session tried, with `runner` last: each once, with what
/// it said last.
pub fn tried_on(mut tried: Vec<Tried>, runner: Tried) -> Vec<Tried> {
    tried.retain(|t| t.runner_id != runner.runner_id);
    tried.push(runner);
    tried
}

/// What a host says as it declines a session because it runs as many
/// sessions as it may ([`passes`]).
pub const AT_CAPACITY: &str = "the host is at capacity";

/// How what a host says ends as it declines a session for want of disk
/// ([`low_on_disk`]).
const FOR_DISK: &str = " (min_free_disk_gb in its host.toml)";

/// What a host says as it declines a session that needs a new sandbox
/// while it is low on disk: runner `runner` has `below`
/// ([`crate::disk::below`]) ([`passes`]).
pub fn low_on_disk(runner: &str, below: &str) -> String {
    format!("{runner} has {below}{FOR_DISK}")
}

/// Whether a runner declined a session, as its host said (`reason`), for
/// something that passes: it ran as many sessions as it may
/// ([`AT_CAPACITY`]) or was low on disk ([`low_on_disk`]), which the
/// control plane learns only from heartbeats, 15 s apart. Such a runner
/// may take it later, as [`Wait::rules_out`] has it, so it isn't one that
/// couldn't start the session ([`Tried`]): the session tries again in a
/// while. Hosts of every version say these words.
pub fn passes(reason: &str) -> bool {
    reason == AT_CAPACITY || reason.ends_with(FOR_DISK)
}

/// What a session says as it goes back to the queue to start on another
/// runner, after `runner` couldn't start it.
pub fn tries_another(runner: &Tried) -> String {
    format!(
        "It couldn't start on {}, so it tries another runner: {}",
        runner.name,
        said(&runner.reason)
    )
}

/// Why a session that couldn't start on the runners it `tried` waits: why
/// it waits now (`waits`, [`Wait::reason`]), and where it couldn't start.
pub fn waits_after(waits: &str, tried: &[Tried]) -> String {
    if tried.is_empty() {
        return waits.to_owned();
    }
    format!(
        "{}. It couldn't start on {}",
        waits.trim().trim_end_matches('.'),
        names(tried)
    )
}

/// Why a session fails that couldn't start on the runners it `tried`, and
/// that no other runner could run: each one's reason, under its name, or
/// the reason they all gave.
pub fn couldnt_start(tried: &[Tried]) -> String {
    match tried {
        [] => "Couldn't start on a runner".into(),
        [one, ..] if tried.iter().all(|t| said(&t.reason) == said(&one.reason)) => {
            format!("Couldn't start on {}: {}", names(tried), said(&one.reason))
        }
        all => {
            let each: Vec<String> = all
                .iter()
                .map(|t| format!("On {}: {}", t.name, said(&t.reason)))
                .collect();
            format!("Couldn't start on {}. {}", names(all), each.join(". "))
        }
    }
}

/// A runner's reason as a session says it, in a sentence of its own.
fn said(reason: &str) -> String {
    let reason = reason.trim().trim_end_matches('.').trim_end();
    if reason.is_empty() {
        return "it declined the session".into();
    }
    crate::hooks::clip(reason, SAID_MAX)
}

/// `studio`, `studio or laptop`, `studio, laptop or mini`.
fn names(tried: &[Tried]) -> String {
    match tried {
        [] => String::new(),
        [one] => one.name.clone(),
        [rest @ .., last] => format!(
            "{} or {}",
            rest.iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            last.name
        ),
    }
}

/// A runner that may run someone's Claude sign-in, as
/// [`login_runner`] sees it.
#[derive(Clone, Copy, Debug)]
pub struct LoginRunner<'a> {
    pub id: &'a str,
    pub online: bool,
    /// Its driver is ready, as its host last said ([`driver_ready`]).
    pub ready: bool,
}

/// The runner a Claude sign-in goes to, of `runners` in the order to try
/// them (the person's own first), passing over those it went to and that
/// found their driver not ready (`tried`): the first online one whose
/// driver is ready. When none is, at first (`tried` empty) the first
/// online one, which fails it saying why; after a runner found its driver
/// not ready, none: the sign-in fails with that runner's reason.
pub fn login_runner<'a>(runners: &[LoginRunner<'a>], tried: &[&str]) -> Option<&'a str> {
    let mut left = runners
        .iter()
        .filter(|r| r.online && !tried.contains(&r.id))
        .peekable();
    let first = left.peek().map(|r| r.id);
    match left.find(|r| r.ready) {
        Some(r) => Some(r.id),
        None if tried.is_empty() => first,
        None => None,
    }
}

/// Why a session waits whose Claude token its person keeps on their
/// runners, when no online runner of its workspace takes it
/// ([`Wait::Workspace`]): only their runners that keep the token
/// (`fctl_proto::runner::RunnerClaudeToken`) take it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenWait {
    /// None of their runners runs the workspace's sessions.
    NoRunner,
    /// Theirs run them, but none of those is online.
    Offline,
    /// Of theirs online, none keeps the token. `old`: some of them run an
    /// fctl too old to keep one.
    NoToken { old: bool },
}

impl TokenWait {
    /// What the queued session says, naming its person (`name`).
    pub fn reason(&self, name: &str) -> String {
        let name = match name.trim() {
            "" => "its person",
            name => name,
        };
        match self {
            Self::NoRunner => format!(
                "Waiting for one of {name}'s runners: their Claude token is kept on their runners, and none of those runs this workspace's sessions yet. They add one on its Runners tab."
            ),
            Self::Offline => format!(
                "Waiting for one of {name}'s runners: their Claude token is kept on their runners, and none of those is online"
            ),
            Self::NoToken { old: false } => format!(
                "Waiting for one of {name}'s runners that keeps their Claude token: the ones online keep none. `fctl host claude set-token` on one of them keeps it there."
            ),
            Self::NoToken { old: true } => format!(
                "Waiting for one of {name}'s runners that keeps their Claude token: the ones online keep none, and some run an fctl too old to keep one. Update them with `fctl self update`, then run `fctl host claude set-token` on one."
            ),
        }
    }
}

/// Why a session waits when no online runner of its workspace takes it
/// ([`Wait::Workspace`]). `own`: the name of the person it runs as, when
/// they keep their sessions in the workspace on their own runners.
/// `takes`: one of the workspace's runners that is offline now would take
/// it; `any`: the workspace has runners at all; `others_online`: some that
/// run only their owners' sessions are online; `waiting`: runners that
/// enrolled in it wait for its admins' approval, and would take it once
/// approved.
pub fn no_runner_takes(
    own: Option<&str>,
    takes: bool,
    any: bool,
    others_online: bool,
    waiting: bool,
) -> String {
    match own.map(str::trim) {
        Some(name) => {
            let name = if name.is_empty() { "its person" } else { name };
            if takes {
                format!(
                    "Waiting for one of {name}'s runners: their sessions in this workspace run only on their own, and none of those is online"
                )
            } else {
                format!(
                    "Waiting for one of {name}'s runners: their sessions in this workspace run only on their own, and none of theirs runs its sessions yet. They add one on its Runners tab."
                )
            }
        }
        None if takes && others_online => "Waiting for a runner: the ones online here run only their owners' sessions, and the others are offline".into(),
        None if takes => Wait::Workspace.reason(),
        None if waiting => "Waiting for a runner: one that enrolled in this workspace waits for its admins' approval on its Runners tab".into(),
        None if any => "Waiting for a runner: this workspace's runners run only their owners' sessions. Its admins add one for everyone's on its Runners tab.".into(),
        None => "Waiting for a runner: this workspace has none yet. Its admins add one on its Runners tab.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot<'a>(id: &'a str, capacity: u32, active: u32, labels: &'a [String]) -> Slot<'a> {
        Slot {
            id,
            name: id,
            online: true,
            enabled: true,
            serves: true,
            capacity,
            active,
            labels,
            sandbox: None,
            draining: false,
            low_disk: false,
            images: HostImages::default(),
            reviews: false,
            unready: None,
            packed: false,
            first: false,
        }
    }

    fn limits(max_cpus: u32, max_memory_mb: u32) -> Option<SandboxLimits> {
        Some(SandboxLimits {
            default: SandboxSize {
                cpus: 4.min(max_cpus),
                memory_mb: 8192.min(max_memory_mb),
            },
            max: SandboxSize {
                cpus: max_cpus,
                memory_mb: max_memory_mb,
            },
        })
    }

    fn memory(mb: u32) -> Want {
        Want {
            cpus: None,
            memory_mb: Some(mb),
        }
    }

    #[test]
    fn a_sign_in_goes_to_a_ready_runner_and_on_to_the_next_when_its_driver_stopped() {
        let r = |id, online, ready| LoginRunner { id, online, ready };
        let runners = [
            r("rnr_off", false, true),
            r("rnr_mine", true, false),
            r("rnr_studio", true, true),
            r("rnr_theirs", true, true),
        ];
        // At first: the first online one whose driver is ready…
        assert_eq!(login_runner(&runners, &[]), Some("rnr_studio"));
        // …else the first online one, which says why it can't.
        let none_ready = [r("rnr_off", false, true), r("rnr_mine", true, false)];
        assert_eq!(login_runner(&none_ready, &[]), Some("rnr_mine"));
        assert_eq!(login_runner(&[r("rnr_off", false, true)], &[]), None);
        // Its driver turned out not to be ready: the next ready one…
        assert_eq!(login_runner(&runners, &["rnr_studio"]), Some("rnr_theirs"));
        // …and none when no other is, so that it fails with that reason.
        assert_eq!(login_runner(&runners, &["rnr_studio", "rnr_theirs"]), None);
        assert_eq!(login_runner(&none_ready, &["rnr_mine"]), None);
    }

    #[test]
    fn picks_least_loaded() {
        let none: Vec<String> = vec![];
        let gpu = vec!["gpu".to_string()];
        let slots = vec![
            slot("a", 4, 2, &none),
            slot("b", 8, 2, &gpu),
            Slot {
                online: false,
                ..slot("c", 8, 0, &none)
            },
            slot("d", 1, 1, &none),
        ];
        let any = Want::default();
        assert_eq!(
            pick(&slots, &[], any, &ImageWant::Default, None, false).map(|s| s.id),
            Ok("b")
        );
        assert_eq!(
            pick(&slots, &gpu, any, &ImageWant::Default, None, false).map(|s| s.id),
            Ok("b")
        );
        assert_eq!(
            pick(&slots[2..3], &[], any, &ImageWant::Default, None, false).map(|s| s.id),
            Err(Wait::NoRunner)
        );
        assert_eq!(
            pick(&slots[3..], &[], any, &ImageWant::Default, None, false).map(|s| s.id),
            Err(Wait::Busy)
        );
    }

    #[test]
    fn a_project_that_asks_for_labels_waits_for_a_runner_with_them_all() {
        let none: Vec<String> = vec![];
        let gpu = vec!["gpu".to_string()];
        let gpu_large = vec!["gpu".to_string(), "large".to_string()];
        let slots = vec![
            slot("plain", 4, 0, &none),
            slot("gpu-small", 4, 3, &gpu),
            Slot {
                online: false,
                ..slot("gpu-large", 4, 0, &gpu_large)
            },
        ];
        let any = Want::default();
        // Only the runner with the label, busier as it is.
        assert_eq!(
            pick(&slots, &gpu, any, &ImageWant::Default, None, false).map(|s| s.id),
            Ok("gpu-small")
        );
        // Every label: the one that has both is offline.
        let wait = pick(&slots, &gpu_large, any, &ImageWant::Default, None, false)
            .map(|s| s.id)
            .err();
        assert_eq!(
            wait,
            Some(Wait::Labels {
                labels: gpu_large.clone()
            })
        );
        assert_eq!(
            wait.map(|w| (w.kind(), w.reason())),
            Some((
                "labels",
                "Waiting for a runner with the labels gpu and large: none of the ones online has them all".into()
            ))
        );
        assert_eq!(
            Wait::Labels {
                labels: gpu.clone()
            }
            .reason(),
            "Waiting for a runner with the label gpu: none of the ones online has it"
        );
        // A home without the labels doesn't take it back.
        assert_eq!(
            pick(
                &slots,
                &gpu,
                any,
                &ImageWant::Default,
                Some(Home {
                    id: "plain",
                    name: "plain",
                    wait: true
                }),
                false
            )
            .map(|s| s.id),
            Ok("gpu-small")
        );
        assert!(could_run(
            &slots[1],
            &gpu,
            any,
            &ImageWant::Default,
            false,
            false
        ));
        assert!(!could_run(
            &slots[0],
            &gpu,
            any,
            &ImageWant::Default,
            false,
            false
        ));
    }

    #[test]
    fn runners_that_go_first_take_what_they_can_before_the_others() {
        let none: [String; 0] = [];
        let fleet = slot("fleet", 4, 0, &none);
        let microvms = Slot {
            first: true,
            ..slot("microvms", 20, 12, &none)
        };
        assert_eq!(placed_before(&microvms, &fleet), std::cmp::Ordering::Less);
        assert_eq!(
            placed_before(&fleet, &microvms),
            std::cmp::Ordering::Greater
        );
        // Of two that go first, as any two.
        let other = Slot {
            first: true,
            ..slot("other", 20, 2, &none)
        };
        assert_eq!(placed_before(&other, &microvms), std::cmp::Ordering::Less);
    }

    #[test]
    fn packed_pools_fill_their_busiest_runner_after_the_runners_that_spread() {
        let none: Vec<String> = vec![];
        let packed = |id, capacity, active| Slot {
            packed: true,
            ..slot(id, capacity, active, &none)
        };
        let any = Want::default();
        let pick_one = |slots: &[Slot]| {
            pick(slots, &[], any, &ImageWant::Default, None, false)
                .map(|s| s.id.to_owned())
                .ok()
        };
        // The busiest with room, not the emptiest.
        let pool = [packed("a", 4, 1), packed("b", 4, 3), packed("c", 4, 0)];
        assert_eq!(pick_one(&pool).as_deref(), Some("b"));
        // Full ones are passed over.
        let pool = [packed("a", 4, 1), packed("b", 4, 4), packed("c", 4, 0)];
        assert_eq!(pick_one(&pool).as_deref(), Some("a"));
        // Busier by share of capacity: 3 of 8 is less than 2 of 4.
        let pool = [packed("big", 8, 3), packed("small", 4, 2)];
        assert_eq!(pick_one(&pool).as_deref(), Some("small"));
        // An empty pool takes it on the first runner listed.
        let pool = [packed("a", 4, 0), packed("b", 4, 0)];
        assert_eq!(pick_one(&pool).as_deref(), Some("a"));
        // Runners that spread take it first, the least loaded of them.
        let mixed = [
            packed("pool", 4, 3),
            slot("fixed-busy", 4, 3, &none),
            slot("fixed", 4, 1, &none),
        ];
        assert_eq!(pick_one(&mixed).as_deref(), Some("fixed"));
        let mixed = [
            packed("pool", 4, 3),
            slot("fixed", 4, 4, &none),
            packed("pool-2", 4, 1),
        ];
        assert_eq!(pick_one(&mixed).as_deref(), Some("pool"));
        // A resume still goes back to its sandbox, whatever the placement.
        assert_eq!(
            pick(
                &mixed,
                &[],
                any,
                &ImageWant::Default,
                home("pool-2", true),
                false
            )
            .map(|s| s.id),
            Ok("pool-2")
        );
    }

    #[test]
    fn picks_only_runners_of_the_sessions_workspace() {
        let none: Vec<String> = vec![];
        let any = Want::default();
        let slots = vec![
            Slot {
                serves: false,
                ..slot("theirs", 8, 0, &none)
            },
            slot("ours", 4, 3, &none),
        ];
        // The busier runner, since the idle one serves another workspace.
        assert_eq!(
            pick(&slots, &[], any, &ImageWant::Default, None, false).map(|s| s.id),
            Ok("ours")
        );
        assert_eq!(
            pick(&slots[..1], &[], any, &ImageWant::Default, None, false).map(|s| s.id),
            Err(Wait::Workspace)
        );
        // Even the runner that has the session's sandbox, once it no longer
        // serves the workspace.
        let home = Home {
            id: "theirs",
            name: "theirs",
            wait: true,
        };
        assert_eq!(
            pick(&slots, &[], any, &ImageWant::Default, Some(home), false).map(|s| s.id),
            Ok("ours")
        );
        assert_eq!(
            Wait::Workspace.reason(),
            "Waiting for a runner: none of this workspace's runners is online"
        );
    }

    #[test]
    fn picks_a_runner_that_gives_the_size() {
        let none: Vec<String> = vec![];
        let slots = vec![
            Slot {
                sandbox: limits(10, 15_990),
                ..slot("docker-vm", 4, 0, &none)
            },
            Slot {
                sandbox: limits(16, 65_536),
                ..slot("studio", 4, 3, &none)
            },
        ];
        // The idle runner first, while the session fits there.
        assert_eq!(
            pick(&slots, &[], memory(8192), &ImageWant::Default, None, false).map(|s| s.id),
            Ok("docker-vm")
        );
        assert_eq!(
            pick(
                &slots,
                &[],
                memory(16_384),
                &ImageWant::Default,
                None,
                false
            )
            .map(|s| s.id),
            Ok("studio")
        );
        let many = Want {
            cpus: Some(12),
            memory_mb: None,
        };
        assert_eq!(
            pick(&slots, &[], many, &ImageWant::Default, None, false).map(|s| s.id),
            Ok("studio")
        );
        // The only runner that fits is full: it waits for that one.
        let full = [
            slots[0].clone(),
            Slot {
                active: 4,
                ..slots[1].clone()
            },
        ];
        assert_eq!(
            pick(&full, &[], memory(16_384), &ImageWant::Default, None, false).map(|s| s.id),
            Err(Wait::Busy)
        );
    }

    #[test]
    fn older_hosts_take_any_size() {
        let none: Vec<String> = vec![];
        let slots = [slot("old", 4, 0, &none)];
        assert_eq!(
            pick(
                &slots,
                &[],
                memory(262_144),
                &ImageWant::Default,
                None,
                false
            )
            .map(|s| s.id),
            Ok("old")
        );
    }

    #[test]
    fn says_what_no_runner_gives() {
        let none: Vec<String> = vec![];
        let slots = [
            Slot {
                sandbox: limits(10, 15_990),
                ..slot("a", 4, 0, &none)
            },
            Slot {
                sandbox: limits(4, 65_536),
                ..slot("b", 4, 0, &none)
            },
        ];
        let reason = |want: Want| {
            pick(&slots, &[], want, &ImageWant::Default, None, false)
                .err()
                .map(|w| w.reason())
        };
        assert_eq!(
            reason(memory(131_072)).as_deref(),
            Some("No runner can give this session 128 GiB of memory (the most is 64 GiB)")
        );
        assert_eq!(
            reason(Want {
                cpus: Some(16),
                memory_mb: None
            })
            .as_deref(),
            Some("No runner can give this session 16 CPUs (the most is 10 CPUs)")
        );
        assert_eq!(
            reason(Want {
                cpus: Some(16),
                memory_mb: Some(131_072)
            })
            .as_deref(),
            Some(
                "No runner can give this session 16 CPUs and 128 GiB of memory (the most is 10 CPUs and 64 GiB)"
            )
        );
        // a has the CPUs, b has the memory.
        assert_eq!(
            reason(Want {
                cpus: Some(8),
                memory_mb: Some(32_768)
            })
            .as_deref(),
            Some("No runner can give this session both 8 CPUs and 32 GiB of memory")
        );
    }

    fn home(id: &str, wait: bool) -> Option<Home<'_>> {
        Some(Home { id, name: id, wait })
    }

    #[test]
    fn a_resume_goes_back_to_its_sandbox() {
        let none: Vec<String> = vec![];
        let slots = [slot("idle", 4, 0, &none), slot("studio", 4, 3, &none)];
        let any = Want::default();
        // Busier, but it has the sandbox.
        assert_eq!(
            pick(
                &slots,
                &[],
                any,
                &ImageWant::Default,
                home("studio", true),
                false
            )
            .map(|s| s.id),
            Ok("studio")
        );
        // Full: the session waits for it, or starts elsewhere once it no
        // longer waits.
        let full = [
            slots[0].clone(),
            Slot {
                active: 4,
                ..slots[1].clone()
            },
        ];
        assert_eq!(
            pick(
                &full,
                &[],
                any,
                &ImageWant::Default,
                home("studio", true),
                false
            )
            .map(|s| s.id),
            Err(Wait::Home {
                name: "studio".into()
            })
        );
        assert_eq!(
            pick(
                &full,
                &[],
                any,
                &ImageWant::Default,
                home("studio", false),
                false
            )
            .map(|s| s.id),
            Ok("idle")
        );
        assert_eq!(
            Wait::Home {
                name: "studio".into()
            }
            .reason(),
            "Waiting for studio, which has this session's sandbox"
        );
    }

    #[test]
    fn a_resume_whose_home_cannot_take_it_starts_elsewhere() {
        let none: Vec<String> = vec![];
        let slots = [
            slot("idle", 4, 0, &none),
            Slot {
                online: false,
                ..slot("asleep", 4, 0, &none)
            },
            Slot {
                sandbox: limits(4, 8192),
                active: 4,
                ..slot("small", 4, 4, &none)
            },
        ];
        // Offline: it doesn't wait.
        assert_eq!(
            pick(
                &slots,
                &[],
                Want::default(),
                &ImageWant::Default,
                home("asleep", true),
                false
            )
            .map(|s| s.id),
            Ok("idle")
        );
        // Too small now (the project asks for more): it doesn't wait either.
        assert_eq!(
            pick(
                &slots,
                &[],
                memory(16_384),
                &ImageWant::Default,
                home("small", true),
                false
            )
            .map(|s| s.id),
            Ok("idle")
        );
        // Gone.
        assert_eq!(
            pick(
                &slots,
                &[],
                Want::default(),
                &ImageWant::Default,
                home("removed", true),
                false
            )
            .map(|s| s.id),
            Ok("idle")
        );
    }

    #[test]
    fn a_draining_runner_takes_only_resumes_of_its_own_sessions() {
        let none: Vec<String> = vec![];
        let slots = [
            Slot {
                draining: true,
                ..slot("studio", 4, 0, &none)
            },
            slot("laptop", 1, 0, &none),
        ];
        let any = Want::default();
        // Emptier, but draining: new sessions go elsewhere.
        assert_eq!(
            pick(&slots, &[], any, &ImageWant::Default, None, false).map(|s| s.id),
            Ok("laptop")
        );
        // A resume goes back to its sandbox there.
        assert_eq!(
            pick(
                &slots,
                &[],
                any,
                &ImageWant::Default,
                home("studio", true),
                false
            )
            .map(|s| s.id),
            Ok("studio")
        );
        // The other one is full: a new session waits, and says why when
        // every runner online drains.
        let full = [
            slots[0].clone(),
            Slot {
                active: 1,
                ..slots[1].clone()
            },
        ];
        assert_eq!(
            pick(&full, &[], any, &ImageWant::Default, None, false).map(|s| s.id),
            Err(Wait::Busy)
        );
        let draining = [slots[0].clone()];
        assert_eq!(
            pick(&draining, &[], any, &ImageWant::Default, None, false).map(|s| s.id),
            Err(Wait::Draining)
        );
        assert_eq!(
            Wait::Draining.reason(),
            "Waiting for a runner: the ones online are draining"
        );
    }

    #[test]
    fn could_run_says_what_pick_does_its_free_slots_aside() {
        let none: Vec<String> = vec![];
        let base = slot("studio", 2, 0, &none);
        let built = ImageWant::Build(fctl_proto::session::RepoRef {
            owner: "acme".into(),
            name: "shop".into(),
        });
        let unready = Unready {
            driver: "docker",
            why: "the Docker daemon isn't running",
        };
        // (slot, the image it is asked for, a review agent's, whether it
        // could run it as the session's home, and as another runner)
        let cases = [
            (base.clone(), &ImageWant::Default, false, true, true),
            (
                Slot {
                    online: false,
                    ..base.clone()
                },
                &ImageWant::Default,
                false,
                false,
                false,
            ),
            (
                Slot {
                    serves: false,
                    ..base.clone()
                },
                &ImageWant::Default,
                false,
                false,
                false,
            ),
            (
                Slot {
                    unready: Some(unready),
                    ..base.clone()
                },
                &ImageWant::Default,
                false,
                false,
                false,
            ),
            (
                Slot {
                    sandbox: limits(2, 4096),
                    ..base.clone()
                },
                &ImageWant::Default,
                false,
                false,
                false,
            ),
            (base.clone(), &built, false, false, false),
            (base.clone(), &ImageWant::Default, true, false, false),
            (
                Slot {
                    draining: true,
                    ..base.clone()
                },
                &ImageWant::Default,
                false,
                true,
                false,
            ),
            (
                Slot {
                    low_disk: true,
                    ..base.clone()
                },
                &ImageWant::Default,
                false,
                true,
                false,
            ),
        ];
        let want = memory(8192);
        for (i, (s, image, review, as_home, as_other)) in cases.into_iter().enumerate() {
            assert_eq!(
                could_run(&s, &[], want, image, review, true),
                as_home,
                "{i}"
            );
            assert_eq!(
                could_run(&s, &[], want, image, review, false),
                as_other,
                "{i}"
            );
            // As pick has it, with a free slot and without.
            for active in [0, 2] {
                let slots = [Slot {
                    active,
                    ..s.clone()
                }];
                let home_takes = matches!(
                    pick(&slots, &[], want, image, home("studio", true), review),
                    Ok(_) | Err(Wait::Home { .. })
                );
                assert_eq!(home_takes, as_home, "{i}, {active} at work");
                let other_takes = matches!(
                    pick(&slots, &[], want, image, None, review),
                    Ok(_) | Err(Wait::Busy)
                );
                assert_eq!(other_takes, as_other, "{i}, {active} at work");
            }
        }
    }

    #[test]
    fn a_runner_low_on_disk_takes_only_resumes_of_its_own_sessions() {
        let none: Vec<String> = vec![];
        let slots = [
            Slot {
                low_disk: true,
                ..slot("studio", 4, 0, &none)
            },
            slot("laptop", 1, 0, &none),
        ];
        let any = Want::default();
        let new = |slots: &[Slot]| {
            pick(slots, &[], any, &ImageWant::Default, None, false)
                .map(|s| s.id.to_owned())
                .map_err(|w| w.reason())
        };
        // Emptier, but low on disk: new sessions go elsewhere.
        assert_eq!(new(&slots), Ok("laptop".into()));
        // A resume goes back to its sandbox there, which needs no new one.
        assert_eq!(
            pick(
                &slots,
                &[],
                any,
                &ImageWant::Default,
                home("studio", true),
                false
            )
            .map(|s| s.id),
            Ok("studio")
        );
        // With no other runner, a new session waits and says why.
        assert_eq!(
            new(&slots[..1]),
            Err("Waiting for a runner: the ones online are low on disk".into())
        );
        // One low on disk and one draining.
        let closed = [
            slots[0].clone(),
            Slot {
                draining: true,
                ..slots[1].clone()
            },
        ];
        assert_eq!(
            new(&closed),
            Err("Waiting for a runner: the ones online are draining or low on disk".into())
        );
        // One that drains and is low on disk too counts as draining.
        let both = [Slot {
            draining: true,
            ..slots[0].clone()
        }];
        assert_eq!(
            new(&both),
            Err("Waiting for a runner: the ones online are draining".into())
        );
    }

    #[test]
    fn sessions_go_to_runners_that_allow_their_image() {
        use fctl_proto::session::RepoRef;
        let none: Vec<String> = vec![];
        let acme = vec!["ghcr.io/acme/*".to_owned()];
        let only_own: Vec<String> = vec![];
        let builds = vec!["acme/*".to_owned()];
        let slots = [
            Slot {
                images: HostImages {
                    own: Some("ghcr.io/hyperstructure/sandbox:0.5.0"),
                    allowed: Some(&only_own),
                    builds: None,
                },
                ..slot("strict", 4, 0, &none)
            },
            Slot {
                images: HostImages {
                    own: None,
                    allowed: Some(&acme),
                    builds: Some(&builds),
                },
                ..slot("acme", 4, 3, &none)
            },
        ];
        let any = Want::default();
        let image = |i: &str| ImageWant::Image(i.into());
        // The default image runs everywhere: the emptier runner.
        assert_eq!(
            pick(&slots, &[], any, &ImageWant::Default, None, false).map(|s| s.id),
            Ok("strict")
        );
        // A project's image only where its owner allows it.
        assert_eq!(
            pick(
                &slots,
                &[],
                any,
                &image("ghcr.io/acme/agent:1"),
                None,
                false
            )
            .map(|s| s.id),
            Ok("acme")
        );
        let wait = pick(
            &slots,
            &[],
            any,
            &image("docker.io/evil/miner"),
            None,
            false,
        );
        assert_eq!(
            wait.clone().map(|s| s.id),
            Err(Wait::Image {
                image: "docker.io/evil/miner".into()
            })
        );
        assert_eq!(
            wait.err().map(|w| w.reason()).as_deref(),
            Some("No runner allows this project's image, docker.io/evil/miner")
        );
        // A build only where its owner builds from the repository.
        let app = ImageWant::Build(RepoRef {
            owner: "acme".into(),
            name: "app".into(),
        });
        assert_eq!(
            pick(&slots, &[], any, &app, None, false).map(|s| s.id),
            Ok("acme")
        );
        let other = ImageWant::Build(RepoRef {
            owner: "other".into(),
            name: "app".into(),
        });
        assert_eq!(
            pick(&slots, &[], any, &other, None, false)
                .err()
                .map(|w| w.reason())
                .as_deref(),
            Some("No runner builds this project's image from other/app")
        );
        // A resume doesn't go back to a runner that no longer allows it.
        assert_eq!(
            pick(
                &slots,
                &[],
                any,
                &image("ghcr.io/acme/agent:1"),
                home("strict", true),
                false
            )
            .map(|s| s.id),
            Ok("acme")
        );
        // Older hosts send no list and run any image, but build none.
        let old = [slot("old", 4, 0, &none)];
        assert_eq!(
            pick(&old, &[], any, &image("docker.io/evil/miner"), None, false).map(|s| s.id),
            Ok("old")
        );
        assert_eq!(
            pick(&old, &[], any, &app, None, false).map(|s| s.id),
            Err(Wait::Build {
                repo: "acme/app".into()
            })
        );
    }

    #[test]
    fn personal_runners_and_own_runners_keep_sessions_to_their_people() {
        let (ada, bo) = (Some("usr_ada"), Some("usr_bo"));
        // A runner for everyone's sessions takes anyone's, unless they keep
        // theirs on their own runners.
        assert!(runs_for(ada, false, bo, false));
        assert!(!runs_for(ada, false, bo, true));
        assert!(runs_for(ada, false, ada, true));
        // One for its owner's sessions takes only theirs.
        assert!(runs_for(ada, true, ada, false));
        assert!(runs_for(ada, true, ada, true));
        assert!(!runs_for(ada, true, bo, false));
        // A session that runs as nobody, and a runner nobody owns, belong
        // to no one.
        assert!(runs_for(ada, false, None, false));
        assert!(!runs_for(ada, true, None, false));
        assert!(runs_for(None, false, bo, false));
        assert!(!runs_for(None, false, bo, true));
        assert!(!runs_for(None, true, None, false));
    }

    #[test]
    fn a_workspaces_own_runners_run_everyones_sessions_but_those_kept_on_their_peoples() {
        // A runner that enrolled in a workspace belongs to it, not to a
        // person: no owner, and it runs everyone's sessions there.
        let ada = Some("usr_ada");
        assert!(runs_for(None, false, ada, only_theirs(false, false)));
        // Someone who keeps their sessions on their own runners, or their
        // Claude token on them, keeps them off it, as off anyone else's.
        assert!(!runs_for(None, false, ada, only_theirs(true, false)));
        assert!(!runs_for(None, false, ada, only_theirs(false, true)));
    }

    #[test]
    fn sessions_say_when_the_runner_that_would_take_them_waits_for_approval() {
        assert_eq!(
            no_runner_takes(None, false, false, false, true),
            "Waiting for a runner: one that enrolled in this workspace waits for its admins' approval on its Runners tab"
        );
        // A runner that takes it, offline, says that first; someone who
        // keeps to their own runners waits for theirs.
        assert_eq!(
            no_runner_takes(None, true, true, false, true),
            Wait::Workspace.reason()
        );
        assert!(
            no_runner_takes(Some("Ada"), false, true, false, true)
                .starts_with("Waiting for one of Ada's")
        );
    }

    #[test]
    fn sessions_say_whose_runners_they_wait_for() {
        assert_eq!(
            no_runner_takes(None, true, true, false, false),
            "Waiting for a runner: none of this workspace's runners is online"
        );
        assert!(no_runner_takes(None, true, true, true, false).contains("the others are offline"));
        assert!(no_runner_takes(None, false, false, false, false).contains("has none yet"));
        assert!(
            no_runner_takes(None, false, true, true, false).contains("only their owners' sessions")
        );
        assert_eq!(
            no_runner_takes(Some("Ada Lovelace"), true, true, true, false),
            "Waiting for one of Ada Lovelace's runners: their sessions in this workspace run only on their own, and none of those is online"
        );
        assert!(
            no_runner_takes(Some("Ada Lovelace"), false, true, true, false).ends_with(
                "none of theirs runs its sessions yet. They add one on its Runners tab."
            )
        );
        assert!(
            no_runner_takes(Some(" "), true, true, false, false)
                .starts_with("Waiting for one of its person's runners")
        );
    }

    #[test]
    fn sessions_on_a_token_kept_on_runners_run_only_on_their_persons() {
        let (ada, bo) = (Some("usr_ada"), Some("usr_bo"));
        // Even where their person runs their sessions on anyone's runners.
        let only = only_theirs(false, true);
        assert!(only);
        assert!(!runs_for(bo, false, ada, only));
        assert!(runs_for(ada, false, ada, only));
        assert!(runs_for(ada, true, ada, only));
        assert!(!runs_for(None, false, ada, only));
        assert!(!only_theirs(false, false));
        assert!(only_theirs(true, false));
    }

    #[test]
    fn sessions_on_a_token_kept_on_runners_say_what_they_wait_for() {
        assert_eq!(
            TokenWait::Offline.reason("Ada Lovelace"),
            "Waiting for one of Ada Lovelace's runners: their Claude token is kept on their runners, and none of those is online"
        );
        assert!(TokenWait::NoRunner.reason("Ada Lovelace").ends_with(
            "none of those runs this workspace's sessions yet. They add one on its Runners tab."
        ));
        assert!(
            TokenWait::NoToken { old: false }
                .reason("Ada Lovelace")
                .contains("`fctl host claude set-token`")
        );
        let old = TokenWait::NoToken { old: true }.reason("Ada Lovelace");
        assert!(old.contains("`fctl self update`"), "{old}");
        assert!(
            TokenWait::Offline
                .reason(" ")
                .starts_with("Waiting for one of its person's runners")
        );
    }

    #[test]
    fn review_sessions_go_to_runners_that_run_review_agents() {
        let none: Vec<String> = vec![];
        let any = Want::default();
        let slots = [
            slot("old", 4, 0, &none),
            Slot {
                reviews: true,
                ..slot("new", 4, 3, &none)
            },
        ];
        // Other sessions go anywhere, the least loaded first.
        assert_eq!(
            pick(&slots, &[], any, &ImageWant::Default, None, false).map(|s| s.id),
            Ok("old")
        );
        assert_eq!(
            pick(&slots, &[], any, &ImageWant::Default, None, true).map(|s| s.id),
            Ok("new")
        );
        let wait = pick(&slots[..1], &[], any, &ImageWant::Default, None, true).map(|s| s.id);
        assert_eq!(wait, Err(Wait::Reviews));
        assert!(Wait::Reviews.reason().contains("fctl self update"));
    }

    const DOWN: Unready<'static> = Unready {
        driver: "docker",
        why: "the Docker daemon isn't running",
    };

    #[test]
    fn a_runner_whose_driver_isnt_ready_takes_no_sessions() {
        let none: Vec<String> = vec![];
        let any = Want::default();
        let slots = [
            Slot {
                unready: Some(DOWN),
                ..slot("studio", 4, 0, &none)
            },
            slot("laptop", 1, 0, &none),
        ];
        let new = |slots: &[Slot]| {
            pick(slots, &[], any, &ImageWant::Default, None, false)
                .map(|s| s.id.to_owned())
                .map_err(|w| w.reason())
        };
        // Emptier, but it can't start sandboxes: new sessions go elsewhere.
        assert_eq!(new(&slots), Ok("laptop".into()));
        // The other one is full: it frees up by itself.
        let full = [
            slots[0].clone(),
            Slot {
                active: 1,
                ..slots[1].clone()
            },
        ];
        assert_eq!(new(&full), Err(Wait::Busy.reason()));
        // With no other runner, a session waits, and says why.
        assert_eq!(
            new(&slots[..1]),
            Err("Waiting for studio, whose docker driver isn't ready: the Docker daemon isn't running".into())
        );
        // Once its driver is ready, it takes sessions again.
        let ready = [Slot {
            unready: None,
            ..slots[0].clone()
        }];
        assert_eq!(new(&ready), Ok("studio".into()));
        // Several: each with why.
        let both = [
            slots[0].clone(),
            Slot {
                unready: Some(Unready {
                    driver: "apple",
                    why: "the `container` service is not running.",
                }),
                ..slots[1].clone()
            },
        ];
        assert_eq!(
            new(&both),
            Err("Waiting for a runner: the drivers of the ones that could take it aren't ready (studio: the Docker daemon isn't running; laptop: the `container` service is not running)".into())
        );
    }

    #[test]
    fn a_session_waits_only_for_drivers_of_runners_that_would_take_it() {
        let none: Vec<String> = vec![];
        let slots = [
            Slot {
                unready: Some(DOWN),
                sandbox: limits(4, 8192),
                ..slot("small", 4, 0, &none)
            },
            Slot {
                draining: true,
                ..slot("draining", 4, 0, &none)
            },
        ];
        let reason = |want: Want| {
            pick(&slots, &[], want, &ImageWant::Default, None, false)
                .err()
                .map(|w| w.reason())
        };
        // It fits the one whose driver isn't ready.
        assert_eq!(
            reason(memory(4096)).as_deref(),
            Some(
                "Waiting for small, whose docker driver isn't ready: the Docker daemon isn't running"
            )
        );
        // It doesn't: a ready driver wouldn't start it there either.
        assert_eq!(
            reason(memory(16_384)).as_deref(),
            Some("No runner can give this session 16 GiB of memory (the most is 8 GiB)")
        );
        // A runner that drains takes no new session, whatever its driver.
        assert_eq!(
            pick(
                &slots[1..],
                &[],
                Want::default(),
                &ImageWant::Default,
                None,
                false
            )
            .map(|s| s.id),
            Err(Wait::Draining)
        );
    }

    #[test]
    fn a_resume_whose_home_cant_start_sandboxes_starts_elsewhere_or_waits_for_it() {
        let none: Vec<String> = vec![];
        let any = Want::default();
        let slots = [
            Slot {
                unready: Some(DOWN),
                ..slot("studio", 4, 0, &none)
            },
            slot("laptop", 4, 3, &none),
        ];
        let resume = |slots: &[Slot], wait: bool| {
            pick(
                slots,
                &[],
                any,
                &ImageWant::Default,
                home("studio", wait),
                false,
            )
            .map(|s| s.id.to_owned())
            .map_err(|w| w.reason())
        };
        // As if it were offline: elsewhere, in a new sandbox.
        assert_eq!(resume(&slots, true), Ok("laptop".into()));
        // Nowhere else to go: it waits for its home's driver.
        let waits = Err(
            "Waiting for studio, whose docker driver isn't ready: the Docker daemon isn't running"
                .to_owned(),
        );
        assert_eq!(resume(&slots[..1], true), waits);
        // Also when its home drains or is low on disk, which a resume
        // doesn't mind, and the others drain.
        let closed = [
            Slot {
                low_disk: true,
                ..slots[0].clone()
            },
            Slot {
                draining: true,
                ..slots[1].clone()
            },
        ];
        assert_eq!(resume(&closed, true), waits);
        // Once its driver is ready, it goes back to its sandbox there.
        let ready = [
            Slot {
                unready: None,
                ..closed[0].clone()
            },
            closed[1].clone(),
        ];
        assert_eq!(resume(&ready, true), Ok("studio".into()));
    }

    fn tried(id: &str, reason: &str) -> Tried {
        Tried {
            runner_id: format!("rnr_{id}"),
            name: id.into(),
            reason: reason.into(),
        }
    }

    #[test]
    fn a_session_that_a_runner_couldnt_start_tries_the_others() {
        let none: Vec<String> = Vec::new();
        let any = Want::default();
        let pull = "ghcr.io/acme/agent:1 is not on this host and can't be pulled: `docker pull ghcr.io/acme/agent:1` failed: unauthorized.";
        // studio couldn't start it: with studio left out, laptop takes it,
        // busy or not.
        let laptop = [slot("laptop", 2, 0, &none)];
        let picked = pick(&laptop, &none, any, &ImageWant::Default, None, false);
        assert_eq!(picked.map(|s| s.id), Ok("laptop"));
        let busy = [slot("laptop", 2, 2, &none)];
        let waits = pick(&busy, &none, any, &ImageWant::Default, None, false);
        assert_eq!(waits.as_ref().map(|s| s.id), Err(&Wait::Busy));
        assert!(!waits.is_err_and(|w| w.rules_out(false)));
        // With no runner left that could run it, it fails.
        let nothing: [Slot; 0] = [];
        let gone = pick(&nothing, &none, any, &ImageWant::Default, None, false);
        assert!(gone.is_err_and(|w| w.rules_out(false)));
        // Runners that drain, are low on disk or whose driver isn't ready
        // may take it later: it waits for them.
        for later in [
            Wait::Busy,
            Wait::Home {
                name: "laptop".into(),
            },
            Wait::Draining,
            Wait::LowDisk { draining: true },
            Wait::Driver {
                runners: Vec::new(),
            },
        ] {
            assert!(!later.rules_out(false), "{later:?}");
        }
        // Labels rule the others out, unless it starts without them once it
        // has waited long enough.
        let gpu = Wait::Labels {
            labels: vec!["gpu".into()],
        };
        assert!(gpu.rules_out(false));
        assert!(!gpu.rules_out(true));
        for never in [
            Wait::NoRunner,
            Wait::Workspace,
            Wait::Reviews,
            Wait::Image {
                image: "ghcr.io/acme/agent:1".into(),
            },
            Wait::Build {
                repo: "acme/web".into(),
            },
            Wait::NoneGivesBoth {
                cpus: 64,
                memory_mb: 1 << 20,
            },
        ] {
            assert!(never.rules_out(false), "{never:?}");
        }
        // What it says meanwhile, and as it fails.
        let studio = tried("studio", pull);
        assert_eq!(
            tries_another(&studio),
            "It couldn't start on studio, so it tries another runner: ghcr.io/acme/agent:1 is not on this host and can't be pulled: `docker pull ghcr.io/acme/agent:1` failed: unauthorized"
        );
        assert_eq!(
            waits_after(&Wait::Busy.reason(), std::slice::from_ref(&studio)),
            "Waiting for a runner. It couldn't start on studio"
        );
        assert_eq!(
            waits_after("Waiting for a runner: this workspace has none yet.", &[]),
            "Waiting for a runner: this workspace has none yet."
        );
        assert_eq!(
            couldnt_start(std::slice::from_ref(&studio)),
            "Couldn't start on studio: ghcr.io/acme/agent:1 is not on this host and can't be pulled: `docker pull ghcr.io/acme/agent:1` failed: unauthorized"
        );
        let guard = "Couldn't keep the sandbox off the cloud's metadata service: `docker start -a fctl-ses-01-guard` did not finish within 60 seconds, so the host stopped it";
        let all = tried_on(
            tried_on(vec![studio.clone()], tried("laptop", guard)),
            tried("mini", ""),
        );
        assert_eq!(
            couldnt_start(&all),
            format!(
                "Couldn't start on studio, laptop or mini. On studio: {}. On laptop: {guard}. On mini: it declined the session",
                pull.trim_end_matches('.')
            )
        );
        assert_eq!(
            waits_after("Waiting for a runner", &all[..2]),
            "Waiting for a runner. It couldn't start on studio or laptop"
        );
        // The same reason from each is said once.
        let same = [tried("studio", pull), tried("laptop", pull)];
        assert_eq!(
            couldnt_start(&same),
            format!(
                "Couldn't start on studio or laptop: {}",
                pull.trim_end_matches('.')
            )
        );
        // A runner tried again keeps one place, with what it said last.
        let again = tried_on(all, tried("studio", "no room"));
        let names: Vec<&str> = again.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["laptop", "mini", "studio"]);
        assert_eq!(again.last().map(|t| t.reason.as_str()), Some("no room"));
        // A long reason is cut.
        let long = tried("studio", &"x".repeat(5000));
        assert!(couldnt_start(&[long]).chars().count() < 1100);
    }

    #[test]
    fn a_runner_that_is_full_or_low_on_disk_may_take_the_session_later() {
        let disk = low_on_disk("studio", &crate::disk::below(11 * 1024, 20 * 1024));
        assert_eq!(
            disk,
            "studio has 11 GiB of disk free, below the 20 GiB it keeps free (min_free_disk_gb in its host.toml)"
        );
        assert!(passes(AT_CAPACITY));
        assert!(passes(&disk));
        // What it can't do however long the session waits rules it out.
        for never in [
            "studio gives a sandbox at most 4 CPUs and 8 GiB of memory",
            "studio doesn't run ghcr.io/acme/agent:1 (allowed_images in its host.toml)",
            "studio builds no images from acme/web (allowed_builds in its host.toml)",
            "This runner's machine is retiring: it takes no new sessions",
            "ghcr.io/acme/agent:1 is not on this host and can't be pulled: `docker pull ghcr.io/acme/agent:1` failed: unauthorized.",
            "The runner declined the session",
            "",
        ] {
            assert!(!passes(never), "{never}");
        }
    }

    #[test]
    fn a_runner_is_ready_unless_its_driver_says_otherwise() {
        let info = |name: &str, available: bool| DriverInfo {
            name: name.into(),
            available,
            isolation: "container".into(),
            version: None,
            detail: (!available).then(|| "the Docker daemon isn't running".into()),
        };
        let drivers = [
            info("apple", false),
            info("docker", true),
            info("lima", false),
        ];
        assert!(driver_ready("docker", &drivers));
        assert!(!driver_ready("lima", &drivers));
        // Hosts that list nothing, or not the driver they use.
        assert!(driver_ready("docker", &[]));
        assert!(driver_ready("process", &drivers));
        assert_eq!(
            driver_problem("lima", &drivers),
            Some("the Docker daemon isn't running")
        );
        assert_eq!(driver_problem("docker", &drivers), None);
        // A host that says no more than that it isn't.
        let quiet = [DriverInfo {
            detail: Some(" ".into()),
            ..info("docker", false)
        }];
        assert_eq!(driver_problem("docker", &quiet), Some("not available"));
    }
}
