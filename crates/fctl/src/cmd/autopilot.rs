//! `fctl autopilot` (experimental): a project's autopilot, an agent that
//! runs the project, or its whole workspace, on its own.
//!
//! People put a project on autopilot, steer it with notes, answer what it
//! asks (secrets too, which go into the project's secrets), wake, pause,
//! resume and take it off. In its own session's sandbox, the autopilot
//! reads where things stand (`brief`), keeps its plan and log, asks people
//! and says when to wake: its `fctl` reaches the API through fctl-agent
//! (`config::api`), with `FCTL_AUTOPILOT` naming its project.

use crate::config;
use crate::style;
use anyhow::{Context, Result, bail};
use clap::builder::BoolishValueParser;
use clap::{Args, Subcommand};
use fctl_proto::agent::AUTOPILOT_ENV;
use fctl_proto::autopilot::*;
use fctl_proto::session::SessionStatus;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;

#[derive(Args)]
pub struct AutopilotArgs {
    /// The project (slug or id): default, the autopilot's own in its
    /// sandbox, else the one `fctl projects use` chose.
    #[arg(short, long, global = true)]
    pub project: Option<String>,
    #[command(subcommand)]
    pub cmd: Option<AutopilotCmd>,
}

/// How it works, when putting it on or changing it.
#[derive(Args, Default)]
pub struct Settings {
    /// Where it should take the project (Markdown).
    #[arg(short, long, conflicts_with = "direction_file")]
    pub direction: Option<String>,
    /// Read the direction from a file (`-`: stdin).
    #[arg(long, value_name = "FILE")]
    pub direction_file: Option<PathBuf>,
    /// How long it goes without waking, at most: 15m, 30m, 1h, 2h, 4h, 8h,
    /// 12h or 1d.
    #[arg(long, value_name = "DURATION")]
    pub check_in: Option<String>,
    /// How many of its sessions work at once, at most (1 to 8).
    #[arg(long, value_name = "N")]
    pub sessions: Option<u32>,
    /// What it may do besides starting and steering sessions, a list:
    /// merge (its sessions merge their pull requests once checks pass),
    /// settings, secrets, repos, schedules, projects (a workspace's) and
    /// others (it manages the sessions people start in its places as its
    /// own: it hears from them and messages them, on their Claude
    /// subscriptions), or all (every power its scope has but others) or
    /// none.
    #[arg(long, value_name = "POWERS")]
    pub powers: Option<String>,
    /// The model of its own sessions (opus, sonnet…); `default` for the
    /// project's.
    #[arg(long)]
    pub model: Option<String>,
    /// Their effort level; `default` for the project's.
    #[arg(long)]
    pub effort: Option<String>,
    /// The context size, 100k to 1m tokens, at which a fresh session of
    /// its own takes over from the one it works in, starting from its plan
    /// and log, at the first wake between turns; `never` for only after 12
    /// hours. Each wake reads its whole conversation again: a smaller one
    /// spends less of the plan.
    #[arg(long, value_name = "TOKENS|never", value_parser = handoff_arg)]
    pub handoff_at: Option<u32>,
    /// Keep it on your subscription when others change or resume it
    /// (yours to choose, as its owner): those who steer it then spend your
    /// Claude plan, as you. Only where you trust everyone who steers it,
    /// the project's maintainers and owners (a workspace's: its admins).
    #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
    pub keep_owner: Option<bool>,
}

