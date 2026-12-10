//! `fctl claude …`: connect a Claude subscription.

use crate::config;
use crate::style;
use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use fctl_domain::usage::{self as plan, Standing};
use fctl_proto::api::{
    ClaudeCredentialInfo, ClaudeLoginRunner, ClaudeLoginState, CredentialStatus, PlanLimit, Runner,
    RunnerStatus, UpdateMeRequest,
};

use std::time::Duration;

#[derive(Subcommand)]
pub enum ClaudeCmd {
    /// Connect your subscription: a long-lived token, which lasts a year
    /// (recommended for sessions that run around the clock), the token you
    /// keep on your runners, or a full login (Remote Control), which Claude
    /// ends after a while.
    Connect {
        /// A token from `claude setup-token` (otherwise you are asked for one).
        #[arg(long, conflicts_with_all = ["login", "on_runners"])]
        token: Option<String>,
        /// Sign in with claude.ai, in a sandbox on one of your runners, or,
        /// when none is online, on one that runs your sessions, which it names
        /// first, instead (enables Remote Control and claude.ai connectors;
        /// its sessions stop when Claude ends the login, until you sign in
        /// again).
        #[arg(long, conflicts_with = "on_runners")]
        login: bool,
        /// Run your sessions on the token you keep on your runners (`fctl
        /// host claude set-token` there), which you never give to fctl. Your
        /// sessions then run only on those runners.
        #[arg(long)]
        on_runners: bool,
        /// The day `claude setup-token` made the token (YYYY-MM-DD, today
        /// or yesterday): it runs out a year on. Without it, fctl counts
        /// the year from today and says it runs out around then.
        #[arg(long, value_name = "DAY", conflicts_with_all = ["login", "on_runners"], value_parser = super::claude_overview::made_at)]
        made_at: Option<i64>,
        /// A name that says what it is for ("Work seat"), which you tell
        /// your connections apart by here, in the web app and in each
        /// workspace's choice of connection. `fctl claude rename` changes it.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
    },
    /// Name one of your connections, or take its name away, so that you
    /// can tell them apart: the name goes before its account and its kind
    /// wherever it is shown. Only you see it, never your workspaces'
    /// admins.
    #[command(
        after_help = "Examples:\n  fctl claude rename crd_01KF… \"Romanesco seat\"\n  fctl claude rename ada@example.com Personal\n  fctl claude rename Personal --clear"
    )]
    Rename {
        /// The connection: its id (`fctl claude status` lists them), its
        /// account, its name, or `on-runners`.
        connection: String,
        /// Its new name, at most 80 characters.
        #[arg(required_unless_present = "clear", conflicts_with = "clear")]
        name: Option<String>,
        /// Take its name away: it goes by its account, else its kind.
        #[arg(long)]
        clear: bool,
    },
    /// Show connected subscriptions, when Claude last answered each, when a
    /// long-lived token runs out, and how much of each plan's limits is used.
    Status,
    /// Change how your sessions use your Claude subscription.
    #[command(
        after_help = "Examples:\n  fctl claude set --stand-in on\n  fctl claude set --stand-in off"
    )]
    Set {
        /// Keep your Claude token out of sandboxes (experimental): Claude
        /// gets a stand-in that Anthropic refuses, and the runner puts your
        /// token in as each of Claude's requests leaves for the Anthropic
        /// API, so agents can neither read it nor send it anywhere. It
        /// applies to sessions that start after you change it. Remote
        /// Control and claude.ai connectors may not work while it's on.
        /// Turning it off may ask you to confirm it's you.
        #[arg(long, value_name = "ON|OFF", value_parser = clap::builder::BoolishValueParser::new(), hide_possible_values = true, required = true)]
        stand_in: Option<bool>,
    },
}

/// What `fctl claude status` says of the stand-in, which `fctl claude set
/// --stand-in` changes.
fn stand_in_line(on: bool) -> String {
    if on {
        "Your token stays out of sandboxes: Claude gets a stand-in, and the runner puts your token in as Claude's requests leave for the Anthropic API (experimental).".into()
    } else {
        "Your sessions' sandboxes get your token, where their agents can read it: `fctl claude set --stand-in on` keeps it out (experimental).".into()
    }
}

/// What names the connection you keep on your runners, wherever a
/// connection is asked for.
pub(crate) const ON_RUNNERS: &str = "on-runners";

