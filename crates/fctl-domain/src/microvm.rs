//! AWS Lambda MicroVMs (docs/architecture.md#aws-lambda-microvms): what a
//! runner's microVM settings may say, and when its host suspends, resumes,
//! lets go of and replaces its microVMs. The control plane checks the
//! settings with [`check`]; the host decides with the rest, which reads no
//! clock: callers pass `now`.
//!
//! A session's microVM runs while the session works. Once it has waited
//! `suspend_after_secs` with nothing running, the host saves the session's
//! snapshot and suspends the microVM ([`suspend_at`]); whatever comes for
//! the agent resumes it as it was. Suspended for `terminate_after_minutes`
//! ([`terminate_at`]), it goes: the session stops, and a message carries it
//! on in a new microVM, from its snapshot. Lambda ends every microVM
//! [`MAX_LIFETIME_SECS`] after it ran it, so the host doesn't resume one
//! with less than [`MIN_RUNWAY_MS`] left ([`resumes`]), and lets go of
//! those that near their end ([`ending`]).

use crate::snapshots::Bucket;
use fctl_proto::Millis;
use fctl_proto::microvm::{
    DEFAULT_MAX_MICROVMS, DEFAULT_MEMORY_MB, DEFAULT_SUSPEND_AFTER_SECS,
    DEFAULT_TERMINATE_AFTER_MINUTES, DEFAULT_WARM, MAX_LIFETIME_SECS, MAX_MICROVMS, MicrovmImage,
    MicrovmSettings, SUSPEND_AFTER_SECS, TERMINATE_AFTER_MINUTES, WARM, microvm_size,
};

/// Settings for a runner with nothing chosen yet but where its image comes
/// from: the defaults.
pub fn defaults(image: MicrovmImage) -> MicrovmSettings {
    MicrovmSettings {
        image,
        memory_mb: DEFAULT_MEMORY_MB,
        arch: None,
        execution_role_arn: None,
        egress_connectors: Vec::new(),
        kms_key_arn: None,
        log_group: None,
        suspend_after_secs: DEFAULT_SUSPEND_AFTER_SECS,
        terminate_after_minutes: DEFAULT_TERMINATE_AFTER_MINUTES,
        warm: DEFAULT_WARM,
        max_microvms: DEFAULT_MAX_MICROVMS,
        first: false,
    }
}

/// An ARN's parts: `arn:<partition>:<service>:<region>:<account>:<resource>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arn<'a> {
    pub partition: &'a str,
    pub service: &'a str,
    pub region: &'a str,
    pub account: &'a str,
    pub resource: &'a str,
}

impl<'a> Arn<'a> {
    /// Its parts, when it is an ARN of a partition AWS has (`aws`,
    /// `aws-cn`, `aws-us-gov`, …).
    pub fn parse(arn: &'a str) -> Option<Self> {
        let mut parts = arn.splitn(6, ':');
        let (
            Some("arn"),
            Some(partition),
            Some(service),
            Some(region),
            Some(account),
            Some(resource),
        ) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        )
        else {
            return None;
        };
        let partition_ok = partition == "aws"
            || partition.strip_prefix("aws-").is_some_and(|p| {
                !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
            });
        let region_ok = region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        (partition_ok && !service.is_empty() && region_ok && !resource.is_empty()).then_some(Self {
            partition,
            service,
            region,
            account,
            resource,
        })
    }
}

fn account_id(account: &str) -> bool {
    account.len() == 12 && account.bytes().all(|b| b.is_ascii_digit())
}

fn name_chars(name: &str, max: usize, extra: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= max
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
}

/// Whether `name` may name a microVM image: 1 to 64 letters, digits, `-`
/// and `_`.
pub fn image_name(name: &str) -> bool {
    name_chars(name, 64, b"-_")
}

/// A microVM image's ARN: `arn:aws:lambda:<region>:<account>:microvm-image:<name>`.
pub fn image_arn(arn: &str) -> Option<Arn<'_>> {
    let a = Arn::parse(arn)?;
    let name = a.resource.strip_prefix("microvm-image:")?;
    (a.service == "lambda" && !a.region.is_empty() && account_id(a.account) && image_name(name))
        .then_some(a)
}