#[derive(Subcommand)]
pub enum AutopilotCmd {
    /// Where it stands: its state, what it asks, its notes, sessions and
    /// plan (the default).
    Status,
    /// Put the project on autopilot, on your Claude subscription: its
    /// workspace's admins let projects have one first.
    #[command(after_help = "Examples:
  fctl autopilot on -p crm --direction \"Build a CRM for small agencies: contacts, deals and a pipeline board. Ship it to crm.example.com.\"
  fctl autopilot on -p crm --direction-file direction.md --check-in 30m --sessions 4
  fctl autopilot on -p ops --workspace --direction \"Keep every project's dependencies, CI and docs healthy.\"
  fctl autopilot on -p crm --powers settings,schedules   # no merging, secrets or repositories
  fctl autopilot on -p crm --powers merge,settings,others   # it manages people's sessions too")]
    On {
        #[command(flatten)]
        settings: Settings,
        /// Put the whole workspace on autopilot, working from this project:
        /// it reaches all its projects, and creates new ones (admins).
        #[arg(long)]
        workspace: bool,
    },
    /// Change its direction, powers, check-in, sessions or model. Changing
    /// how much it works when it runs on someone else's subscription (or
    /// --mine) runs it on yours, unless they keep it (--keep-owner).
    #[command(after_help = "Examples:
  fctl autopilot set -p crm --check-in 2h --sessions 4
  fctl autopilot set -p crm --handoff-at 250k   # a fresh session takes over once its context holds 250K tokens
  fctl autopilot set -p crm --keep-owner on   # yours: keep it on your plan when others change it
  fctl autopilot set -p crm --mine            # run it on your subscription from now on")]
    Set {
        #[command(flatten)]
        settings: Settings,
        /// Run it on your Claude subscription from now on.
        #[arg(long)]
        mine: bool,
    },
    /// Take the project off autopilot. It keeps its direction, notes, plan,
    /// files, log and open asks for when it's put on again.
    Off {
        /// Stop the sessions it started that still work, too.
        #[arg(long)]
        stop_sessions: bool,
    },
    /// Pause it: it wakes no more until resumed. In its sandbox, the
    /// autopilot pauses itself once its direction is done.
    Pause {
        /// Why.
        #[arg(long)]
        reason: Option<String>,
    },
    /// Resume it: it wakes at once, on your subscription from then on
    /// when it ran on someone else's, unless they keep it.
    Resume,
    /// Wake it now. In its sandbox, the autopilot says when to wake next,
    /// unless something wakes it sooner.
    #[command(after_help = "Examples:
  fctl autopilot wake -p crm             # now
  fctl autopilot wake -p crm --fresh     # in a fresh session, which picks up what's new in fctl
  fctl autopilot wake --in 30m           # the autopilot, in its sandbox: 5m to 1d")]
    Wake {
        /// In how long (5m to 1d): the autopilot, in its sandbox.
        #[arg(long = "in", value_name = "DURATION", conflicts_with = "fresh")]
        after: Option<String>,
        /// In a fresh session of its own, which takes over from the one it
        /// works in, starting from its plan and log, and stops that one: at
        /// once between its turns, or while that one's runner has gone
        /// away, else once its turn ends. Its briefing and sandbox are
        /// fctl's as they are now.
        #[arg(long)]
        fresh: bool,
    },
    /// Steer it with a note: a priority, a constraint, context it should
    /// know. It hears at once, and keeps it until someone removes it.
    #[command(after_help = "Examples:
  fctl autopilot steer -p crm \"Focus on the pipeline board this week; leave imports for later.\"
  fctl autopilot steer -p crm \"We launch on Friday: nothing risky after Wednesday.\"")]
    Steer {
        /// The note (or pipe it in).
        note: Vec<String>,
    },
    /// Its notes, newest first, or remove one.
    Notes {
        /// Remove this note (its id, apn_…).
        #[arg(long, value_name = "NOTE")]
        remove: Option<String>,
    },
    /// What it asks people, or what every autopilot asks you (--all).
    Asks {
        /// Across your workspaces.
        #[arg(long)]
        all: bool,
    },
    /// Answer what it asked. Files you attach go to the session it asks
    /// about, in a message from you with your answer; for a question about
    /// none, its own session that asked keeps them for it.
    #[command(after_help = "Examples:
  fctl autopilot answer apa_… \"Stripe\"
  fctl autopilot answer apa_… --wake \"Stripe\"   # resumes it, paused, with the answer
  fctl autopilot answer apa_… --attach hotdog.3mf --attach hotdog-v2.3mf \"The v2 one is newer\"")]
    Answer {
        /// What it asked (its id, apa_…).
        ask: String,
        /// The answer (or pipe it in); it may be left out with --attach.
        answer: Vec<String>,
        /// A file for the session it asks about, or for it (repeatable, up
        /// to 10).
        #[arg(short, long = "attach", value_name = "FILE")]
        attach: Vec<PathBuf>,
        /// While the autopilot is paused, resume it with this: it takes it
        /// up at once, as fctl autopilot resume does (on your Claude
        /// subscription from then on, unless its owner keeps it on theirs).
        /// Without it, a paused autopilot hears it once someone resumes it.
        #[arg(long)]
        wake: bool,
    },
    /// Give it the secret it asked for: asked without showing what you
    /// type, or read from stdin. It goes into the project's secrets; the
    /// autopilot hears only that it's set.
    Secret {
        /// What it asked (its id, apa_…).
        ask: String,
        /// While the autopilot is paused, resume it with this: it takes it
        /// up at once, as fctl autopilot resume does (on your Claude
        /// subscription from then on, unless its owner keeps it on theirs).
        /// Without it, a paused autopilot hears it once someone resumes it.
        #[arg(long)]
        wake: bool,
    },
    /// Decline what it asked.
    Decline {
        /// What it asked (its id, apa_…).
        ask: String,
        /// Why, for the autopilot.
        #[arg(long)]
        reason: Option<String>,
        /// While the autopilot is paused, resume it with this: it takes it
        /// up at once, as fctl autopilot resume does (on your Claude
        /// subscription from then on, unless its owner keeps it on theirs).
        /// Without it, a paused autopilot hears it once someone resumes it.
        #[arg(long)]
        wake: bool,
    },
    /// Its log, newest first. In its sandbox, with text (`-` to read it
    /// from stdin), the autopilot writes down what it did, decided or plans.
    #[command(after_help = "Examples:
  fctl autopilot log -p crm --limit 100
  fctl autopilot log \"Started crm#12 for the pipeline board; the import work waits for the CSV format.\"")]
    Log {
        /// What to write down (the autopilot, in its sandbox).
        text: Vec<String>,
        /// How many entries to list.
        #[arg(long, default_value_t = 30)]
        limit: u32,
    },
    /// Its plan, as Markdown. In its sandbox, the autopilot writes it
    /// whole, from a file or stdin, or one of its sections.
    #[command(after_help = "Examples:
  fctl autopilot plan > plan.md
  fctl autopilot plan --file plan.md
  fctl autopilot plan --section \"In flight\" --file in-flight.md")]
    Plan {
        /// Write the plan from this file (`-`: stdin): the autopilot.
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        /// Replace only the section under this heading with the file, up to
        /// the next heading of its level; it fails when the plan has no
        /// such section. The file may start with the heading, or a new one.
        #[arg(long, value_name = "HEADING", requires = "file")]
        section: Option<String>,
    },
    /// The files it keeps across its sessions: text, such as the scripts it
    /// relies on, templates and drafts, which its next session gets back in
    /// a new sandbox and people read on the Autopilot tab. In its sandbox,
    /// the autopilot keeps them, and removes a draft once it sent it, as
    /// fctl keeps its text with the session, message or ask.
    #[command(after_help = "Examples:
  fctl autopilot files                        # list them, marking those its plan doesn't name
  fctl autopilot files put watch-deploy.sh    # keep a file, by its name
  fctl autopilot files put - --name summary.md < draft.md
  fctl autopilot files get watch-deploy.sh    # print one
  fctl autopilot files get --all              # write them all into the current directory
  fctl autopilot files rm watch-deploy.sh")]
    Files {
        #[command(subcommand)]
        cmd: Option<FilesCmd>,
    },
    /// The autopilot asks people a question, with answers to click, or for
    /// a secret, and goes on meanwhile: fctl wakes it with the answer.
    #[command(after_help = "Examples:
  fctl autopilot ask \"Which payment provider should checkout use?\" -o \"Stripe\" -o \"Adyen\"
  fctl autopilot ask \"Which of these two pipeline boards?\" --detail-file options.md -o \"A, the compact one\" -o \"B, with avatars\"
  fctl autopilot ask --secret CLOUDFLARE_API_TOKEN \"To deploy the app to Cloudflare Workers from CI\"
  fctl autopilot ask --session shop#41 \"Could you send shop#41 the product photos?\" -o \"Sent\"")]
    Ask {
        /// The question, or what the secret is for, in a sentence or two.
        text: Vec<String>,
        /// An answer people can give with a click (repeatable, up to 6).
        #[arg(short, long = "option", value_name = "ANSWER")]
        options: Vec<String>,
        /// What helps them answer, in Markdown: links, and screenshots you
        /// published with fctl publish.
        #[arg(long, conflicts_with = "detail_file")]
        detail: Option<String>,
        /// Read the detail from a file.
        #[arg(long, value_name = "FILE")]
        detail_file: Option<PathBuf>,
        /// Ask for a secret by this name (an environment variable's, like
        /// STRIPE_KEY), which people type in where it asks.
        #[arg(long, value_name = "NAME", conflicts_with = "options")]
        secret: Option<String>,
        /// The project the secret goes into: default, its own.
        #[arg(long = "for", value_name = "PROJECT", requires = "secret")]
        for_project: Option<String>,
        /// The session the question is about (ses_… or project#number), in
        /// your projects: one that needs files only people have, say.
        /// People open it from the ask, and the files they attach to their
        /// answer go to it; without it, your session that asked keeps them.
        #[arg(long, value_name = "SESSION", conflicts_with = "secret")]
        session: Option<String>,
    },
    /// The autopilot takes back what it asked: it found out itself.
    Withdraw {
        /// What it asked (its id, apa_…).
        ask: String,
    },
    /// Its messages that wait for room: those it sent its sessions that
    /// rest while as many of them worked as its people allow, which fctl
    /// sends, in this order, as its sessions end their turns, stop or fail.
    #[command(after_help = "Examples:
  fctl autopilot held -p crm
  fctl autopilot held --take-back aph_…   # before it goes")]
    Held {
        /// Take back this one (its id, aph_…) before it goes.
        #[arg(long, value_name = "HELD")]
        take_back: Option<String>,
    },
    /// Where things stand, as Markdown: what the autopilot reads as it
    /// wakes.
    Brief {
        /// Only these parts, a list: direction, notes, asks, sessions (its
        /// own), people (people's sessions), plan, log. Default: all.
        #[arg(long, value_name = "PARTS", value_delimiter = ',', value_parser = brief_part)]
        only: Vec<fctl_domain::autopilot::BriefPart>,
    },
}

/// `fctl autopilot files`.
#[derive(Subcommand)]
pub enum FilesCmd {
    /// List them by name, with their sizes, when it wrote them and
    /// whether its plan names them (the default).
    List,
    /// Keep files whole, each by its own name (or --name), in place of one
    /// of that name: the autopilot, in its sandbox. Text alone, at most
    /// 256 KB each and 4 MB in all.
    Put {
        /// The files (`-`: stdin, with --name).
        #[arg(required = true, value_name = "FILE")]
        files: Vec<PathBuf>,
        /// The name to keep it by (one file): letters, digits, dots, dashes
        /// and underscores.
        #[arg(long)]
        name: Option<String>,
    },
    /// Print one, or write them all into a directory (--all). Those that
    /// start with `#!` are written executable.
    Get {
        /// The file's name.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        name: Option<String>,
        /// Write it into this file rather than print it.
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
        /// Every file, written into the current directory (or --dir), in
        /// place of those of their names there.
        #[arg(long, conflicts_with = "output")]
        all: bool,
        /// Where --all writes them.
        #[arg(long, value_name = "DIR", conflicts_with = "name")]
        dir: Option<PathBuf>,
    },
    /// Remove files: the autopilot, in its sandbox.
    Rm {
        #[arg(required = true, value_name = "NAME")]
        names: Vec<String>,
    },
}

/// A part of the brief, by name: `--only sessions,` fails on the empty
/// name rather than ask for some other part.
fn brief_part(name: &str) -> Result<fctl_domain::autopilot::BriefPart, String> {
    fctl_domain::autopilot::brief_part(name).map_err(|e| e.message)
}