/// What to say to someone with no Claude connection.
pub(crate) const NO_CONNECTION: &str =
    "You have no Claude connection yet: connect one with `fctl claude connect`.";

/// How a connection reads in lists: the name its person gave it, else its
/// account, else its kind.
fn name(c: &ClaudeCredentialInfo) -> String {
    c.label
        .clone()
        .or_else(|| c.account_email.clone())
        .unwrap_or_else(|| {
            if c.on_runners {
                "On your runners".into()
            } else {
                c.kind.as_str().into()
            }
        })
}

/// What sort of connection it is: `oauth · Remote Control · max`, or
/// `kept on your runners · inference only`, with `ultra` for Claude's Ultra
/// plan ([`fctl_domain::usage::is_ultra`]).
fn about(c: &ClaudeCredentialInfo) -> String {
    let mut about = format!(
        "{} · {}",
        if c.on_runners {
            "kept on your runners"
        } else {
            c.kind.as_str()
        },
        if c.remote_control {
            "Remote Control"
        } else {
            "inference only"
        }
    );
    if fctl_domain::usage::is_ultra(
        c.subscription_type.as_deref(),
        c.rate_limit_tier.as_deref(),
        &c.usage,
    ) {
        about.push_str(" · ultra");
    } else if let Some(t) = &c.subscription_type {
        about.push_str(&format!(" · {t}"));
    }
    about
}

/// One of your connections that sessions can run on: the one
/// [`find_connection`] finds, while it works.
pub(crate) fn pick_connection<'a>(
    mine: &'a [ClaudeCredentialInfo],
    which: &str,
    now: i64,
) -> Result<&'a ClaudeCredentialInfo> {
    let c = find_connection(mine, which, now)?;
    if c.status != CredentialStatus::Active {
        bail!(
            "{} ({}) needs reconnecting, so sessions can't run on it: `fctl claude connect` adds a new connection",
            name(c),
            c.id
        );
    }
    Ok(c)
}

