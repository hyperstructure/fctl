//! `fctl runners microvms …`: a runner whose host runs sessions in AWS
//! Lambda microVMs (`fctl host install --driver lambda`): how its microVMs
//! are, and their settings, which its host gets at once.

use crate::style;
use anyhow::{Result, bail};
use clap::Subcommand;
use fctl_client::Api;
use fctl_proto::api::RunnerMicrovms;
use fctl_proto::microvm::{
    MicrovmArch, MicrovmImage, MicrovmImageStatus, MicrovmSettings, MicrovmState, microvm_size,
};

#[derive(Subcommand)]
pub enum MicrovmsCmd {
    /// How a runner's microVMs are: its image, each microVM and the session
    /// it runs, and their settings, for those who manage it (the default).
    Show {
        /// The runner's name or id.
        runner: String,
    },
    /// Change the settings of a runner's microVMs: what you name changes,
    /// the rest stays. A runner with none yet needs its image: --image, or
    /// --artifacts and --build-role for one fctl builds.
    #[command(after_help = "Examples:
  fctl runners microvms set microvms --artifacts s3://acme-fctl/microvms \\
    --build-role arn:aws:iam::123456789012:role/fctl-microvm-build
  fctl runners microvms set microvms \\
    --image arn:aws:lambda:us-east-1:123456789012:microvm-image:agents
  fctl runners microvms set microvms --memory 4g --warm 4 --max 50
  fctl runners microvms set microvms --suspend-after 2m --terminate-after 3h
  fctl runners microvms set microvms \\
    --egress arn:aws:lambda:us-east-1:123456789012:network-connector:nc-0a1b2c
  fctl runners microvms set microvms --first")]
    Set {
        /// The runner's name or id.
        runner: String,
        /// An image of your own, by its ARN (`fctl host microvm-image`
        /// writes what to build it from).
        #[arg(long, value_name = "ARN", conflicts_with_all = ["artifacts", "build_role", "image_name"])]
        image: Option<String>,
        /// With --image, the version to run (default: its latest active one).
        #[arg(long, value_name = "VERSION", requires = "image")]
        image_version: Option<String>,
        /// For an image fctl builds: where its host puts what Lambda builds
        /// it from (s3://bucket/prefix, in the image's region).
        #[arg(long, value_name = "S3_URI")]
        artifacts: Option<String>,
        /// For an image fctl builds: the role Lambda builds it as, which
        /// reads --artifacts.
        #[arg(long, value_name = "ARN")]
        build_role: Option<String>,
        /// For an image fctl builds: its name in the account (default:
        /// fctl-sandbox).
        #[arg(long, value_name = "NAME")]
        image_name: Option<String>,
        /// Each microVM's baseline memory, which it bursts to four times:
        /// 512m, 1g, 2g, 4g or 8g, half a vCPU per GiB.
        #[arg(long, value_name = "SIZE", value_parser = memory_arg)]
        memory: Option<u32>,
        /// The CPU architecture of an image fctl builds: arm64 or x86_64.
        #[arg(long, value_parser = arch_arg)]
        arch: Option<MicrovmArch>,
        /// The IAM role the microVMs run as, whose permissions their agents
        /// have; none for none.
        #[arg(long, value_name = "ARN|none")]
        execution_role: Option<String>,
        /// The egress network connectors they reach out through, separated
        /// by commas; none for Lambda's public internet.
        #[arg(long, value_name = "ARNS|none", value_delimiter = ',')]
        egress: Option<Vec<String>>,
        /// A KMS key that encrypts their configuration; none for an AWS
        /// owned key.
        #[arg(long, value_name = "ARN|none")]
        kms_key: Option<String>,
        /// The CloudWatch Logs log group their output goes to; none for
        /// Lambda's own.
        #[arg(long, value_name = "NAME|none")]
        log_group: Option<String>,
        /// Suspend a session's microVM once it has waited this long with
        /// nothing running: 60s to 1h.
        #[arg(long, value_name = "DURATION", value_parser = seconds_arg)]
        suspend_after: Option<u32>,
        /// Let a suspended microVM go after this long, its session stopping
        /// until a message carries it on in a new one: 5m to 7h.
        #[arg(long, value_name = "DURATION", value_parser = seconds_arg)]
        terminate_after: Option<u32>,
        /// How many microVMs to keep started and suspended for new
        /// sessions: 0 to 20.
        #[arg(long, value_name = "N")]
        warm: Option<u32>,
        /// The most microVMs at once, running and suspended, warm ones
        /// included: what fits the account's quota.
        #[arg(long, value_name = "N")]
        max: Option<u32>,
        /// Run sessions here before the workspace's other runners.
        #[arg(long, conflicts_with = "no_first")]
        first: bool,
        /// Run sessions here as on any other runner.
        #[arg(long)]
        no_first: bool,
    },
}