pub async fn run(server: Option<&str>, args: AutopilotArgs, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let cmd = args.cmd.unwrap_or(AutopilotCmd::Status);
    if let AutopilotCmd::Asks { all: true } = cmd {
        let list = api.autopilot_asks().await?;
        if json {
            return style::print_json(&list);
        }
        if list.asks.is_empty() {
            println!("No autopilot asks you anything.");
        }
        for open in &list.asks {
            println!("{}", style::bold(&open.project_name));
            print_ask(&open.ask);
        }
        return Ok(());
    }
    let project = project(args.project)?;
    let p = project.as_str();
    match cmd {
        AutopilotCmd::Status => {
            let a = api.autopilot(p).await?;
            if json {
                return style::print_json(&a);
            }
            print_status(&a);
        }
        AutopilotCmd::On {
            settings,
            workspace,
        } => {
            let scope = if workspace {
                AutopilotScope::Workspace
            } else {
                scope_for_all(&api, p, &settings).await
            };
            let mut req = settings.request(scope)?;
            if workspace {
                req.scope = Some(AutopilotScope::Workspace);
            }
            // On again keeps the direction it had, unless given another;
            // the control plane asks for one where it had none.
            let a = api.put_autopilot(p, &req).await?;
            if json {
                return style::print_json(&a);
            }
            println!(
                "{} {} is on autopilot: the autopilot wakes now, on your Claude subscription. Follow it with fctl autopilot -p {p}.",
                style::accent("✓"),
                style::bold(&a.project_slug),
            );
        }
        AutopilotCmd::Set { settings, mine } => {
            let scope = scope_for_all(&api, p, &settings).await;
            let mut req = settings.request(scope)?;
            req.take_over = mine;
            let a = api.put_autopilot(p, &req).await?;
            if json {
                return style::print_json(&a);
            }
            println!("{} Changed the autopilot", style::accent("✓"));
            print_rules(&a);
        }
        AutopilotCmd::Off { stop_sessions } => {
            let answer = api
                .autopilot_off(p, &AutopilotOffRequest { stop_sessions })
                .await?;
            if json {
                return style::print_json(&answer);
            }
            println!(
                "{} {p} is off autopilot. The autopilot's direction, notes, plan, files, log and open asks stay for when the project is put on autopilot again.",
                style::accent("✓")
            );
        }
        AutopilotCmd::Pause { reason } => {
            let answer = api
                .pause_autopilot(p, &PauseAutopilotRequest { reason })
                .await?;
            if json {
                return style::print_json(&answer);
            }
            if in_its_sandbox() {
                println!(
                    "{} Paused: fctl wakes you no more until someone resumes you. End your turn now.",
                    style::accent("✓")
                );
            } else {
                println!(
                    "{} Paused: the autopilot wakes no more until resumed (fctl autopilot resume -p {p}).",
                    style::accent("✓")
                );
            }
        }
        AutopilotCmd::Resume => {
            let a = api.resume_autopilot(p).await?;
            if json {
                return style::print_json(&a);
            }
            println!("{} Resumed: the autopilot wakes now", style::accent("✓"));
        }
        AutopilotCmd::Wake { after, fresh } => {
            if after.is_some() && !in_its_sandbox() {
                bail!(
                    "--in is for the autopilot, in its sandbox, to say when to wake next: people wake the autopilot now (fctl autopilot wake -p {p})"
                );
            }
            if fresh && in_its_sandbox() {
                bail!(
                    "--fresh is for people: fctl starts a fresh session of yours after 12 hours, or past the context size they chose"
                );
            }
            let req = match after.as_deref() {
                Some(d) => {
                    let ms = crate::cmd::schedules::duration_ms(d).with_context(|| {
                        format!("{d:?} isn't a duration fctl reads: 30m, 2h, 1d")
                    })?;
                    WakeAutopilotRequest {
                        in_minutes: Some(u32::try_from(ms / 60_000).unwrap_or(u32::MAX)),
                        ..WakeAutopilotRequest::default()
                    }
                }
                None => WakeAutopilotRequest {
                    fresh: fresh.then_some(true),
                    ..WakeAutopilotRequest::default()
                },
            };
            let answer = api.wake_autopilot(p, &req).await?;
            if json {
                return style::print_json(&answer);
            }
            if fresh {
                // A control plane before `fresh` leaves `fresh_asked` out,
                // and wakes it as it is.
                if answer.get("fresh_asked").is_none() {
                    bail!(
                        "The control plane is older than --fresh: it woke the autopilot in the session it works in, and no fresh session takes over"
                    );
                }
                let a = serde_json::from_value::<Autopilot>(answer).ok();
                let s = a.as_ref().and_then(|a| {
                    let s = a.session.as_ref()?;
                    Some((format!("{}#{}", a.project_slug, s.number), s))
                });
                let ok = style::accent("✓");
                match s {
                    // It doesn't wait for a runner that went away.
                    Some((name, s)) if let Some(since) = s.runner_away_since => {
                        let runner = s.runner.as_ref().map_or("its runner", |r| r.name.as_str());
                        println!(
                            "{ok} A fresh session takes over from {name} on another runner, as soon as one online would run it: {runner} was last heard from {}",
                            style::ago(since)
                        );
                    }
                    // Its session at work finishes its turn first.
                    Some((name, s)) if fctl_domain::autopilot::at_work(s.status) => {
                        println!("{ok} A fresh session takes over from {name} once its turn ends");
                    }
                    _ => println!("{ok} A fresh session takes over now"),
                }
                return Ok(());
            }
            // The autopilot hears when it wakes next; people, that it wakes.
            match answer
                .get("wake_at")
                .and_then(serde_json::Value::as_i64)
                .filter(|_| in_its_sandbox())
            {
                Some(at) => println!(
                    "{} fctl wakes you {}, unless something needs you sooner",
                    style::accent("✓"),
                    style::until(at)
                ),
                None => println!(
                    "{} The autopilot wakes now, for what's new",
                    style::accent("✓")
                ),
            }
        }
        AutopilotCmd::Steer { note } => {
            let text = words_or_stdin(note, "Write the note: fctl autopilot steer \"…\"")?;
            let a = api.add_autopilot_note(p, &text).await?;
            if json {
                return style::print_json(&a);
            }
            println!(
                "{} The autopilot hears your note now, and keeps it until someone removes it",
                style::accent("✓")
            );
        }
        AutopilotCmd::Notes { remove } => {
            let a = match remove {
                Some(note) => api.remove_autopilot_note(p, &note).await?,
                None => api.autopilot(p).await?,
            };
            if json {
                return style::print_json(&a.notes);
            }
            if a.notes.is_empty() {
                println!("No notes. Steer the autopilot with fctl autopilot steer \"…\".");
            }
            for n in &a.notes {
                print_note(n);
            }
        }
        AutopilotCmd::Asks { all: false } => {
            let a = api.autopilot(p).await?;
            if json {
                return style::print_json(&a.asks);
            }
            if a.asks.is_empty() {
                println!("The autopilot asks nothing.");
            }
            for ask in &a.asks {
                print_ask(ask);
            }
        }
        AutopilotCmd::Asks { all: true } => unreachable!("handled above"),
        AutopilotCmd::Answer {
            ask,
            answer,
            attach,
            wake,
        } => {
            let text = match attach.is_empty() {
                true => words_or_stdin(
                    answer,
                    "Write the answer: fctl autopilot answer apa_… \"…\"",
                )?,
                false => answer.join(" ").trim().to_owned(),
            };
            // Files go to the session it asks about, or else to its own
            // session that asked, which keeps them for it.
            let was = paused_before(&api, p, wake).await?;
            let (attachments, to) = match attach.is_empty() {
                true => (Vec::new(), None),
                false => {
                    let a = api.autopilot(p).await?;
                    let Some(asked) = a.asks.iter().find(|x| x.id == ask) else {
                        bail!(
                            "The autopilot asks nothing by that id: fctl autopilot asks -p {p} lists what it asks"
                        );
                    };
                    let (session, to) = match (&asked.about, &asked.session) {
                        (Some(about), _) => (
                            &about.id,
                            Some(format!("{}#{}", about.project_slug, about.number)),
                        ),
                        (None, _) if asked.about_gone => bail!(
                            "The session the autopilot asks about is gone, so the files have nowhere to go: answer in words"
                        ),
                        (None, Some(own)) => (&own.id, None),
                        (None, None) => bail!(
                            "The session that asked is gone, so the files have nowhere to go: answer in words, or send them to a session with fctl send --attach"
                        ),
                    };
                    let ids = crate::cmd::sessions::upload(
                        &api,
                        crate::cmd::sessions::UploadTo::Session(&session.0),
                        &attach,
                    )
                    .await?;
                    (ids, Some(to))
                }
            };
            let a = api
                .answer_ask(
                    p,
                    &ask,
                    &AnswerAutopilotAskRequest {
                        answer: Some(text).filter(|t| !t.is_empty()),
                        secret: None,
                        attachments,
                        wake_autopilot: wake.then_some(true),
                    },
                )
                .await?;
            if json {
                return style::print_json(&a);
            }
            let done = match to {
                Some(Some(to)) => format!("Answered, and sent {to} the files"),
                Some(None) => "Answered, with the files".to_owned(),
                None => "Answered".to_owned(),
            };
            say_heard(&a, &done, "", wake, was);
        }
        AutopilotCmd::Secret { ask, wake } => {
            let a = api.autopilot(p).await?;
            let was = a.state == AutopilotState::Paused;
            let Some(asked) = a.asks.iter().find(|x| x.id == ask) else {
                bail!(
                    "The autopilot asks nothing by that id: fctl autopilot asks -p {p} lists what it asks"
                );
            };
            let Some(secret) = &asked.secret else {
                bail!("That ask isn't for a secret: answer it with fctl autopilot answer");
            };
            let value = crate::cmd::project_secrets::value(&secret.name)?;
            let a = api
                .answer_ask(
                    p,
                    &ask,
                    &AnswerAutopilotAskRequest {
                        answer: None,
                        secret: Some(value),
                        attachments: Vec::new(),
                        wake_autopilot: wake.then_some(true),
                    },
                )
                .await?;
            if json {
                return style::print_json(&a);
            }
            say_heard(
                &a,
                &format!(
                    "Set {} in {}'s secrets",
                    style::bold(&secret.name),
                    secret.project_slug
                ),
                ", and sessions that start from now on have it",
                wake,
                was,
            );
        }
        AutopilotCmd::Decline { ask, reason, wake } => {
            let was = paused_before(&api, p, wake).await?;
            let a = api
                .decline_ask(
                    p,
                    &ask,
                    &DeclineAutopilotAskRequest {
                        reason,
                        wake_autopilot: wake.then_some(true),
                    },
                )
                .await?;
            if json {
                return style::print_json(&a);
            }
            say_heard(&a, "Declined", "", wake, was);
        }
        AutopilotCmd::Log { text, limit } => {
            // Text writes an entry (`-` reads it from stdin); none lists them.
            if !text.is_empty() {
                let text = if text == ["-"] {
                    words_or_stdin(Vec::new(), "Pipe in what to log: … | fctl autopilot log -")?
                } else {
                    words_or_stdin(text, "Write what to log: fctl autopilot log \"…\"")?
                };
                let answer = api.write_autopilot_log(p, &text).await?;
                if json {
                    return style::print_json(&answer);
                }
                println!("{} Logged", style::accent("✓"));
                return Ok(());
            }
            let log = api.autopilot_log(p, None, limit.clamp(1, 200)).await?;
            if json {
                return style::print_json(&log);
            }
            print_log(&log);
        }
        AutopilotCmd::Plan {
            file: Some(f),
            section: Some(heading),
        } => {
            let part = read_file_or_stdin(&f)?;
            let current = api.autopilot(p).await?.plan.unwrap_or_default();
            let plan = fctl_domain::autopilot::plan_section(&current, &heading, &part)
                .map_err(|e| anyhow::anyhow!(e.message))?;
            let answer = api.set_autopilot_plan(p, &plan).await?;
            if json {
                return style::print_json(&answer);
            }
            println!(
                "{} Wrote the section “{}” of its plan",
                style::accent("✓"),
                style::plain(heading.trim().trim_start_matches('#').trim())
            );
        }
        AutopilotCmd::Plan { file, .. } => match file {
            Some(f) => {
                let plan = read_file_or_stdin(&f)?;
                let answer = api.set_autopilot_plan(p, &plan).await?;
                if json {
                    return style::print_json(&answer);
                }
                println!(
                    "{} {}",
                    style::accent("✓"),
                    if plan.trim().is_empty() {
                        "Cleared its plan"
                    } else {
                        "Wrote its plan: people read it on the project's Autopilot tab"
                    }
                );
            }
            None => {
                let a = api.autopilot(p).await?;
                if json {
                    return style::print_json(&serde_json::json!({
                        "plan": a.plan,
                        "plan_at": a.plan_at,
                    }));
                }
                // Redirected (`> plan.md`), the plan as fctl has it, to
                // change and write back; nothing at all when there is none.
                use std::io::IsTerminal;
                let terminal = std::io::stdout().is_terminal();
                match &a.plan {
                    Some(plan) if terminal => println!("{}", block(plan)),
                    Some(plan) => println!("{}", plan.trim_end_matches('\n')),
                    None if terminal => println!("No plan yet."),
                    None => eprintln!("No plan yet."),
                }
            }
        },
        AutopilotCmd::Ask {
            text,
            options,
            detail,
            detail_file,
            secret,
            for_project,
            session,
        } => {
            let text = text.join(" ");
            if text.trim().is_empty() {
                bail!(match secret {
                    Some(_) =>
                        "Say what the secret is for: fctl autopilot ask --secret NAME \"To deploy from CI\"",
                    None =>
                        "Ask something: fctl autopilot ask \"Which payment provider?\" -o Stripe -o Adyen",
                });
            }
            let detail = match (detail, detail_file) {
                (Some(d), _) => Some(d),
                (None, Some(f)) => Some(read_file_or_stdin(&f)?),
                (None, None) => None,
            };
            let about = match session {
                Some(r) => Some(crate::cmd::sessions::resolve(&api, &r).await?.id),
                None => None,
            };
            let ask = api
                .ask_people(
                    p,
                    &CreateAutopilotAskRequest {
                        text,
                        detail,
                        options,
                        secret,
                        project: for_project,
                        about,
                    },
                )
                .await?;
            if json {
                return style::print_json(&ask);
            }
            println!(
                "{} Asked ({}): people see it on the Autopilot tab and hear of it. Go on with what you can: fctl wakes you with the answer.",
                style::accent("✓"),
                ask.id
            );
        }
        AutopilotCmd::Files { cmd } => files(&api, p, cmd.unwrap_or(FilesCmd::List), json).await?,
        AutopilotCmd::Withdraw { ask } => {
            let answer = api.withdraw_ask(p, &ask).await?;
            if json {
                return style::print_json(&answer);
            }
            println!("{} Took it back", style::accent("✓"));
        }
        AutopilotCmd::Held { take_back } => {
            let a = match &take_back {
                Some(id) => api.take_back_held(p, id).await?,
                None => api.autopilot(p).await?,
            };
            if json {
                return style::print_json(&a.held);
            }
            if take_back.is_some() {
                println!("{} Took it back: it won't go", style::accent("✓"));
                if a.held.is_empty() {
                    return Ok(());
                }
                println!();
            }
            if a.held.is_empty() {
                println!("No message waits for room.");
            }
            for h in &a.held {
                print_held(h);
            }
        }
        AutopilotCmd::Brief { only } => {
            let only: Vec<&str> = only.iter().map(|part| part.as_str()).collect();
            let b = api.autopilot_brief(p, &only).await?;
            if json {
                return style::print_json(&b);
            }
            println!("{}", block(&b.brief));
        }
    }
    Ok(())
}