/// An IAM role's ARN: `arn:aws:iam::<account>:role/<path><name>`.
pub fn role_arn(arn: &str) -> Option<Arn<'_>> {
    let a = Arn::parse(arn)?;
    let name = a.resource.strip_prefix("role/")?;
    (a.service == "iam"
        && a.region.is_empty()
        && account_id(a.account)
        && name_chars(name, 512, b"+=,.@_-/"))
    .then_some(a)
}

/// A network connector's ARN: Lambda's own
/// (`arn:aws:lambda:<region>:aws:network-connector:aws-network-connector:INTERNET_EGRESS`),
/// or one of the account's (`arn:aws:lambda:<region>:<account>:network-connector:nc-…`,
/// with a version after it or not).
pub fn connector_arn(arn: &str) -> Option<Arn<'_>> {
    let a = Arn::parse(arn)?;
    let rest = a.resource.strip_prefix("network-connector:")?;
    (a.service == "lambda"
        && !a.region.is_empty()
        && (a.account == "aws" || account_id(a.account))
        && name_chars(rest, 256, b"-_:"))
    .then_some(a)
}

/// A KMS key's ARN, or an alias's.
pub fn kms_arn(arn: &str) -> Option<Arn<'_>> {
    let a = Arn::parse(arn)?;
    let (kind, name) = a.resource.split_once('/')?;
    (a.service == "kms"
        && !a.region.is_empty()
        && account_id(a.account)
        && matches!(kind, "key" | "alias")
        && name_chars(name, 256, b"-_/:"))
    .then_some(a)
}

/// Whether `group` may name a CloudWatch Logs log group.
pub fn log_group(group: &str) -> bool {
    name_chars(group, 512, b"_-/.#")
}

/// Lambda's own connector `name` (`HTTP_INGRESS`, `INTERNET_EGRESS`, …) in
/// `region` of `partition`.
pub fn lambda_connector(partition: &str, region: &str, name: &str) -> String {
    format!("arn:{partition}:lambda:{region}:aws:network-connector:aws-network-connector:{name}")
}

/// Lambda's managed base image for microVMs fctl builds, in `region`.
pub fn base_image(partition: &str, region: &str) -> String {
    format!("arn:{partition}:lambda:{region}:aws:microvm-image:al2023-1")
}

/// What's wrong with settings: the field, and why, in a sentence people
/// read beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invalid {
    pub field: &'static str,
    pub message: String,
}

fn invalid(field: &'static str, message: impl Into<String>) -> Invalid {
    Invalid {
        field,
        message: message.into(),
    }
}

fn within(value: u32, (lo, hi): (u32, u32)) -> bool {
    (lo..=hi).contains(&value)
}