/// `512m`, `2g`, `2048`.
fn memory_arg(s: &str) -> std::result::Result<u32, String> {
    let t = s.trim().to_lowercase();
    let mb = if let Some(g) = t
        .strip_suffix("gib")
        .or(t.strip_suffix("gb"))
        .or(t.strip_suffix('g'))
    {
        g.trim().parse::<u32>().map(|g| g * 1024).ok()
    } else if let Some(m) = t
        .strip_suffix("mib")
        .or(t.strip_suffix("mb"))
        .or(t.strip_suffix('m'))
    {
        m.trim().parse::<u32>().ok()
    } else {
        t.parse::<u32>().ok()
    };
    mb.filter(|mb| microvm_size(*mb).is_some())
        .ok_or_else(|| format!("{s:?}: use 512m, 1g, 2g, 4g or 8g"))
}

fn arch_arg(s: &str) -> std::result::Result<MicrovmArch, String> {
    MicrovmArch::parse(&s.trim().to_lowercase())
        .ok_or_else(|| format!("{s:?}: use arm64 or x86_64"))
}

/// `90s`, `2m`, `1h`, `1h30m`, in seconds.
fn seconds_arg(s: &str) -> std::result::Result<u32, String> {
    let t = s.trim().to_lowercase();
    let mut total: u64 = 0;
    let mut digits = String::new();
    for c in t.chars() {
        match c {
            '0'..='9' => digits.push(c),
            's' | 'm' | 'h' if !digits.is_empty() => {
                let n: u64 = digits
                    .parse()
                    .map_err(|_| format!("{s:?}: not a duration"))?;
                total += n * match c {
                    's' => 1,
                    'm' => 60,
                    _ => 3600,
                };
                digits.clear();
            }
            _ => return Err(format!("{s:?} needs units: 90s, 2m, 1h or 1h30m")),
        }
    }
    if !digits.is_empty() || total == 0 {
        return Err(format!("{s:?} needs units: 90s, 2m, 1h or 1h30m"));
    }
    u32::try_from(total).map_err(|_| format!("{s:?} is too long"))
}

/// `none` (or empty) for nothing, else the value.
fn or_none(v: String) -> Option<String> {
    let t = v.trim();
    (!t.is_empty() && !t.eq_ignore_ascii_case("none")).then(|| t.to_owned())
}