/// The project: the one named, the autopilot's own in its sandbox, or the
/// default.
fn project(named: Option<String>) -> Result<String> {
    named
        .or_else(|| std::env::var(AUTOPILOT_ENV).ok().filter(|p| !p.is_empty()))
        .or_else(|| config::CliConfig::load().project)
        .context(
            "Which project? Pass --project, or set a default with `fctl projects use <project>`.",
        )
}

/// `fctl autopilot files …`.
async fn files(api: &fctl_client::Api, p: &str, cmd: FilesCmd, json: bool) -> Result<()> {
    match cmd {
        FilesCmd::List => {
            let list = api.autopilot_files(p).await?;
            if json {
                return style::print_json(&list);
            }
            if list.files.is_empty() {
                println!(
                    "No files. The autopilot keeps them with fctl autopilot files put, in its sandbox."
                );
                return Ok(());
            }
            let wide = list.files.iter().map(|f| f.name.len()).max().unwrap_or(0);
            // Its plan names the file each part of its work relies on: one
            // it doesn't is likely done with.
            let loose = |f: &AutopilotFile| f.in_plan == Some(false);
            for f in &list.files {
                println!(
                    "{:wide$}  {:>7}  {}",
                    style::plain(&f.name),
                    fctl_domain::autopilot::file_size(f.size),
                    style::dim(&format!(
                        "written {}{}",
                        style::ago(f.updated_at),
                        if loose(f) { " · not in its plan" } else { "" }
                    ))
                );
            }
            let unnamed = list.files.iter().filter(|f| loose(f)).count();
            println!(
                "{}",
                style::dim(&format!(
                    "{} of {} in {}{}",
                    fctl_domain::autopilot::file_size(list.bytes),
                    fctl_domain::autopilot::file_size(list.max_bytes),
                    style::count(list.files.len() as u64, "file", "files"),
                    if unnamed > 0 {
                        format!(" · {unnamed} not in its plan")
                    } else {
                        String::new()
                    }
                ))
            );
        }
        FilesCmd::Put { files, name } => {
            if name.is_some() && files.len() > 1 {
                bail!("--name names one file: keep the others by their own names");
            }
            let mut kept = Vec::new();
            for f in &files {
                let named = match (&name, f.file_name()) {
                    (Some(n), _) => n.clone(),
                    (None, _) if f.as_os_str() == "-" => {
                        bail!("Name what stdin holds: fctl autopilot files put - --name draft.md")
                    }
                    (None, Some(n)) => n.to_string_lossy().into_owned(),
                    (None, None) => bail!("Name {} with --name", f.display()),
                };
                // Here rather than on the way: the relay of its session
                // refuses a path with `..` without saying why.
                let named = fctl_domain::autopilot::file_name(&named)
                    .map_err(|e| anyhow::anyhow!(e.message))?;
                let content = text_of(f)?;
                kept.push(api.put_autopilot_file(p, &named, &content).await?);
            }
            if json {
                return style::print_json(&kept);
            }
            for f in &kept {
                println!(
                    "{} Kept {} ({}): people see it on the Autopilot tab, and your next sessions get it back with fctl autopilot files get",
                    style::accent("✓"),
                    style::bold(&f.name),
                    fctl_domain::autopilot::file_size(f.size)
                );
            }
            // A new one may make more than most need: as a full disk would,
            // that shows as it adds one, not only in its brief. A file it
            // rewrites (a script may, often) says nothing.
            if kept.iter().any(|f| f.created_at == f.updated_at)
                && let Ok(list) = api.autopilot_files(p).await
                && let Some(tidy) = fctl_domain::autopilot::tidy_files(list.files.len(), 0)
            {
                println!("{tidy}");
            }
        }
        FilesCmd::Get {
            name: Some(name),
            output,
            ..
        } => {
            let f = api.autopilot_file(p, &name).await?;
            match output {
                // Written whatever the output, as --all writes them; the
                // JSON then says what it wrote, as --all's does.
                Some(to) => {
                    write_file(&to, f.content.as_deref().unwrap_or_default())?;
                    if json {
                        return style::print_json(&AutopilotFile { content: None, ..f });
                    }
                    println!("{} Wrote {}", style::accent("✓"), to.display());
                }
                None if json => return style::print_json(&f),
                None => {
                    let content = f.content.unwrap_or_default();
                    use std::io::Write;
                    let mut out = std::io::stdout().lock();
                    out.write_all(content.as_bytes())?;
                    if std::io::stdout().is_terminal() && !content.ends_with('\n') {
                        out.write_all(b"\n")?;
                    }
                }
            }
        }
        FilesCmd::Get { dir, .. } => {
            let dir = dir.unwrap_or_else(|| PathBuf::from("."));
            let list = api.autopilot_files(p).await?;
            std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
            let mut got = Vec::new();
            for listed in &list.files {
                let f = api.autopilot_file(p, &listed.name).await?;
                // The name comes from the control plane, which checked it:
                // checked again before it becomes a path, so that one that
                // misbehaves can't have fctl write outside the directory.
                let name = fctl_domain::autopilot::file_name(&f.name).map_err(|_| {
                    anyhow::anyhow!(
                        "The control plane sent a file named {:?}, which isn't a file's name here: nothing written for it",
                        f.name
                    )
                })?;
                write_file(&dir.join(name), f.content.as_deref().unwrap_or_default())?;
                got.push(AutopilotFile { content: None, ..f });
            }
            if json {
                return style::print_json(&got);
            }
            if got.is_empty() {
                println!("No files to get.");
                return Ok(());
            }
            let names: Vec<&str> = got.iter().map(|f| f.name.as_str()).collect();
            println!(
                "{} Wrote {} into {}: {}",
                style::accent("✓"),
                style::count(got.len() as u64, "file", "files"),
                dir.display(),
                style::plain(&names.join(", "))
            );
        }
        FilesCmd::Rm { names } => {
            for name in &names {
                api.remove_autopilot_file(p, name).await?;
            }
            if json {
                return style::print_json(&serde_json::json!({ "removed": names }));
            }
            println!(
                "{} Removed {}",
                style::accent("✓"),
                style::plain(&names.join(", "))
            );
        }
    }
    Ok(())
}