/// Checks a runner's microVM settings, the first problem first.
pub fn check(s: &MicrovmSettings) -> Result<(), Invalid> {
    // Where they run: the image's region, and the others must agree.
    let mut regions: Vec<(String, &'static str)> = Vec::new();
    match &s.image {
        MicrovmImage::Own { arn, version } => {
            let Some(a) = image_arn(arn) else {
                return Err(invalid(
                    "image.arn",
                    "Enter a microVM image's ARN: arn:aws:lambda:<region>:<account>:microvm-image:<name>",
                ));
            };
            regions.push((a.region.to_owned(), "image.arn"));
            if version
                .as_deref()
                .is_some_and(|v| v.is_empty() || v.len() > 64 || v.contains(char::is_whitespace))
            {
                return Err(invalid(
                    "image.version",
                    "Enter the image's version, as Lambda numbers it: 1.0, 2.0, …",
                ));
            }
        }
        MicrovmImage::Managed {
            artifacts,
            build_role_arn,
            name,
        } => {
            if let Err(e) = Bucket::parse(artifacts) {
                return Err(invalid(
                    "image.artifacts",
                    format!("Enter an S3 location: s3://bucket/prefix ({e})"),
                ));
            }
            if role_arn(build_role_arn).is_none() {
                return Err(invalid(
                    "image.build_role_arn",
                    "Enter an IAM role's ARN: arn:aws:iam::<account>:role/<name>",
                ));
            }
            if name.as_deref().is_some_and(|n| !image_name(n)) {
                return Err(invalid(
                    "image.name",
                    "An image's name is 1 to 64 letters, digits, hyphens and underscores",
                ));
            }
        }
    }
    if microvm_size(s.memory_mb).is_none() {
        return Err(invalid(
            "memory_mb",
            "Choose one of the sizes microVMs come in: 512 MiB, 1, 2, 4 or 8 GiB",
        ));
    }
    if let Some(role) = &s.execution_role_arn
        && role_arn(role).is_none()
    {
        return Err(invalid(
            "execution_role_arn",
            "Enter an IAM role's ARN: arn:aws:iam::<account>:role/<name>",
        ));
    }
    if s.egress_connectors.len() > 10 {
        return Err(invalid(
            "egress_connectors",
            "A microVM takes at most 10 egress connectors",
        ));
    }
    for c in &s.egress_connectors {
        let Some(a) = connector_arn(c) else {
            return Err(invalid(
                "egress_connectors",
                format!(
                    "{c} isn't a network connector's ARN: arn:aws:lambda:<region>:<account>:network-connector:<id>"
                ),
            ));
        };
        regions.push((a.region.to_owned(), "egress_connectors"));
    }
    if let Some(key) = &s.kms_key_arn {
        let Some(a) = kms_arn(key) else {
            return Err(invalid(
                "kms_key_arn",
                "Enter a KMS key's or alias's ARN: arn:aws:kms:<region>:<account>:key/<id>",
            ));
        };
        regions.push((a.region.to_owned(), "kms_key_arn"));
    }
    if let Some((first, by)) = regions.first()
        && let Some((other, field)) = regions.iter().find(|(r, _)| r != first)
    {
        return Err(invalid(
            field,
            format!(
                "This is in {other}, and the {} in {first}: they must be in one region",
                noun(by)
            ),
        ));
    }
    if s.log_group.as_deref().is_some_and(|g| !log_group(g)) {
        return Err(invalid(
            "log_group",
            "A log group's name is letters, digits and _-/.#, up to 512 of them",
        ));
    }
    if !within(s.suspend_after_secs, SUSPEND_AFTER_SECS) {
        return Err(invalid(
            "suspend_after_secs",
            "Suspend after 60 seconds to an hour with nothing running",
        ));
    }
    if !within(s.terminate_after_minutes, TERMINATE_AFTER_MINUTES) {
        return Err(invalid(
            "terminate_after_minutes",
            "Let suspended microVMs go after 5 minutes to 7 hours",
        ));
    }
    if !within(s.warm, WARM) {
        return Err(invalid("warm", "Keep 0 to 20 microVMs warm"));
    }
    if !within(s.max_microvms, MAX_MICROVMS) {
        return Err(invalid("max_microvms", "Allow 1 to 1,000 microVMs at once"));
    }
    if s.warm > s.max_microvms {
        return Err(invalid(
            "warm",
            "Keep no more microVMs warm than the runner may have at once",
        ));
    }
    Ok(())
}

fn noun(field: &str) -> &'static str {
    match field {
        "image.arn" => "image",
        "egress_connectors" => "first egress connector",
        "kms_key_arn" => "KMS key",
        _ => "rest",
    }
}

/// The region of the settings' microVMs, where an ARN says it: the image's
/// of your own, else the first connector's or the key's.
pub fn region(s: &MicrovmSettings) -> Option<String> {
    let own = match &s.image {
        MicrovmImage::Own { arn, .. } => image_arn(arn).map(|a| a.region.to_owned()),
        MicrovmImage::Managed { .. } => None,
    };
    own.or_else(|| {
        s.egress_connectors
            .iter()
            .find_map(|c| connector_arn(c).map(|a| a.region.to_owned()))
    })
    .or_else(|| {
        s.kms_key_arn
            .as_deref()
            .and_then(kms_arn)
            .map(|a| a.region.to_owned())
    })
}