pub async fn run(api: &Api, cmd: MicrovmsCmd, json: bool) -> Result<()> {
    match cmd {
        MicrovmsCmd::Show { runner } => {
            let r = crate::cmd::admin::find_runner(api, &runner).await?;
            let m = api.runner_microvms(r.id.as_str()).await?;
            if json {
                return style::print_json(&m);
            }
            print(&r.name, &m);
            Ok(())
        }
        MicrovmsCmd::Set {
            runner,
            image,
            image_version,
            artifacts,
            build_role,
            image_name,
            memory,
            arch,
            execution_role,
            egress,
            kms_key,
            log_group,
            suspend_after,
            terminate_after,
            warm,
            max,
            first,
            no_first,
        } => {
            let r = crate::cmd::admin::find_runner(api, &runner).await?;
            let now = api.runner_microvms(r.id.as_str()).await?;
            if !now.manage {
                bail!(
                    "Only {}'s owner, the admins of the workspace it belongs to, and instance admins change its microVMs",
                    r.name
                );
            }
            // The image first: the rest starts from what it has, or the
            // defaults.
            let image = match (
                image,
                artifacts,
                build_role,
                now.settings.as_ref().map(|s| &s.image),
            ) {
                (Some(arn), _, _, _) => Some(MicrovmImage::Own {
                    arn,
                    version: image_version,
                }),
                (None, artifacts, role, current)
                    if artifacts.is_some() || role.is_some() || image_name.is_some() =>
                {
                    let (a0, r0, n0) = match current {
                        Some(MicrovmImage::Managed {
                            artifacts,
                            build_role_arn,
                            name,
                        }) => (
                            Some(artifacts.clone()),
                            Some(build_role_arn.clone()),
                            name.clone(),
                        ),
                        _ => (None, None, None),
                    };
                    let (Some(artifacts), Some(build_role_arn)) = (artifacts.or(a0), role.or(r0))
                    else {
                        bail!("An image fctl builds needs --artifacts and --build-role");
                    };
                    Some(MicrovmImage::Managed {
                        artifacts,
                        build_role_arn,
                        name: image_name.or(n0),
                    })
                }
                _ => None,
            };
            let mut s = match (now.settings.clone(), image) {
                (Some(mut s), Some(image)) => {
                    s.image = image;
                    s
                }
                (Some(s), None) => s,
                (None, Some(image)) => fctl_domain::microvm::defaults(image),
                (None, None) => bail!(
                    "{} has no microVM settings yet: name its image, with --image for one of your own, or --artifacts and --build-role for one fctl builds",
                    r.name
                ),
            };
            if let Some(m) = memory {
                s.memory_mb = m;
            }
            if let Some(a) = arch {
                s.arch = Some(a);
            }
            if let Some(role) = execution_role {
                s.execution_role_arn = or_none(role);
            }
            if let Some(egress) = egress {
                s.egress_connectors = egress.into_iter().filter_map(or_none).collect();
            }
            if let Some(k) = kms_key {
                s.kms_key_arn = or_none(k);
            }
            if let Some(g) = log_group {
                s.log_group = or_none(g);
            }
            if let Some(secs) = suspend_after {
                s.suspend_after_secs = secs;
            }
            if let Some(secs) = terminate_after {
                if secs % 60 != 0 {
                    bail!("--terminate-after takes whole minutes: 5m to 7h");
                }
                s.terminate_after_minutes = secs / 60;
            }
            if let Some(w) = warm {
                s.warm = w;
            }
            if let Some(m) = max {
                s.max_microvms = m;
            }
            if first {
                s.first = true;
            }
            if no_first {
                s.first = false;
            }
            if let Err(e) = fctl_domain::microvm::check(&s) {
                bail!("{}: {}", e.field.replace('_', "-"), e.message);
            }
            let m = api.put_runner_microvms(r.id.as_str(), &s).await?;
            if json {
                return style::print_json(&m);
            }
            println!(
                "{} Saved {}'s microVM settings: its host runs new microVMs with them.",
                style::accent("✓"),
                style::bold(&r.name)
            );
            println!();
            print(&r.name, &m);
            Ok(())
        }
    }
}

fn mib(mb: u32) -> String {
    match mb {
        m if m % 1024 == 0 => format!("{} GiB", m / 1024),
        m => format!("{m} MiB"),
    }
}

fn vcpus(milli: u32) -> String {
    match milli {
        m if m % 1000 == 0 => format!("{} vCPU{}", m / 1000, if m == 1000 { "" } else { "s" }),
        m => format!("{} vCPU", f64::from(m) / 1000.0),
    }
}