/// What a file to keep holds, as text: its files keep no binary ones.
fn text_of(f: &std::path::Path) -> Result<String> {
    let bytes = if f.as_os_str() == "-" {
        let mut bytes = Vec::new();
        std::io::stdin()
            .read_to_end(&mut bytes)
            .context("reading stdin")?;
        bytes
    } else {
        std::fs::read(f).with_context(|| format!("reading {}", f.display()))?
    };
    String::from_utf8(bytes).map_err(|_| {
        anyhow::anyhow!(
            "{} isn't text (UTF-8): the autopilot's files keep text, such as scripts, drafts and notes",
            f.display()
        )
    })
}

/// Writes one of its files at `to`, executable when it starts with `#!`.
fn write_file(to: &std::path::Path, content: &str) -> Result<()> {
    std::fs::write(to, content).with_context(|| format!("writing {}", to.display()))?;
    #[cfg(unix)]
    if content.starts_with("#!") {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o755))
            .with_context(|| format!("making {} executable", to.display()))?;
    }
    Ok(())
}

/// Whether the autopilot of `p` is paused before an answer that would
/// wake it (`wake`) goes, to say whether the answer resumed it.
async fn paused_before(api: &fctl_client::Api, p: &str, wake: bool) -> Result<bool> {
    Ok(wake && api.autopilot(p).await?.state == AutopilotState::Paused)
}

/// Says what an answer to what the autopilot asked did (`done`, then
/// `and`), as the autopilot `a` it came back with stands: whether it hears
/// it now, and how it will while paused. `wake` asked to resume it, and it
/// was paused before when `was`.
fn say_heard(a: &Autopilot, done: &str, and: &str, wake: bool, was: bool) {
    let p = &a.project_slug;
    match a.state {
        AutopilotState::On if wake && was => println!(
            "{} {done}, and resumed the autopilot, which takes it up now{and}",
            style::accent("✓")
        ),
        AutopilotState::On => println!(
            "{} {done}: the autopilot hears now{and}",
            style::accent("✓")
        ),
        AutopilotState::Paused => {
            println!("{} {done}{and}", style::accent("✓"));
            if wake {
                eprintln!(
                    "{} The autopilot is still paused, and hears once resumed (fctl autopilot resume -p {p})",
                    style::amber("!")
                );
            } else {
                eprintln!(
                    "{}",
                    style::dim(&format!(
                        "The autopilot is paused, and hears once someone resumes it (fctl autopilot resume -p {p}). --wake resumes the autopilot with what you send."
                    ))
                );
            }
        }
        AutopilotState::Off => {
            println!("{} {done}{and}", style::accent("✓"));
            eprintln!(
                "{}",
                style::dim(
                    "The project is off autopilot: the autopilot hears if someone puts the project on autopilot again."
                )
            );
        }
    }
}