/// How long a session's agent waits, with nothing running, before it stops
/// by itself, on a runner whose host suspends its microVM: until after its
/// host would have let the microVM go, so that the host decides. Its agent
/// counts on as the microVM resumes, and a message comes then.
pub fn agent_idle_timeout_secs(s: &MicrovmSettings) -> u64 {
    u64::from(s.suspend_after_secs) + u64::from(s.terminate_after_minutes) * 60 + 5 * 60
}

/// When the host suspends a session's microVM that has waited with nothing
/// running since `quiet_since`.
pub fn suspend_at(quiet_since: Millis, s: &MicrovmSettings) -> Millis {
    quiet_since + i64::from(s.suspend_after_secs) * 1000
}

/// When the host lets go of a microVM it suspended at `suspended_since`.
pub fn terminate_at(suspended_since: Millis, s: &MicrovmSettings) -> Millis {
    suspended_since + i64::from(s.terminate_after_minutes) * 60_000
}

/// What Lambda's own idle policy says for the microVMs the host runs: it
/// never suspends one by itself (the host does, knowing when the session's
/// work is done), never resumes one for traffic (the host does, knowing
/// what comes), and terminates one suspended a while after the host would
/// have let it go, in case the host can't: its machine went away, say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdlePolicy {
    pub auto_resume: bool,
    pub max_idle_secs: u32,
    pub suspended_secs: u32,
}

pub fn idle_policy(s: &MicrovmSettings) -> IdlePolicy {
    IdlePolicy {
        auto_resume: false,
        max_idle_secs: MAX_LIFETIME_SECS,
        suspended_secs: s.terminate_after_minutes * 60 + 10 * 60,
    }
}

/// The least a microVM must have left of its lifetime for a session to
/// resume in it, or to start in a warm one: an hour, so that a turn isn't
/// cut off by Lambda ending it. One with less goes, and the session
/// carries on in a new microVM, from its snapshot.
pub const MIN_RUNWAY_MS: Millis = 60 * 60 * 1000;

/// How long before its end the host lets a microVM go, or, while its
/// session works, stops the session so that its agent saves its work.
pub const ENDING_MS: Millis = 10 * 60 * 1000;

/// How old a warm microVM may get before the host replaces it, so that a
/// session that takes one has most of its lifetime: two hours.
pub const WARM_MAX_AGE_MS: Millis = 2 * 60 * 60 * 1000;

/// How many microVMs the host starts at once for its warm pool.
pub const WARM_STARTS_AT_ONCE: usize = 3;

/// When Lambda ends a microVM it ran at `started_at`.
pub fn ends_at(started_at: Millis) -> Millis {
    started_at + i64::from(MAX_LIFETIME_SECS) * 1000
}

/// Whether a session may resume in a microVM Lambda ran at `started_at`.
pub fn resumes(started_at: Millis, now: Millis) -> bool {
    ends_at(started_at) - now >= MIN_RUNWAY_MS
}

/// Whether a microVM Lambda ran at `started_at` nears its end.
pub fn ending(started_at: Millis, now: Millis) -> bool {
    ends_at(started_at) - now <= ENDING_MS
}

/// What a microVM does, for the warm pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolState {
    /// Being run, suspended or resumed: on its way to being warm, or to a
    /// session.
    Changing,
    /// Warm and suspended: a session may take it.
    Ready,
    /// Going.
    Going,
}

/// A microVM of the host's that no session has, as the warm pool sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WarmVm {
    pub id: String,
    pub state: PoolState,
    pub started_at: Millis,
    /// What it was run with ([`fingerprint`]): one run with other settings
    /// than the runner's now is replaced.
    pub fingerprint: String,
}

/// What the warm pool does next: start this many microVMs, and let these
/// go.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PoolPlan {
    pub start: usize,
    pub retire: Vec<String>,
}