/// One of your connections: the one whose id is `which`, the one you keep
/// on your runners for `on-runners`, else the one whose name or account it
/// is, the working one where several are.
fn find_connection<'a>(
    mine: &'a [ClaudeCredentialInfo],
    which: &str,
    now: i64,
) -> Result<&'a ClaudeCredentialInfo> {
    let found = mine.iter().find(|c| c.id.as_str() == which).or_else(|| {
        (which == ON_RUNNERS)
            .then(|| mine.iter().find(|c| c.on_runners))
            .flatten()
    });
    if which == ON_RUNNERS && found.is_none() {
        bail!(
            "You keep no Claude token on your runners yet: run `fctl claude connect --on-runners`, and `fctl host claude set-token` on your runners"
        );
    }
    let c = match found {
        Some(c) => c,
        None => {
            let named: Vec<&ClaudeCredentialInfo> = mine
                .iter()
                .filter(|c| {
                    [&c.label, &c.account_email]
                        .into_iter()
                        .flatten()
                        .any(|n| n.eq_ignore_ascii_case(which))
                })
                .collect();
            let working: Vec<&ClaudeCredentialInfo> = named
                .iter()
                .copied()
                .filter(|c| c.status == CredentialStatus::Active)
                .collect();
            match (working.as_slice(), named.first().copied()) {
                ([c], _) => *c,
                // It needs reconnecting, which pick_connection says.
                ([], Some(c)) => c,
                ([], None) if mine.is_empty() => bail!(NO_CONNECTION),
                ([], None) => bail!(
                    "None of your Claude connections is {which}. `fctl claude status` lists them, with their ids."
                ),
                (several, _) => bail!(
                    "{} of your Claude connections are {which}; use one of their ids:\n{}",
                    several.len(),
                    several
                        .iter()
                        .map(|c| {
                            let added = style::ago_from(c.created_at, now);
                            format!("  {}  {} · added {added}", c.id, about(c))
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
            }
        }
    };
    Ok(c)
}

/// What a connection's state says under it: when Claude refused it, when
/// its long-lived token runs out and when Claude last answered it. None
/// while there's nothing to say.
fn state_line(c: &ClaudeCredentialInfo, now: i64) -> Option<String> {
    use super::claude_overview::{left_words, runs_out_words, short_day};
    if c.status != CredentialStatus::Active {
        let on = c
            .ended_at
            .map(|at| format!(" on {}", short_day(at, now)))
            .unwrap_or_default();
        return Some(style::red(
            &if c.kind == fctl_proto::runner::ClaudeCredentialKind::Oauth {
                format!(
                    "Claude ended this login{on}: sign in again with `fctl claude connect --login`, or connect a long-lived token with `fctl claude connect`."
                )
            } else if c.on_runners {
                // It works again once a new token is on the runners and
                // connected again: another connection wouldn't bring it back.
                format!(
                    "Claude refused it{on}: make a new one with `claude setup-token`, keep it on your runners with `fctl host claude set-token`, then run `fctl claude connect --on-runners`."
                )
            } else if c.provisioned {
                format!(
                    "Claude refused it{on}: your admins set it, so ask them for a new one, or connect one of your own with `claude setup-token`, then `fctl claude connect`."
                )
            } else {
                format!(
                    "Claude refused it{on}: connect a new one with `claude setup-token`, then `fctl claude connect`."
                )
            },
        ));
    }
    let mut parts = Vec::new();
    // A long-lived token runs out; a login Claude renews, and one kept on
    // runners fctl never reads.
    if c.kind == fctl_proto::runner::ClaudeCredentialKind::SetupToken
        && !c.on_runners
        && let Some(at) = c.expires_at
    {
        let text = format!(
            "runs out {} ({}){}",
            runs_out_words(at, c.expiry_estimated, now),
            left_words(at, now),
            if c.expiry_estimated {
                ", a year after you connected it: fctl can't read the date from the token"
            } else {
                ""
            }
        );
        parts.push(if at <= now {
            style::red(&text)
        } else if fctl_domain::claude_oversight::soon(at, now) {
            style::amber(&format!(
                "{text}. Make a new one with `claude setup-token` and connect it before then, or your sessions stop"
            ))
        } else {
            text
        });
    }
    if let Some(at) = c.answered_at {
        parts.push(format!("Claude answered {}", style::ago_from(at, now)));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// A credential's plan limits, one line each, as sessions last reported them.
fn print_usage(usage: &[PlanLimit]) {
    let Some(reported) = usage.iter().map(|l| l.observed_at).max() else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let labels: Vec<String> = usage.iter().map(|l| plan::label(&l.window)).collect();
    let width = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    for (l, label) in usage.iter().zip(labels) {
        let resets = l
            .resets_at
            .map(|t| format!("resets {}", style::until(t)))
            .unwrap_or_default();
        let used = l
            .utilization
            .map(|u| format!("{}% used", (u * 100.0).round()));
        let line = match plan::standing(l, now) {
            Standing::Reset => style::dim(&format!(
                "started over {}",
                l.resets_at.map(style::ago).unwrap_or_default()
            )),
            Standing::Reached => style::red(&join(&["limit reached".into(), resets])),
            Standing::Critical => style::red(&join(&[used.unwrap_or_default(), resets])),
            Standing::Close => style::amber(&join(&[used.unwrap_or_default(), resets])),
            Standing::Fine => join(&[used.unwrap_or_default(), resets]),
        };
        println!("    {label:<width$}  {line}");
    }
    println!(
        "    {}",
        style::dim(&format!("reported by a session {}", style::ago(reported)))
    );
}

/// Your runners and whether each keeps your Claude token, for a connection
/// whose token is kept on them: `kept on studio-mac (online); none on
/// build-box`.
fn runners_line(runners: &[Runner]) -> String {
    let mine: Vec<&Runner> = runners.iter().filter(|r| r.yours).collect();
    if mine.is_empty() {
        return style::amber(
            "You have no runners yet, so sessions on it wait: `fctl host install` makes this machine one.",
        );
    }
    let state = |r: &Runner| match r.status {
        RunnerStatus::Online => "online",
        RunnerStatus::Offline => "offline",
        RunnerStatus::Disabled => "disabled",
    };
    let keeping: Vec<String> = mine
        .iter()
        .filter(|r| r.claude_token.is_some_and(|t| t.kept()))
        .map(|r| format!("{} ({})", r.name, state(r)))
        .collect();
    let without: Vec<String> = mine
        .iter()
        .filter(|r| !r.claude_token.is_some_and(|t| t.kept()))
        .map(|r| r.name.clone())
        .collect();
    if keeping.is_empty() {
        return style::amber(
            "None of your runners keeps it yet, so sessions on it wait. On a runner, run `claude setup-token`, then `fctl host claude set-token`: the runner tells fctl within 15 seconds.",
        );
    }
    let mut line = format!("kept on {}", keeping.join(", "));
    if !without.is_empty() {
        line.push_str(&format!("; not on {}", without.join(", ")));
    }
    line
}

fn join(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(", ")
}

pub async fn run(server: Option<&str>, cmd: ClaudeCmd, json: bool) -> Result<()> {
    let api = config::api(server)?;
    match cmd {
        ClaudeCmd::Status => {
            let me = super::auth::account(&api).await?;
            if json {
                return style::print_json(&me.claude);
            }
            if me.claude.is_empty() {
                println!("No Claude subscription connected. Run `fctl claude connect`.");
            }
            // Which runners keep the token of a connection kept on them.
            let runners = if me.claude.iter().any(|c| c.on_runners) {
                api.runners().await.map(|l| l.runners).ok()
            } else {
                None
            };
            for c in &me.claude {
                println!(
                    "{} {} · {}{}{}{}",
                    if c.is_default {
                        style::accent("●")
                    } else {
                        style::dim("○")
                    },
                    style::terminal_safe(&name(c)),
                    // A named login says its account too.
                    c.label
                        .as_ref()
                        .and(c.account_email.as_ref())
                        .map(|a| format!("{a} · "))
                        .unwrap_or_default(),
                    about(c),
                    if c.status == CredentialStatus::Active {
                        String::new()
                    } else {
                        format!(" · {}", style::red("needs reconnecting"))
                    },
                    style::dim(&format!(" · {}", c.id))
                );
                if let Some(line) = state_line(c, style::now_ms()) {
                    println!("    {line}");
                }
                if c.on_runners
                    && let Some(runners) = &runners
                {
                    println!("    {}", runners_line(runners));
                }
                print_usage(&c.usage);
            }
            if !me.claude.is_empty() {
                println!();
                println!("{}", style::dim(&stand_in_line(me.claude_stand_in)));
            }
            Ok(())
        }
        ClaudeCmd::Set { stand_in } => {
            let me = api
                .update_me(&UpdateMeRequest {
                    claude_stand_in: stand_in,
                    ..Default::default()
                })
                .await?;
            if json {
                return style::print_json(&me);
            }
            println!(
                "{} {}",
                style::accent("✓"),
                stand_in_line(me.claude_stand_in)
            );
            Ok(())
        }
        ClaudeCmd::Rename {
            connection,
            name: new,
            clear,
        } => {
            // A blank name (an unset variable, say) takes nothing away:
            // only --clear does.
            let label = if clear {
                None
            } else {
                Some(checked_name(new.as_deref())?)
            };
            let me = super::auth::account(&api).await?;
            let c = find_connection(&me.claude, &connection, style::now_ms())?;
            let me = api.rename_claude(c.id.as_str(), label).await?;
            if json {
                return style::print_json(&me);
            }
            if let Some(c) = me.claude.iter().find(|r| r.id == c.id) {
                println!(
                    "{} {} {}",
                    style::accent("✓"),
                    if c.label.is_some() {
                        "Named it"
                    } else {
                        "It goes by its account or its kind again:"
                    },
                    style::terminal_safe(&name(c))
                );
            }
            Ok(())
        }
        // Before anything connects, so that a name the control plane would
        // refuse doesn't leave a connection behind an error.
        ClaudeCmd::Connect { name: Some(n), .. } if checked_name(Some(&n)).is_err() => {
            checked_name(Some(&n)).map(|_| ())
        }
        ClaudeCmd::Connect {
            on_runners: true,
            name: label,
            ..
        } => {
            let me = api.add_claude_on_runners(label).await?;
            if json {
                return style::print_json(&me);
            }
            println!(
                "{} New sessions run on the Claude token you keep on your runners: you never give it to fctl.",
                style::accent("✓")
            );
            match api.runners().await {
                Ok(list) => println!("  {}", runners_line(&list.runners)),
                Err(e) => println!(
                    "  {}",
                    style::dim(&format!("Could not list your runners: {e}"))
                ),
            }
            println!(
                "  {}",
                style::dim(
                    "Your sessions on it run only on your runners that keep it, and wait while none of them is online."
                )
            );
            Ok(())
        }
        ClaudeCmd::Connect {
            token,
            login: false,
            made_at,
            name: label,
            ..
        } => {
            // Before the token is asked for: a day it can't be is said now.
            if let Some(at) = made_at
                && let Some(problem) =
                    fctl_domain::claude_oversight::made_at_problem(at, style::now_ms())
            {
                bail!("{problem}");
            }
            let token = match token {
                Some(t) => t,
                None => {
                    println!(
                        "Sessions run on your own Claude subscription (never on API billing)."
                    );
                    println!("Create a long-lived token on any machine with Claude Code:");
                    println!();
                    println!("    {}", style::accent("claude setup-token"));
                    println!();
                    crate::prompt::read_setup_token("Paste the token (input hidden): ")?
                }
            };
            // The control plane checks it too; this says what is wrong
            // before anything is sent.
            let token =
                fctl_domain::claude::setup_token(&token).map_err(|problem| anyhow!("{problem}"))?;
            let me = api.add_claude_token(&token, label, made_at).await?;
            if json {
                return style::print_json(&me);
            }
            println!(
                "{} Connected. New sessions run on this subscription.",
                style::accent("✓")
            );
            // The one just connected is the default now: a new one, or the
            // one that had the same token, which runs out when it did.
            if let Some(c) = me.claude.iter().find(|c| {
                c.is_default
                    && c.kind == fctl_proto::runner::ClaudeCredentialKind::SetupToken
                    && !c.on_runners
            }) && let Some(at) = c.expires_at
            {
                let now = style::now_ms();
                println!(
                    "{}",
                    style::dim(&format!(
                        "It runs out {}{}: fctl tells you 30 and 7 days before.",
                        super::claude_overview::runs_out_words(at, c.expiry_estimated, now),
                        if c.expiry_estimated {
                            ", a year after fctl first got it (`--made-at` says when `claude setup-token` made it)"
                        } else {
                            ""
                        }
                    ))
                );
            }
            println!(
                "{}",
                style::dim(
                    "For Remote Control (follow sessions in the Claude apps), run `fctl claude connect --login`."
                )
            );
            Ok(())
        }
        ClaudeCmd::Connect {
            login: true,
            name: label,
            ..
        } => {
            let mut job = api.start_claude_login().await?;
            match &job.runner {
                Some(r) if r.yours => println!(
                    "Starting the official `claude auth login` in a sandbox on {}, one of your runners…",
                    style::terminal_safe(&r.name)
                ),
                _ => println!("Starting the official `claude auth login` in a sandbox…"),
            }
            let mut prompted = false;
            // The runner someone else's it ran on was named on, once each.
            let mut told = None;
            for _ in 0..900 {
                if let Some(r) = job.runner.as_ref().filter(|r| !r.yours)
                    && told.as_ref() != Some(&r.id)
                {
                    told = Some(r.id.clone());
                    println!();
                    println!("{}", style::amber(&others_runner(r)));
                    if !go_on("Go on with the sign-in? [y/N] ")? {
                        bail!("Stopped before signing in: nothing was connected.");
                    }
                }
                match &job.state {
                    ClaudeLoginState::AwaitingCode { url } if !prompted => {
                        prompted = true;
                        // From the host the sign-in runs on, through the
                        // control plane: only Claude's page is opened.
                        if !fctl_domain::remote_control::is_login_url(url) {
                            bail!(
                                "The sign-in link isn't on claude.ai, so it wasn't opened: {}. Start again, or connect a long-lived token with `fctl claude connect`.",
                                style::terminal_safe(url)
                            );
                        }
                        println!();
                        println!("1. Open this link and approve: {}", style::accent(url));
                        let _ = crate::cmd::auth::open_browser(url);
                        println!("2. Copy the code claude.ai shows you.");
                        let code = crate::prompt::read_secret("3. Paste it here (input hidden): ")?;
                        job = api.submit_claude_code(&job.id.0, &code).await?;
                        continue;
                    }
                    ClaudeLoginState::Succeeded { credential_id } => {
                        // A sign-in takes no name: the connection it made
                        // gets it once it's there. It's connected whatever
                        // the name does, so a failed rename only warns.
                        if let Some(label) = &label
                            && let Err(e) = api
                                .rename_claude(
                                    credential_id.as_str(),
                                    Some(label.trim().to_owned()),
                                )
                                .await
                        {
                            eprintln!(
                                "{}",
                                style::amber(&format!(
                                    "Connected, but not named: {e}. Name it with `fctl claude rename {credential_id} <name>`."
                                ))
                            );
                        }
                        if json {
                            return style::print_json(&job);
                        }
                        println!(
                            "{} Connected with a full Claude login: sessions can enable Remote Control.",
                            style::accent("✓")
                        );
                        return Ok(());
                    }
                    ClaudeLoginState::Failed { error } => bail!("The sign-in failed: {error}"),
                    _ => {}
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                job = api.claude_login(&job.id.0).await?;
            }
            bail!("The sign-in timed out")
        }
    }
}

/// A connection's new name, as the control plane takes it: trimmed, not
/// blank, at most 80 characters.
fn checked_name(name: Option<&str>) -> Result<String> {
    let name = name.unwrap_or_default();
    if name.trim().is_empty() {
        bail!("Give it a name, or take its name away with --clear");
    }
    fctl_domain::validate::name("label", name).map_err(|e| anyhow::anyhow!(e.message))
}

/// What `fctl claude connect --login` says of the runner its sign-in runs
/// on, when it isn't one of the person's own: whose it is, and what its
/// host could do with the login (docs/security.md).
fn others_runner(runner: &ClaudeLoginRunner) -> String {
    let owner = runner.owner.as_deref().map(style::terminal_safe);
    let whose = match &owner {
        Some(o) => format!("{o}'s runner"),
        None => "a runner".to_owned(),
    };
    format!(
        "This sign-in runs on {name}, {whose} that runs your sessions, because none of yours is online. Its machine sees your Claude login's long-lived tokens as they pass to fctl: it could keep them, or connect a Claude account of its own in place of yours, on which your sessions would then run. Go on only if you trust {trust} with your Claude account; otherwise start one of your runners and run this again, or connect a long-lived token with `fctl claude connect`.",
        name = style::terminal_safe(&runner.name),
        trust = owner.as_deref().unwrap_or("its owner"),
    )
}

/// Asks whether to go on, on the terminal: only a yes does. Ending the
/// input (Ctrl-D) says no.
fn go_on(question: &str) -> Result<bool> {
    use std::io::{BufRead, Write};
    print!("{question}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(matches!(line.trim(), "y" | "Y" | "yes" | "Yes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_whose_runner_a_sign_in_runs_on() {
        let runner = ClaudeLoginRunner {
            id: fctl_proto::RunnerId("rnr_1".into()),
            name: "build\u{1b}[2J box".into(),
            yours: false,
            owner: Some("Ada Lovelace".into()),
        };
        let said = others_runner(&runner);
        assert!(said.starts_with("This sign-in runs on build"), "{said}");
        assert!(said.contains("Ada Lovelace's runner that runs your sessions"));
        assert!(said.contains("trust Ada Lovelace with your Claude account"));
        // Names come from other people: no terminal controls.
        assert!(!said.contains('\u{1b}'));
        let enrolled = ClaudeLoginRunner {
            owner: None,
            ..runner
        };
        assert!(others_runner(&enrolled).contains("a runner that runs your sessions"));
        assert!(others_runner(&enrolled).contains("trust its owner"));
    }

    const NOW: i64 = 1_800_000_000_000;
    const DAY: i64 = 86_400_000;

    fn connection(
        id: &str,
        kind: &str,
        account: Option<&str>,
        status: &str,
        created_at: i64,
    ) -> Result<ClaudeCredentialInfo> {
        Ok(serde_json::from_value(serde_json::json!({
            "id": id,
            "kind": kind,
            "account_email": account,
            "remote_control": kind == "oauth",
            "status": status,
            "is_default": false,
            "created_at": created_at,
        }))?)
    }

    fn picked(mine: &[ClaudeCredentialInfo], which: &str) -> Result<String, String> {
        pick_connection(mine, which, NOW)
            .map(|c| c.id.to_string())
            .map_err(|e| e.to_string())
    }

    #[test]
    fn connections_are_picked_by_id_account_or_label() -> Result<()> {
        let mut seat = connection("crd_01SEAT", "setup_token", None, "active", 0)?;
        seat.label = Some("Work seat".into());
        let mine = [
            connection("crd_01ADA", "oauth", Some("ada@example.com"), "active", 0)?,
            connection("crd_01TOKEN", "setup_token", None, "active", 0)?,
            seat,
        ];
        assert_eq!(picked(&mine, "crd_01TOKEN"), Ok("crd_01TOKEN".into()));
        assert_eq!(picked(&mine, "Ada@Example.com"), Ok("crd_01ADA".into()));
        assert_eq!(picked(&mine, "work seat"), Ok("crd_01SEAT".into()));
        assert_eq!(
            picked(&mine, "grace@example.com"),
            Err("None of your Claude connections is grace@example.com. `fctl claude status` lists them, with their ids.".into())
        );
        assert_eq!(picked(&[], "ada@example.com"), Err(NO_CONNECTION.into()));
        Ok(())
    }

    #[test]
    fn a_connection_goes_by_its_name_before_its_account() -> Result<()> {
        let mut login = connection("crd_01ADA", "oauth", Some("ada@example.com"), "active", 0)?;
        assert_eq!(name(&login), "ada@example.com");
        login.label = Some("Romanesco seat".into());
        assert_eq!(name(&login), "Romanesco seat");
        assert_eq!(
            name(&connection("crd_01T", "setup_token", None, "active", 0)?),
            "setup_token"
        );
        // One that ended can still be renamed, but sessions can't take it.
        let mut ended = connection("crd_01OLD", "setup_token", None, "invalid", 0)?;
        ended.label = Some("Old seat".into());
        let mine = [login, ended];
        assert_eq!(
            find_connection(&mine, "old seat", NOW)
                .map(|c| c.id.to_string())
                .ok(),
            Some("crd_01OLD".into())
        );
        assert!(picked(&mine, "old seat").is_err_and(|e| e.contains("needs reconnecting")));
        Ok(())
    }

    #[test]
    fn a_blank_or_long_name_is_refused_before_anything_changes() {
        assert_eq!(
            checked_name(Some("  Romanesco   seat ")).ok(),
            Some("Romanesco seat".into())
        );
        assert!(checked_name(Some("  ")).is_err_and(|e| e.to_string().contains("--clear")));
        assert!(checked_name(None).is_err());
        assert!(
            checked_name(Some(&"x".repeat(81)))
                .is_err_and(|e| e.to_string() == "Use at most 80 characters")
        );
    }

    #[test]
    fn ultra_plans_are_named() -> Result<()> {
        let mut login = connection("crd_01ADA", "oauth", None, "active", 0)?;
        login.subscription_type = Some("max".into());
        assert_eq!(about(&login), "oauth · Remote Control · max");
        login.rate_limit_tier = Some("default_claude_max_20x".into());
        assert_eq!(about(&login), "oauth · Remote Control · ultra");
        let mut token = connection("crd_01TOKEN", "setup_token", None, "active", 0)?;
        token.usage = vec![fctl_proto::api::PlanLimit {
            window: "seven_day".into(),
            utilization: Some(0.4),
            resets_at: None,
            status: None,
            observed_at: 0,
        }];
        assert_eq!(about(&token), "setup_token · inference only · ultra");
        Ok(())
    }

    #[test]
    fn the_connection_kept_on_runners_is_named_on_runners() -> Result<()> {
        let mut kept = connection("crd_01KEPT", "setup_token", None, "active", 0)?;
        kept.on_runners = true;
        let token = connection("crd_01TOKEN", "setup_token", None, "active", 0)?;
        assert_eq!(name(&kept), "On your runners");
        assert_eq!(about(&kept), "kept on your runners · inference only");
        let mine = [token.clone(), kept];
        assert_eq!(picked(&mine, "on-runners"), Ok("crd_01KEPT".into()));
        assert!(
            picked(&[token], "on-runners")
                .is_err_and(|e| e.contains("`fctl claude connect --on-runners`"))
        );
        Ok(())
    }

    fn runner(name: &str, yours: bool, status: &str, saved_at: Option<i64>) -> Result<Runner> {
        Ok(serde_json::from_value(serde_json::json!({
            "id": format!("rnr_{name}"), "name": name, "status": status, "drivers": [],
            "capacity": 4, "active_sessions": 0, "labels": [], "created_at": 0,
            "yours": yours,
            "claude_token": saved_at.map(|t| serde_json::json!({ "saved_at": t })),
        }))?)
    }

    #[test]
    fn says_which_of_your_runners_keep_your_token() -> Result<()> {
        let mini = runner("mini", true, "online", Some(1))?;
        let boxed = runner("box", true, "offline", None)?;
        let theirs = runner("theirs", false, "online", None)?;
        assert_eq!(
            runners_line(&[mini.clone(), boxed.clone(), theirs.clone()]),
            "kept on mini (online); not on box"
        );
        assert!(runners_line(&[boxed]).contains("None of your runners keeps it yet"));
        assert!(runners_line(&[theirs]).contains("You have no runners yet"));
        Ok(())
    }

    #[test]
    fn says_when_a_token_runs_out_and_when_claude_last_answered_it() -> Result<()> {
        let mut token = connection("crd_01TOKEN", "setup_token", None, "active", NOW)?;
        assert_eq!(state_line(&token, NOW), None);
        token.expires_at = Some(NOW + 60 * DAY);
        token.answered_at = Some(NOW - 2 * 3_600_000);
        let line = state_line(&token, NOW).unwrap_or_default();
        assert!(line.starts_with("runs out on "), "{line}");
        assert!(
            line.contains("(in 60 days) · Claude answered 2h ago"),
            "{line}"
        );
        token.expiry_estimated = true;
        token.expires_at = Some(NOW + 10 * DAY);
        let line = state_line(&token, NOW).unwrap_or_default();
        assert!(line.starts_with("runs out around "), "{line}");
        assert!(line.contains("(in 10 days), a year after you connected it: fctl can't read the date from the token. Make a new one with `claude setup-token` and connect it before then, or your sessions stop"), "{line}");
        // A login Claude renews: no date.
        let mut login = connection("crd_01ADA", "oauth", None, "active", NOW)?;
        login.expires_at = Some(NOW + 3_600_000);
        assert_eq!(state_line(&login, NOW), None);
        let mut ended = connection("crd_01OLD", "setup_token", None, "invalid", 0)?;
        ended.ended_at = Some(NOW - 3 * DAY);
        let line = state_line(&ended, NOW).unwrap_or_default();
        assert!(line.starts_with("Claude refused it on "), "{line}");
        assert!(
            line.ends_with(
                ": connect a new one with `claude setup-token`, then `fctl claude connect`."
            ),
            "{line}"
        );
        // One kept on runners works again only from the runners.
        ended.on_runners = true;
        assert!(
            state_line(&ended, NOW).is_some_and(|l| l.ends_with(
                "keep it on your runners with `fctl host claude set-token`, then run `fctl claude connect --on-runners`."
            ))
        );
        ended.on_runners = false;
        ended.provisioned = true;
        assert!(
            state_line(&ended, NOW)
                .is_some_and(|l| l.contains(": your admins set it, so ask them for a new one"))
        );
        login.status = CredentialStatus::Invalid;
        assert!(
            state_line(&login, NOW)
                .is_some_and(|l| l.starts_with("Claude ended this login: sign in again"))
        );
        Ok(())
    }

    #[test]
    fn an_account_with_several_connections_takes_the_working_one() -> Result<()> {
        let mine = [
            connection("crd_01OLD", "oauth", Some("ada@example.com"), "invalid", 0)?,
            connection("crd_01NEW", "oauth", Some("ada@example.com"), "active", 0)?,
        ];
        assert_eq!(picked(&mine, "ada@example.com"), Ok("crd_01NEW".into()));
        // Named by its id, the broken one says why it can't be used.
        assert_eq!(
            picked(&mine, "crd_01OLD"),
            Err("ada@example.com (crd_01OLD) needs reconnecting, so sessions can't run on it: `fctl claude connect` adds a new connection".into())
        );
        assert_eq!(
            picked(&mine[..1], "ada@example.com"),
            picked(&mine, "crd_01OLD")
        );
        let both = [
            connection(
                "crd_01LOGIN",
                "oauth",
                Some("ada@example.com"),
                "active",
                NOW - 3 * DAY,
            )?,
            connection(
                "crd_01TOKEN",
                "setup_token",
                Some("ada@example.com"),
                "active",
                NOW - 5 * 60_000,
            )?,
        ];
        assert_eq!(
            picked(&both, "ada@example.com"),
            Err(
                "2 of your Claude connections are ada@example.com; use one of their ids:\n  \
                 crd_01LOGIN  oauth · Remote Control · added 3d ago\n  \
                 crd_01TOKEN  setup_token · inference only · added 5m ago"
                    .into()
            )
        );
        Ok(())
    }
}