/// Whether this runs in an autopilot's own session's sandbox.
fn in_its_sandbox() -> bool {
    std::env::var(AUTOPILOT_ENV).is_ok_and(|p| !p.is_empty())
}

/// The scope whose every power `--powers all` asks for: that of the
/// project's autopilot, as it keeps it when put on again, else a
/// project's. Asked only for `all`.
async fn scope_for_all(
    api: &fctl_client::Api,
    project: &str,
    settings: &Settings,
) -> AutopilotScope {
    match settings.powers.as_deref().map(str::trim) {
        Some("all") => api
            .autopilot(project)
            .await
            .map_or(AutopilotScope::Project, |a| a.scope),
        _ => AutopilotScope::Project,
    }
}

impl Settings {
    /// The request, `--powers all` meaning every power of `scope`.
    fn request(self, scope: AutopilotScope) -> Result<PutAutopilotRequest> {
        let direction = match (self.direction, self.direction_file) {
            (Some(d), _) => Some(d),
            (None, Some(f)) => Some(read_file_or_stdin(&f)?),
            (None, None) => None,
        };
        let check_in_minutes = self
            .check_in
            .as_deref()
            .map(|c| {
                crate::cmd::schedules::duration_ms(c)
                    .map(|ms| u32::try_from(ms / 60_000).unwrap_or(0))
                    .with_context(|| format!("{c:?} isn't a duration fctl reads: 30m, 1h, 1d"))
            })
            .transpose()?;
        let powers = self
            .powers
            .as_deref()
            .map(|p| parse_powers(p, scope))
            .transpose()?;
        Ok(PutAutopilotRequest {
            direction,
            scope: None,
            powers,
            check_in_minutes,
            crew_max: self.sessions,
            model: self.model,
            effort: self.effort,
            handoff_at: self.handoff_at,
            take_over: false,
            keep_owner: self.keep_owner,
        })
    }
}

/// `--handoff-at`: a context size like 250k, or `never` (`0`, as the API
/// takes it).
fn handoff_arg(s: &str) -> std::result::Result<u32, String> {
    use fctl_domain::context;
    if matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "never" | "off" | "default"
    ) {
        return Ok(0);
    }
    context::parse(s)
        .and_then(|t| u32::try_from(t).ok())
        .filter(|&t| context::valid(t))
        .ok_or_else(|| {
            format!(
                "use {} to {} tokens (like 250k), or never",
                context::short(context::MIN_TOKENS).to_lowercase(),
                context::short(context::MAX_TOKENS).to_lowercase()
            )
        })
}

/// When a fresh session takes over from its own, and how full that one's
/// context is.
fn handoff_line(a: &Autopilot) -> String {
    let shift = fctl_domain::autopilot::duration(
        u32::try_from(fctl_domain::autopilot::SHIFT_MS / 60_000).unwrap_or(720),
    );
    let mut line = match a.handoff_at {
        Some(at) => format!(
            "A fresh session takes over at {} tokens of context, or after {shift}",
            fctl_domain::context::short(at)
        ),
        None => format!("A fresh session takes over after {shift}"),
    };
    if let Some(t) = a.session.as_ref().and_then(|s| s.context_tokens) {
        line.push_str(&format!(
            "; the autopilot's session holds {}",
            fctl_domain::context::short(u32::try_from(t).unwrap_or(u32::MAX))
        ));
    }
    line
}

/// `settings,repos`, `all` (every power of `scope`: a project's autopilot
/// creates no projects) or `none`.
fn parse_powers(s: &str, scope: AutopilotScope) -> Result<Vec<AutopilotPower>> {
    match s.trim() {
        "all" => return Ok(fctl_domain::autopilot::default_powers(scope)),
        "none" | "" => return Ok(Vec::new()),
        _ => {}
    }
    s.split(',')
        .map(|p| {
            let p = p.trim();
            AutopilotPower::parse(match p {
                "repositories" => "repos",
                other => other,
            })
            .with_context(|| {
                format!("{p:?} isn't a power: merge, settings, secrets, repos, schedules, projects, others, all or none")
            })
        })
        .collect()
}

fn words_or_stdin(words: Vec<String>, missing: &str) -> Result<String> {
    let mut text = words.join(" ");
    if text.trim().is_empty() && !std::io::stdin().is_terminal() {
        std::io::stdin()
            .read_to_string(&mut text)
            .context("reading stdin")?;
    }
    if text.trim().is_empty() {
        bail!("{missing}");
    }
    Ok(text.trim().to_owned())
}

fn read_file_or_stdin(f: &std::path::Path) -> Result<String> {
    if f.as_os_str() == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .context("reading stdin")?;
        return Ok(text);
    }
    std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))
}

// ───────────────────────────── printing ─────────────────────────────

/// Text from the control plane, its lines as they are: Markdown the
/// autopilot reads (its brief, its plan), each line kept to what a
/// terminal shows plainly.
fn block(text: &str) -> String {
    text.lines()
        .map(style::plain)
        .collect::<Vec<_>>()
        .join("\n")
}

fn state_line(a: &Autopilot) -> String {
    match a.state {
        // Its session's runner went away: fctl doesn't wait for it.
        AutopilotState::On
            if let Some(s) = a.session.as_ref()
                && let Some(since) = s.runner_away_since =>
        {
            let runner = s
                .runner
                .as_ref()
                .map_or_else(|| "its runner".to_owned(), |r| format!("runner {}", r.name));
            let next = if a.fresh_asked {
                "a fresh session takes over on another runner as soon as one online would run it"
            } else {
                "as something next wakes it, a fresh session takes over on another runner, where one online would run it"
            };
            style::blue(&format!(
                "○ Runner away · {}#{} is on {runner}, last heard from {}: {next}",
                a.project_slug,
                s.number,
                style::ago(since)
            ))
        }
        AutopilotState::On => {
            let at_work = a.session.as_ref().is_some_and(|s| {
                matches!(
                    s.status,
                    SessionStatus::Running
                        | SessionStatus::Preparing
                        | SessionStatus::Provisioning
                        | SessionStatus::Queued
                )
            });
            if at_work {
                let s = a.session.as_ref().map(|s| s.number).unwrap_or_default();
                let fresh = if a.fresh_asked {
                    " · a fresh session takes over once this turn ends"
                } else {
                    ""
                };
                style::accent(&format!("● At work in {}#{s}{fresh}", a.project_slug))
            } else {
                match (a.wake_at, a.wake_reason) {
                    (Some(at), Some(AutopilotWakeReason::CheckIn) | None) => {
                        style::blue(&format!("○ On · checks in {}", style::until(at)))
                    }
                    (Some(at), Some(AutopilotWakeReason::Asked)) => style::blue(&format!(
                        "○ On · wakes {}, as the autopilot asked",
                        style::until(at)
                    )),
                    (Some(at), Some(_)) => {
                        style::blue(&format!("○ On · wakes {} for what's new", style::until(at)))
                    }
                    (None, _) => style::blue("○ On"),
                }
            }
        }
        AutopilotState::Paused => {
            // Whose pause it is: a person's, its own (done, or waiting for
            // people: `fctl send --wake` resumes it with a message), or fctl's.
            let who = match (&a.paused_by, a.pauser) {
                (Some(p), _) => format!(" by {}", p.name),
                (None, Some(Pauser::Person)) => " by someone".to_owned(),
                (None, Some(Pauser::Itself)) => " itself".to_owned(),
                (None, Some(Pauser::Fctl)) => " by fctl".to_owned(),
                (None, None) => String::new(),
            };
            match &a.paused_reason {
                Some(why) => style::amber(&format!("◍ Paused{who}: {why}")),
                None => style::amber(&format!("◍ Paused{who}")),
            }
        }
        AutopilotState::Off => style::dim("○ Off"),
    }
}