/// What the warm pool does next, keeping `want` ready (the settings'
/// `warm`), within `room`: how many more microVMs the host may have now,
/// beside every one it has (`max_microvms` less those). A microVM run with
/// other settings than `fingerprint`, too old, or near its end, goes; starts
/// go [`WARM_STARTS_AT_ONCE`] at a time.
pub fn plan(warm: &[WarmVm], want: usize, room: usize, fingerprint: &str, now: Millis) -> PoolPlan {
    let stale = |v: &WarmVm| {
        v.fingerprint != fingerprint
            || now - v.started_at >= WARM_MAX_AGE_MS
            || !resumes(v.started_at, now)
    };
    let retire: Vec<String> = warm
        .iter()
        .filter(|v| v.state == PoolState::Ready && stale(v))
        .map(|v| v.id.clone())
        .collect();
    let kept = warm
        .iter()
        .filter(|v| v.state != PoolState::Going && !retire.contains(&v.id))
        .count();
    let changing = warm
        .iter()
        .filter(|v| v.state == PoolState::Changing)
        .count();
    // Those that go free their place as they go; until then, they hold it.
    let start = want
        .saturating_sub(kept)
        .min(room)
        .min(WARM_STARTS_AT_ONCE.saturating_sub(changing));
    PoolPlan { start, retire }
}

/// Of the warm microVMs, the one a session takes: ready, run with the
/// runner's settings now, with the most of its lifetime left.
pub fn pick_warm<'a>(warm: &'a [WarmVm], fingerprint: &str, now: Millis) -> Option<&'a WarmVm> {
    warm.iter()
        .filter(|v| {
            v.state == PoolState::Ready
                && v.fingerprint == fingerprint
                && resumes(v.started_at, now)
        })
        .max_by_key(|v| v.started_at)
}

/// What a microVM was run with, as one string: microVMs run with the same
/// settings and image version have the same one.
pub fn fingerprint(s: &MicrovmSettings, image_version: &str) -> String {
    let image = match &s.image {
        MicrovmImage::Own { arn, .. } => arn.clone(),
        MicrovmImage::Managed { name, .. } => name.clone().unwrap_or_default(),
    };
    let mut connectors = s.egress_connectors.clone();
    connectors.sort();
    format!(
        "{image}|{image_version}|{}|{}|{}|{}|{}",
        s.execution_role_arn.as_deref().unwrap_or(""),
        connectors.join(","),
        s.kms_key_arn.as_deref().unwrap_or(""),
        s.log_group.as_deref().unwrap_or(""),
        s.terminate_after_minutes,
    )
}

/// A session whose microVM is suspended, as the host weighs letting it go
/// to make room for a new one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suspended {
    pub session: String,
    /// Since when.
    pub since: Millis,
    /// Its snapshot was saved as it suspended: letting it go loses nothing.
    pub checkpointed: bool,
    /// Asked already to make room for another.
    pub asked: bool,
}

/// The session whose suspended microVM the host lets go to make room for a
/// new one: of those whose snapshot was saved and that weren't asked
/// already, the one suspended longest. `None`: none can go, and the new
/// session waits for room.
pub fn make_room(suspended: &[Suspended]) -> Option<String> {
    suspended
        .iter()
        .filter(|s| s.checkpointed && !s.asked)
        .min_by_key(|s| (s.since, s.session.clone()))
        .map(|s| s.session.clone())
}

/// "90 seconds", "2 minutes", "1 hour", "1h 30m": a span of seconds as the
/// transcript and the web app say it.
pub fn span(secs: u64) -> String {
    let plural = |n: u64, unit: &str| {
        if n == 1 {
            format!("1 {unit}")
        } else {
            format!("{n} {unit}s")
        }
    };
    match secs {
        s if s < 120 && s % 60 != 0 => plural(s, "second"),
        s if s < 3600 => plural(s.div_ceil(60), "minute"),
        s if s % 3600 == 0 => plural(s / 3600, "hour"),
        s => format!("{}h {}m", s / 3600, (s % 3600) / 60),
    }
}

/// What a message to a session whose microVM went does: carries it on with
/// its snapshot, `kept`, or starts it again from its task and branch where
/// the session keeps none.
fn carries_on(kept: bool) -> &'static str {
    if kept {
        "A message carries it on in a new one, with its conversation and the work it hadn't pushed"
    } else {
        "A message starts it again in a new one, from its task and branch"
    }
}