fn print(name: &str, m: &RunnerMicrovms) {
    let report = m.report.as_ref();
    let place = report
        .and_then(|r| r.region.clone())
        .map(|r| format!(" in {r}"))
        .unwrap_or_default();
    println!("{} · AWS Lambda microVMs{place}", style::bold(name));
    if let Some(p) = report.and_then(|r| r.problem.as_ref()) {
        println!("{}", style::amber(&format!("  {}", p.message)));
    }
    if let Some(i) = report.and_then(|r| r.image.as_ref()) {
        let size = i
            .size
            .map(|s| {
                let peak = s.peak();
                format!(
                    ", {} · {} (bursts to {} · {} vCPUs)",
                    mib(s.memory_mb),
                    vcpus(s.vcpu_milli),
                    mib(peak.memory_mb),
                    peak.cpus
                )
            })
            .unwrap_or_default();
        let state = match i.status {
            MicrovmImageStatus::Ready => style::accent("ready"),
            MicrovmImageStatus::Building => style::blue(&format!(
                "building for fctl {}",
                i.building.as_deref().unwrap_or("?")
            )),
            MicrovmImageStatus::Failed => style::red("its last build failed"),
            MicrovmImageStatus::Missing => style::red("missing"),
        };
        let version = i
            .version
            .as_deref()
            .map(|v| format!(" {v}"))
            .unwrap_or_default();
        let fctl = i
            .fctl_version
            .as_deref()
            .map(|v| format!(" (fctl {v})"))
            .unwrap_or_default();
        println!(
            "  Image      {}{version}{fctl}{size}: {state}",
            i.arn.rsplit(':').next().unwrap_or(&i.arn)
        );
        if let Some(e) = &i.error {
            println!("{}", style::dim(&format!("             {e}")));
        }
    }
    if let Some(r) = report {
        println!(
            "  MicroVMs   {} running · {} suspended · {} warm{}: {} of {}",
            r.running,
            r.suspended,
            r.warm,
            if r.changing > 0 {
                format!(" · {} changing", r.changing)
            } else {
                String::new()
            },
            r.running + r.suspended + r.warm + r.changing,
            r.max
        );
    } else {
        println!(
            "{}",
            style::dim("  Its host hasn't said how its microVMs are yet.")
        );
    }
    if let Some(s) = &m.settings {
        print_settings(s);
    } else if m.manage {
        println!(
            "{}",
            style::amber(
                "  No settings yet: `fctl runners microvms set` names its image, and its host starts."
            )
        );
    }
    let vms = report.map(|r| r.vms.as_slice()).unwrap_or_default();
    if vms.is_empty() {
        return;
    }
    println!();
    println!("  {:<11} {:<44} {:<10} ID", "STATE", "SESSION", "SINCE");
    let now = style::now_ms();
    for v in vms {
        let state = match (v.session.is_some(), v.state) {
            (false, MicrovmState::Suspended) => "warm",
            (_, MicrovmState::Running) => "running",
            (_, MicrovmState::Suspended) => "suspended",
            (_, MicrovmState::Starting) => "starting",
            (_, MicrovmState::Suspending) => "suspending",
            (_, MicrovmState::Resuming) => "resuming",
            (_, MicrovmState::Terminating) => "going",
        };
        let session = match &v.session {
            Some(id) => match m.sessions.iter().find(|s| &s.id == id) {
                Some(s) => format!("{}#{} {}", s.project_slug, s.number, s.title),
                None => "a session".to_owned(),
            },
            None => "—".to_owned(),
        };
        let session: String = session.chars().take(44).collect();
        let since = style::ago_from(v.since, now);
        let note = match v.terminates_at {
            Some(t) => format!("  goes {}", style::until(t)),
            None => String::new(),
        };
        println!(
            "  {state:<11} {session:<44} {since:<10} {}{}",
            v.id,
            style::dim(&note)
        );
    }
}

fn print_settings(s: &MicrovmSettings) {
    let image = match &s.image {
        MicrovmImage::Managed {
            artifacts,
            build_role_arn,
            name,
        } => format!(
            "fctl builds {} from {artifacts}, as {build_role_arn}",
            name.as_deref()
                .unwrap_or(fctl_proto::microvm::DEFAULT_IMAGE_NAME)
        ),
        MicrovmImage::Own { arn, version } => format!(
            "{arn}{}",
            version
                .as_deref()
                .map(|v| format!(" version {v}"))
                .unwrap_or_default()
        ),
    };
    let size = microvm_size(s.memory_mb)
        .map(|z| format!("{} · {}", mib(z.memory_mb), vcpus(z.vcpu_milli)))
        .unwrap_or_else(|| mib(s.memory_mb));
    let span = |secs: u64| fctl_domain::microvm::span(secs);
    println!("  Settings   {image}");
    println!(
        "             {size}, {}",
        match s.arch.unwrap_or_default() {
            MicrovmArch::Arm64 => "arm64",
            MicrovmArch::X86_64 => "x86_64",
        }
    );
    println!(
        "             suspends after {} with nothing running, lets go after {} suspended",
        span(u64::from(s.suspend_after_secs)),
        span(u64::from(s.terminate_after_minutes) * 60)
    );
    println!(
        "             keeps {} warm, {} at most{}",
        s.warm,
        s.max_microvms,
        if s.first {
            ", runs sessions here first"
        } else {
            ""
        }
    );
    println!(
        "             runs as {}, reaches out through {}",
        s.execution_role_arn.as_deref().unwrap_or("no role"),
        if s.egress_connectors.is_empty() {
            "Lambda's public internet".to_owned()
        } else {
            s.egress_connectors.join(", ")
        }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_durations_read_as_people_write_them() {
        assert_eq!(memory_arg("2g"), Ok(2048));
        assert_eq!(memory_arg("512m"), Ok(512));
        assert_eq!(memory_arg("4GiB"), Ok(4096));
        assert!(memory_arg("3g").is_err());
        assert_eq!(seconds_arg("90s"), Ok(90));
        assert_eq!(seconds_arg("2m"), Ok(120));
        assert_eq!(seconds_arg("1h30m"), Ok(5400));
        assert!(seconds_arg("90").is_err());
        assert!(seconds_arg("m").is_err());
        assert_eq!(arch_arg("x86_64"), Ok(MicrovmArch::X86_64));
        assert_eq!(or_none("none".into()), None);
        assert_eq!(or_none(" arn ".into()).as_deref(), Some("arn"));
    }
}