fn print_rules(a: &Autopilot) {
    let whose = a
        .owner
        .as_ref()
        .map_or("the owner".to_owned(), |o| o.name.clone());
    println!(
        "  {}",
        style::dim(&format!(
            "On {whose}'s Claude subscription{} · up to {} at once · checks in every {}",
            if a.keep_owner {
                ", even when others change the autopilot"
            } else {
                ""
            },
            style::count(a.crew_max, "session", "sessions"),
            fctl_domain::autopilot::duration(a.check_in_minutes)
        ))
    );
    println!("  {}", style::dim(&handoff_line(a)));
    let changes: Vec<&str> = a
        .powers
        .iter()
        .filter_map(|p| match p {
            AutopilotPower::Settings => Some("settings"),
            AutopilotPower::Secrets => Some("secrets"),
            AutopilotPower::Repos => Some("repositories"),
            AutopilotPower::Schedules => Some("schedules"),
            AutopilotPower::Merge
            | AutopilotPower::Projects
            | AutopilotPower::Others
            | AutopilotPower::Other => None,
        })
        .collect();
    let mut line = String::from(if a.powers.contains(&AutopilotPower::Merge) {
        "Starts and steers sessions, which merge their pull requests"
    } else {
        "Starts and steers sessions, which leave merging to people"
    });
    if let Some((last, rest)) = changes.split_last() {
        line.push_str("; changes ");
        if !rest.is_empty() {
            line.push_str(&format!("{} and ", rest.join(", ")));
        }
        line.push_str(last);
    }
    if a.powers.contains(&AutopilotPower::Projects) {
        line.push_str("; creates projects");
    }
    println!("  {}", style::dim(&line));
    if a.powers.contains(&AutopilotPower::Others) {
        let place = match a.scope {
            AutopilotScope::Project => "the project",
            AutopilotScope::Workspace => "the workspace",
        };
        println!(
            "  {}",
            style::dim(&format!(
                "Manages the sessions people start in {place} too: it hears from them and messages them"
            ))
        );
    }
}

fn print_status(a: &Autopilot) {
    let scope = match a.scope {
        AutopilotScope::Project => "",
        AutopilotScope::Workspace => " · the whole workspace",
    };
    println!(
        "{} {}",
        style::bold(&format!("Autopilot of {}{scope}", a.project_slug)),
        style::dim("· experimental")
    );
    println!("  {}", state_line(a));
    if let Some(problem) = &a.problem {
        println!("  {}", style::amber(problem));
    }
    print_rules(a);
    if !a.can.read {
        println!();
        println!(
            "{}",
            style::dim(
                "The autopilot works across the workspace, in projects you may not see: its plan, sessions, asks and log are for the workspace's admins, who steer it."
            )
        );
        return;
    }
    println!();
    let by = a
        .direction_by
        .as_ref()
        .map(|u| format!("{}, ", u.name))
        .unwrap_or_default();
    println!(
        "{} {}",
        style::bold("Direction"),
        style::dim(&format!("({by}{})", style::ago(a.direction_at)))
    );
    for line in a.direction.lines() {
        println!("  {}", style::plain(line));
    }
    let open: Vec<&AutopilotAsk> = a
        .asks
        .iter()
        .filter(|x| x.status == AutopilotAskStatus::Open)
        .collect();
    if !open.is_empty() {
        println!();
        println!(
            "{} {}",
            style::bold("The autopilot asks"),
            style::dim(&format!("({})", open.len()))
        );
        for ask in open {
            print_ask(ask);
        }
    }
    if !a.notes.is_empty() {
        println!();
        println!("{}", style::bold("Notes"));
        for n in &a.notes {
            print_note(n);
        }
    }
    if !a.crew.is_empty() {
        println!();
        println!(
            "{} {}",
            style::bold("Autopilot sessions"),
            style::dim(&format!("({} in all)", a.crew_total))
        );
        for c in &a.crew {
            let question = c
                .question
                .as_deref()
                .map(|q| style::blue(&format!(" · asks: {q}")))
                .unwrap_or_default();
            println!(
                "  {:<28} {}{}  {}",
                style::status(c.status),
                style::bold(&format!("{}#{}", c.project_slug, c.number)),
                question,
                style::plain(&c.title)
            );
        }
    }
    if !a.held.is_empty() {
        println!();
        println!(
            "{} {}",
            style::bold("Messages that wait for room"),
            style::dim("(they go in this order as the autopilot's sessions end their turns)")
        );
        for h in &a.held {
            print_held(h);
        }
    }
    if let Some(plan) = &a.plan {
        println!();
        let at = a.plan_at.map(style::ago).unwrap_or_default();
        println!(
            "{} {}",
            style::bold("Plan"),
            style::dim(&format!("(updated {at})"))
        );
        for line in plan.lines() {
            println!("  {}", style::plain(line));
        }
    }
}

fn print_held(h: &HeldMessage) {
    let files = match h.files.len() {
        0 => String::new(),
        1 => " · 1 file".to_owned(),
        n => format!(" · {n} files"),
    };
    println!(
        "  {} to {} {}",
        style::dim(&h.id),
        style::bold(&format!("{}#{}", h.project_slug, h.session.number)),
        style::dim(&format!("{}{files}", style::ago(h.created_at)))
    );
    for line in h.text.lines() {
        println!("    {}", style::plain(line));
    }
}

fn print_note(n: &AutopilotNote) {
    let author = n.author.as_ref().map_or("Someone", |a| a.name.as_str());
    let seen = if n.seen_at.is_none() {
        style::blue(" · not seen yet")
    } else {
        String::new()
    };
    println!(
        "  {} {}{}",
        style::dim(&n.id),
        style::dim(&format!("{author}, {}", style::ago(n.created_at))),
        seen
    );
    for line in n.text.lines() {
        println!("    {}", style::plain(line));
    }
}