/// Why a session on a runner of microVMs stopped once its host let its
/// suspended microVM go, `kept` whether its snapshot was.
pub fn let_go_reason(s: &MicrovmSettings, kept: bool) -> String {
    format!(
        "Stopped after its microVM was suspended for {}. {}",
        span(u64::from(s.terminate_after_minutes) * 60),
        carries_on(kept)
    )
}

/// Why a session stopped as its microVM neared the end of its lifetime,
/// which Lambda would have cut it off at.
pub fn ending_reason(kept: bool) -> String {
    format!(
        "Stopped as its microVM neared the 8 hours Lambda gives one. {}",
        carries_on(kept)
    )
}

/// Why a session stopped to make room for a new one, on a runner with as
/// many microVMs as it may have: only one whose snapshot was kept does.
pub fn evicted_reason() -> String {
    format!(
        "Stopped to make room for a new session: its microVM had been suspended the longest. {}",
        carries_on(true)
    )
}

/// Why a session stopped when its suspended microVM wouldn't resume.
pub fn unresumed_reason(why: &str, kept: bool) -> String {
    let next = if kept {
        "the next run carries it on in a new one, with its conversation and the work it hadn't pushed"
    } else {
        "the next run starts it again in a new one, from its task and branch"
    };
    format!("Its microVM couldn't be resumed ({why}): {next}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn managed() -> MicrovmImage {
        MicrovmImage::Managed {
            artifacts: "s3://acme-fctl/microvms".into(),
            build_role_arn: "arn:aws:iam::123456789012:role/fctl-microvm-build".into(),
            name: None,
        }
    }

    fn own(arn: &str) -> MicrovmImage {
        MicrovmImage::Own {
            arn: arn.into(),
            version: None,
        }
    }

    const IMAGE: &str = "arn:aws:lambda:us-east-1:123456789012:microvm-image:fctl-sandbox";

    #[test]
    fn arns_are_read_by_their_parts() {
        let a = image_arn(IMAGE);
        assert_eq!(a.as_ref().map(|a| a.region), Some("us-east-1"));
        assert_eq!(a.map(|a| a.account), Some("123456789012"));
        assert!(image_arn("arn:aws:lambda:us-east-1:123456789012:function:x").is_none());
        assert!(image_arn("arn:aws:lambda:us-east-1:12345:microvm-image:x").is_none());
        assert!(image_arn("arn:aws:lambda:us-east-1:123456789012:microvm-image:a b").is_none());
        assert!(image_arn("arn:aws-cn:lambda:cn-north-1:123456789012:microvm-image:x").is_some());
        assert!(image_arn("arn:azure:lambda:us-east-1:123456789012:microvm-image:x").is_none());
        assert!(role_arn("arn:aws:iam::123456789012:role/service/fctl-microvms").is_some());
        assert!(role_arn("arn:aws:iam:us-east-1:123456789012:role/x").is_none());
        assert!(role_arn("arn:aws:iam::123456789012:user/x").is_none());
        let internet = lambda_connector("aws", "us-east-1", "INTERNET_EGRESS");
        assert_eq!(
            internet,
            "arn:aws:lambda:us-east-1:aws:network-connector:aws-network-connector:INTERNET_EGRESS"
        );
        assert!(connector_arn(&internet).is_some());
        assert!(
            connector_arn("arn:aws:lambda:us-east-1:123456789012:network-connector:nc-1a2b:3")
                .is_some()
        );
        assert!(kms_arn("arn:aws:kms:us-east-1:123456789012:alias/fctl").is_some());
        assert!(kms_arn("arn:aws:kms:us-east-1:123456789012:secret/x").is_none());
        assert!(log_group("/aws/lambda-microvms/fctl"));
        assert!(!log_group("a b"));
    }

    #[test]
    fn the_defaults_check_and_bad_values_name_their_field() {
        assert_eq!(check(&defaults(managed())), Ok(()));
        assert_eq!(check(&defaults(own(IMAGE))), Ok(()));
        let field = |s: MicrovmSettings| check(&s).err().map(|e| e.field);
        assert_eq!(field(defaults(own("nope"))), Some("image.arn"));
        let mut s = defaults(managed());
        s.memory_mb = 3000;
        assert_eq!(field(s), Some("memory_mb"));
        let mut s = defaults(managed());
        s.suspend_after_secs = 30;
        assert_eq!(field(s), Some("suspend_after_secs"));
        let mut s = defaults(managed());
        s.terminate_after_minutes = 480;
        assert_eq!(field(s), Some("terminate_after_minutes"));
        let mut s = defaults(managed());
        s.warm = 5;
        s.max_microvms = 3;
        assert_eq!(field(s), Some("warm"));
        let mut s = defaults(managed());
        s.execution_role_arn = Some("arn:aws:iam::123456789012:policy/x".into());
        assert_eq!(field(s), Some("execution_role_arn"));
        let mut s = defaults(managed());
        s.image = MicrovmImage::Managed {
            artifacts: "https://example.com".into(),
            build_role_arn: "arn:aws:iam::123456789012:role/b".into(),
            name: None,
        };
        assert_eq!(field(s), Some("image.artifacts"));
    }

    #[test]
    fn everything_runs_in_the_images_region() {
        let mut s = defaults(own(IMAGE));
        s.egress_connectors =
            vec!["arn:aws:lambda:eu-west-1:123456789012:network-connector:nc-1".into()];
        let e = check(&s).err();
        assert_eq!(e.as_ref().map(|e| e.field), Some("egress_connectors"));
        assert_eq!(
            e.map(|e| e.message),
            Some(
                "This is in eu-west-1, and the image in us-east-1: they must be in one region"
                    .into()
            )
        );
        s.egress_connectors =
            vec!["arn:aws:lambda:us-east-1:123456789012:network-connector:nc-1".into()];
        assert_eq!(check(&s), Ok(()));
        assert_eq!(region(&s).as_deref(), Some("us-east-1"));
        let mut s = defaults(managed());
        assert_eq!(region(&s), None);
        s.kms_key_arn = Some("arn:aws:kms:eu-north-1:123456789012:key/k".into());
        assert_eq!(region(&s).as_deref(), Some("eu-north-1"));
    }

    #[test]
    fn suspending_and_letting_go_follow_the_settings() {
        let s = defaults(managed());
        assert_eq!(suspend_at(1_000, &s), 91_000);
        assert_eq!(terminate_at(0, &s), 3_600_000);
        // The agent waits until after its host would have let it go.
        assert_eq!(agent_idle_timeout_secs(&s), 90 + 3600 + 300);
        let p = idle_policy(&s);
        assert!(!p.auto_resume);
        assert_eq!(p.max_idle_secs, 28_800);
        assert_eq!(p.suspended_secs, 3600 + 600);
    }

    #[test]
    fn sessions_resume_only_where_an_hour_is_left() {
        let ran = 0;
        let hour = 3_600_000;
        assert!(resumes(ran, 6 * hour));
        assert!(resumes(ran, 7 * hour));
        assert!(!resumes(ran, 7 * hour + 1));
        assert!(!ending(ran, 7 * hour));
        assert!(ending(ran, 8 * hour - ENDING_MS));
        assert_eq!(ends_at(ran), 8 * hour);
    }

    fn vm(id: &str, state: PoolState, started_at: Millis, fingerprint: &str) -> WarmVm {
        WarmVm {
            id: id.into(),
            state,
            started_at,
            fingerprint: fingerprint.into(),
        }
    }

    #[test]
    fn the_pool_keeps_its_warm_microvms_fresh_within_its_room() {
        let now = 10 * 3_600_000;
        // Empty: starts what it wants, three at a time, within its room.
        assert_eq!(
            plan(&[], 2, 20, "a", now),
            PoolPlan {
                start: 2,
                retire: vec![]
            }
        );
        assert_eq!(plan(&[], 5, 20, "a", now).start, WARM_STARTS_AT_ONCE);
        assert_eq!(plan(&[], 5, 1, "a", now).start, 1);
        // Settings changed: the old one goes, a new one starts.
        let old = vm("mvm-old", PoolState::Ready, now - 60_000, "a");
        let p = plan(std::slice::from_ref(&old), 1, 5, "b", now);
        assert_eq!(
            p,
            PoolPlan {
                start: 1,
                retire: vec!["mvm-old".into()]
            }
        );
        // Too old goes too.
        let aged = vm("mvm-aged", PoolState::Ready, now - WARM_MAX_AGE_MS, "a");
        assert_eq!(
            plan(&[aged], 1, 5, "a", now).retire,
            vec!["mvm-aged".to_owned()]
        );
        // Those on their way count; those going don't.
        let warm = [
            vm("mvm-1", PoolState::Ready, now - 1000, "a"),
            vm("mvm-2", PoolState::Changing, now - 10, "a"),
            vm("mvm-3", PoolState::Going, now - 10, "a"),
        ];
        assert_eq!(plan(&warm, 2, 5, "a", now), PoolPlan::default());
        assert_eq!(plan(&warm, 3, 5, "a", now).start, 1);
        // No room, no start.
        assert_eq!(plan(&warm, 3, 0, "a", now).start, 0);
    }

    #[test]
    fn a_session_takes_the_freshest_ready_one_run_with_the_settings_now() {
        let now = 10 * 3_600_000;
        let warm = [
            vm("mvm-1", PoolState::Ready, now - 50_000, "a"),
            vm("mvm-2", PoolState::Ready, now - 10_000, "a"),
            vm("mvm-3", PoolState::Ready, now - 1_000, "b"),
            vm("mvm-4", PoolState::Changing, now - 100, "a"),
        ];
        assert_eq!(
            pick_warm(&warm, "a", now).map(|v| v.id.as_str()),
            Some("mvm-2")
        );
        assert_eq!(pick_warm(&warm, "c", now), None);
    }

    #[test]
    fn the_longest_suspended_whose_snapshot_was_saved_goes_once() {
        let s = |session: &str, since, checkpointed, asked| Suspended {
            session: session.into(),
            since,
            checkpointed,
            asked,
        };
        let mut suspended = vec![
            s("ses_b", 300, true, false),
            // The longest, but its snapshot wasn't saved: it would lose
            // its conversation, so it doesn't go.
            s("ses_a", 100, false, false),
            s("ses_c", 200, true, false),
        ];
        assert_eq!(make_room(&suspended).as_deref(), Some("ses_c"));
        // Asked already: the next start picks the next.
        if let Some(c) = suspended.iter_mut().find(|x| x.session == "ses_c") {
            c.asked = true;
        }
        assert_eq!(make_room(&suspended).as_deref(), Some("ses_b"));
        if let Some(b) = suspended.iter_mut().find(|x| x.session == "ses_b") {
            b.asked = true;
        }
        assert_eq!(make_room(&suspended), None);
    }

    #[test]
    fn fingerprints_change_with_what_a_microvm_is_run_with() {
        let s = defaults(own(IMAGE));
        let a = fingerprint(&s, "1.0");
        assert_eq!(a, fingerprint(&s, "1.0"));
        assert_ne!(a, fingerprint(&s, "2.0"));
        let mut t = s.clone();
        t.execution_role_arn = Some("arn:aws:iam::123456789012:role/x".into());
        assert_ne!(a, fingerprint(&t, "1.0"));
        // Suspending sooner doesn't change how one is run.
        let mut u = s.clone();
        u.suspend_after_secs = 120;
        assert_eq!(a, fingerprint(&u, "1.0"));
    }

    #[test]
    fn spans_read_as_people_say_them() {
        assert_eq!(span(90), "90 seconds");
        assert_eq!(span(60), "1 minute");
        assert_eq!(span(600), "10 minutes");
        assert_eq!(span(3600), "1 hour");
        assert_eq!(span(7200), "2 hours");
        assert_eq!(span(5400), "1h 30m");
        assert_eq!(
            let_go_reason(&defaults(managed()), true),
            "Stopped after its microVM was suspended for 1 hour. A message carries it on in a new one, with its conversation and the work it hadn't pushed"
        );
        // A workspace that keeps no snapshots: its sessions start again.
        assert_eq!(
            ending_reason(false),
            "Stopped as its microVM neared the 8 hours Lambda gives one. A message starts it again in a new one, from its task and branch"
        );
    }
}