fn print_ask(ask: &AutopilotAsk) {
    let what = match &ask.secret {
        Some(s) => format!(
            "needs the secret {} for {}: {}",
            style::bold(&s.name),
            s.project_slug,
            ask.text
        ),
        None => ask.text.clone(),
    };
    let state = match ask.status {
        AutopilotAskStatus::Open => style::blue("open"),
        AutopilotAskStatus::Answered => style::dim("answered"),
        AutopilotAskStatus::Declined => style::dim("declined"),
        AutopilotAskStatus::Withdrawn => style::dim("taken back"),
        AutopilotAskStatus::Other => style::dim("other"),
    };
    println!(
        "  {} {} {}",
        style::dim(&ask.id),
        state,
        style::dim(&style::ago(ask.created_at))
    );
    println!("    {}", style::plain(&what));
    if let Some(about) = &ask.about {
        println!(
            "    {}",
            style::dim(&format!(
                "About {}#{} “{}”",
                about.project_slug,
                about.number,
                style::terminal_safe(&about.title)
            ))
        );
    }
    if !ask.options.is_empty() {
        println!(
            "    {}",
            style::dim(
                &ask.options
                    .iter()
                    .map(|o| format!("[{o}]"))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        );
    }
    if let Some(answer) = &ask.answer {
        let by = ask
            .answered_by
            .as_ref()
            .map_or("Someone", |u| u.name.as_str());
        println!("    {}", style::dim(&format!("{by}: {answer}")));
    }
    if !ask.files.is_empty() {
        let by = ask
            .answered_by
            .as_ref()
            .map_or("Someone", |u| u.name.as_str());
        let to = ask.about.as_ref().map_or("the session".to_owned(), |a| {
            format!("{}#{}", a.project_slug, a.number)
        });
        let names: Vec<&str> = ask.files.iter().map(|f| f.name.as_str()).collect();
        println!(
            "    {}",
            style::dim(&format!(
                "{by} sent {to}: {}",
                style::terminal_safe(&names.join(", "))
            ))
        );
    }
}

fn print_log(log: &AutopilotLog) {
    if log.entries.is_empty() {
        println!("Nothing yet.");
    }
    for e in &log.entries {
        // Who did it, unless the line names them already.
        let by =
            e.by.as_ref()
                .filter(|u| !e.text.starts_with(u.name.as_str()))
                .map(|u| format!(" · {}", u.name))
                .unwrap_or_default();
        // A session in another of its projects goes by that project's slug.
        let session = e
            .session
            .as_ref()
            .map(|s| {
                format!(
                    " · {}#{}",
                    e.project_slug.as_deref().unwrap_or_default(),
                    s.number
                )
            })
            .unwrap_or_default();
        println!(
            "{} {}",
            style::dim(&format!("{:>8}{by}{session}", style::ago(e.at))),
            style::plain(e.text.lines().next().unwrap_or_default())
        );
        for line in e.text.lines().skip(1) {
            println!("         {}", style::plain(line));
        }
    }
    if log.has_more {
        println!("{}", style::dim("… --limit lists more"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Fctl {
        #[command(flatten)]
        autopilot: AutopilotArgs,
    }

    fn parse(args: &[&str]) -> Option<AutopilotCmd> {
        Fctl::try_parse_from(["fctl"].iter().chain(args).copied())
            .ok()
            .and_then(|f| f.autopilot.cmd)
    }

    #[test]
    fn asks_about_a_session_and_answers_with_files() {
        let Some(AutopilotCmd::Ask { session, text, .. }) = parse(&[
            "ask",
            "--session",
            "shop#41",
            "Could you send the photos?",
            "-o",
            "Sent",
        ]) else {
            panic!("parses");
        };
        assert_eq!(session.as_deref(), Some("shop#41"));
        assert_eq!(text, ["Could you send the photos?"]);
        // A secret goes to no session.
        assert!(parse(&["ask", "--secret", "KEY", "--session", "shop#41", "For CI"]).is_none());
        let Some(AutopilotCmd::Answer {
            ask,
            answer,
            attach,
            wake,
        }) = parse(&["answer", "apa_1", "-a", "a.3mf", "--attach", "b.3mf"])
        else {
            panic!("parses");
        };
        assert_eq!(ask, "apa_1");
        assert!(answer.is_empty());
        assert_eq!(attach, [PathBuf::from("a.3mf"), PathBuf::from("b.3mf")]);
        assert!(!wake);
    }

    #[test]
    fn answers_wake_a_paused_autopilot_when_asked() {
        let Some(AutopilotCmd::Answer { answer, wake, .. }) =
            parse(&["answer", "apa_1", "--wake", "Stripe"])
        else {
            panic!("parses");
        };
        assert_eq!(answer, ["Stripe"]);
        assert!(wake);
        assert!(matches!(
            parse(&["secret", "apa_1", "--wake"]),
            Some(AutopilotCmd::Secret { wake: true, .. })
        ));
        assert!(matches!(
            parse(&["decline", "apa_1", "--wake", "--reason", "Not now"]),
            Some(AutopilotCmd::Decline { wake: true, .. })
        ));
    }

    #[test]
    fn reads_parts_of_the_brief() {
        use fctl_domain::autopilot::BriefPart;
        let Some(AutopilotCmd::Brief { only }) = parse(&["brief"]) else {
            panic!("parses");
        };
        assert!(only.is_empty());
        let Some(AutopilotCmd::Brief { only }) =
            parse(&["brief", "--only", "sessions,asks", "--only", "People"])
        else {
            panic!("parses");
        };
        assert_eq!(
            only,
            [BriefPart::Sessions, BriefPart::Asks, BriefPart::People]
        );
        assert!(parse(&["brief", "--only", "crew"]).is_none());
        // An empty name asks for no part, rather than the first.
        assert!(parse(&["brief", "--only", "sessions,"]).is_none());
        assert!(parse(&["brief", "--only", ""]).is_none());
    }

    #[test]
    fn keeps_gets_and_removes_files() {
        assert!(matches!(
            parse(&["files"]),
            Some(AutopilotCmd::Files { cmd: None })
        ));
        let Some(AutopilotCmd::Files {
            cmd: Some(FilesCmd::Put { files, name }),
        }) = parse(&["files", "put", "watch.sh", "draft.md"])
        else {
            panic!("parses");
        };
        assert_eq!(
            files,
            [PathBuf::from("watch.sh"), PathBuf::from("draft.md")]
        );
        assert!(name.is_none());
        assert!(parse(&["files", "put"]).is_none());
        let Some(AutopilotCmd::Files {
            cmd: Some(FilesCmd::Get { name, all, dir, .. }),
        }) = parse(&["files", "get", "--all", "--dir", "scratch"])
        else {
            panic!("parses");
        };
        assert_eq!(
            (name, all, dir),
            (None, true, Some(PathBuf::from("scratch")))
        );
        // One file or all of them, and a directory only for all.
        assert!(parse(&["files", "get"]).is_none());
        assert!(parse(&["files", "get", "watch.sh", "--all"]).is_none());
        assert!(parse(&["files", "get", "watch.sh", "--dir", "scratch"]).is_none());
        assert!(parse(&["files", "get", "--all", "-o", "x"]).is_none());
        assert!(parse(&["files", "get", "watch.sh", "-o", "w.sh"]).is_some());
        assert!(parse(&["files", "rm"]).is_none());
        assert!(parse(&["files", "rm", "a.md", "b.md", "-p", "shop"]).is_some());
    }

    #[test]
    fn writes_scripts_executable() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("fctl-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        write_file(&dir.join("watch.sh"), "#!/bin/sh\necho hi\n")?;
        write_file(&dir.join("draft.md"), "# Draft\n")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode =
                |n: &str| std::fs::metadata(dir.join(n)).map(|m| m.permissions().mode() & 0o111);
            assert_eq!(mode("watch.sh")?, 0o111);
            assert_eq!(mode("draft.md")?, 0);
        }
        assert_eq!(std::fs::read_to_string(dir.join("draft.md"))?, "# Draft\n");
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn a_brief_keeps_its_lines() {
        assert_eq!(
            block("# Autopilot\n\n- [ ] One\n- [x] Two\u{202E}"),
            "# Autopilot\n\n- [ ] One\n- [x] Two"
        );
    }

    #[test]
    fn where_a_fresh_session_takes_over_reads_as_people_type_it() {
        assert_eq!(handoff_arg("250k"), Ok(250_000));
        assert_eq!(handoff_arg("1M"), Ok(1_000_000));
        assert_eq!(handoff_arg("never"), Ok(0));
        assert_eq!(handoff_arg("Off"), Ok(0));
        assert!(handoff_arg("50k").is_err_and(|e| e.contains("100k to 1m")));
        assert!(handoff_arg("lots").is_err());
    }

    #[test]
    fn powers_read_as_people_type_them() {
        let project = AutopilotScope::Project;
        assert_eq!(
            parse_powers("settings, repositories", project).ok(),
            Some(vec![AutopilotPower::Settings, AutopilotPower::Repos])
        );
        assert_eq!(parse_powers("none", project).ok(), Some(Vec::new()));
        assert!(parse_powers("fly", project).is_err());
        assert_eq!(
            parse_powers("merge,others", project).ok(),
            Some(vec![AutopilotPower::Merge, AutopilotPower::Others])
        );
    }

    #[test]
    fn all_is_every_power_of_its_scope() {
        let all = |scope| parse_powers("all", scope).ok().unwrap_or_default();
        assert!(!all(AutopilotScope::Project).contains(&AutopilotPower::Projects));
        assert!(all(AutopilotScope::Project).contains(&AutopilotPower::Merge));
        assert_eq!(all(AutopilotScope::Project).len(), 5);
        assert_eq!(all(AutopilotScope::Workspace).len(), 6);
        // Managing people's sessions is named, never implied.
        assert!(!all(AutopilotScope::Workspace).contains(&AutopilotPower::Others));
        // What the control plane takes for a project's autopilot.
        assert!(
            fctl_domain::autopilot::powers(AutopilotScope::Project, &all(AutopilotScope::Project))
                .is_ok()
        );
    }
}
