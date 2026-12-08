//! `fctl`: the command line for fctl, the software factory.
//!
//! People and agents use the same commands; every command that prints data
//! accepts `--json`. `FCTL_SERVER` and `FCTL_TOKEN` configure it without a
//! sign-in (CI, agents). `fctl host …` makes this machine a runner and looks
//! after it there; `fctl runners …` manages runners from anywhere.

mod cmd;
mod config;
#[cfg(test)]
mod doc_commands;
mod prompt;
mod render;
mod stall;
mod style;
mod verify;

use clap::{Parser, Subcommand};
use std::ffi::OsStr;
use std::io::IsTerminal;

#[derive(Parser)]
#[command(
    name = "fctl",
    version,
    about = "A software factory: start Claude agents, follow them, and run their sessions on your machines",
    long_about = "fctl starts Claude Code agents on your projects, streams what they do, and lets you message them. \
                  Sessions run on runners, machines with the `fctl host` service on them: \
                  `fctl host` turns this machine into one, and `fctl runners` manages them from anywhere.",
    after_help = "Examples:
  fctl login https://app.fctl.sh
  fctl run -p my-app \"Add a dark mode toggle\"
  fctl sessions --active
  fctl attach my-app#12
  fctl host install

Agents: read https://fctl.sh/llms.txt to learn fctl and this CLI: what fctl is, the words it \
uses, how to drive it from a script or a tool call (access tokens, --json, exit codes, waiting \
for a session), what to avoid, recipes, and links to every doc page as Markdown, all of them in \
one file at https://fctl.sh/llms-full.txt."
)]
struct Cli {
    /// The fctl instance (default: the one you signed in to).
    #[arg(long, global = true, env = "FCTL_SERVER", hide_env_values = true)]
    server: Option<String>,
    /// Print machine-readable JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Act for this person, by their id (usr_…) or one of their addresses:
    /// with a service account's token (fctl_svc_…), whose sessions are
    /// then theirs, on their Claude subscription.
    #[arg(
        long,
        global = true,
        env = "FCTL_ON_BEHALF_OF",
        value_name = "PERSON",
        hide_env_values = true
    )]
    on_behalf_of: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in (opens the browser to approve this device).
    Login {
        /// Instance URL, e.g. https://app.fctl.sh
        url: Option<String>,
        /// Print the link instead of opening a browser.
        #[arg(long)]
        no_browser: bool,
    },
    /// Sign out on this machine.
    Logout,
    /// Show who you are signed in as.
    Whoami,
    /// Your workspaces: their people, runners, GitHub accounts and rules.
    #[command(visible_alias = "workspace")]
    Workspaces {
        #[command(subcommand)]
        cmd: Option<cmd::workspaces::WorkspacesCmd>,
    },
    /// List, create and change projects: their settings, members, secrets
    /// and repositories.
    #[command(subcommand)]
    Projects(cmd::projects::ProjectsCmd),
    /// Start a session: an agent working on a task.
    Run(cmd::sessions::RunArgs),
    /// List sessions.
    Sessions(cmd::sessions::ListArgs),
    /// Search sessions: their titles and descriptions, what people wrote to
    /// their agents and what the agents replied, in every session you see.
    #[command(after_help = "Examples:
  fctl search login redirect           # found as typed, whatever the case and accents
  fctl search \"database migration\" -p my-app
  fctl search --json flaky | jq -r '.sessions[].session.id'")]
    Search(cmd::search::SearchArgs),
    /// The pull requests agents opened in your projects, each once, with
    /// the sessions that list it: open ones unless you ask for others.
    #[command(after_help = "Examples:
  fctl pulls                           # open ones (drafts and merge queues too), in all your workspaces
  fctl pulls -p shop --state merged
  fctl pulls --mine --json")]
    Pulls(cmd::pulls::PullsArgs),
    /// Show a session's details.
    Show {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
    },
    /// Rename a session or say what it is about (agents: the session they
    /// run in), or change the model and effort level its agent works at.
    #[command(
        after_help = "Examples:\n  fctl edit my-app#12 --title \"Fix the flaky login test\"\n  \
                            fctl edit my-app#12 --description \"\"       # clear the description\n  \
                            fctl edit my-app#12 --effort medium        # plan at xhigh, then build at medium\n  \
                            fctl edit my-app#12 --model sonnet         # its next step reads the conversation without the cache\n  \
                            fctl edit --title \"Retry failed uploads\"   # an agent, in its sandbox"
    )]
    Edit(cmd::sessions::EditArgs),
    /// Publish screenshots for a pull request at links anyone who has one
    /// can open, until they expire (agents, in the sandbox of a session whose
    /// project publishes screenshots). Prints Markdown that shows each.
    #[command(
        after_help = "GitHub takes no uploads from a session's token, so `gh pr edit --attach` fails \
there. Put the Markdown this prints in the pull request instead.

Examples:
  fctl publish before.png after.png
  fctl publish --json after.png | jq -r '.published[].markdown'"
    )]
    Publish(cmd::publish::PublishArgs),
    /// Ask the people who follow your session for their input (agents, in
    /// its sandbox): a decision only they can make, access, an answer. They
    /// see it where they follow the session, with the answers you offer to
    /// click, and hear of it as your turn ends; end it then. Their answer
    /// comes as a message.
    #[command(after_help = "Examples:
  fctl ask \"Round Danish prices to whole kroner, or keep øre?\" -o \"Round to whole kroner\" -o \"Keep øre\"
  fctl ask \"Which Stripe account should the webhooks use?\"
  fctl ask --withdraw                  # you found the answer yourself")]
    Ask(cmd::ask::AskArgs),
    /// Mint an identity token, which proves to a service that a request
    /// comes from your session (agents, in its sandbox): an OpenID Connect
    /// ID token your workspace's issuer signs, saying whom the session runs
    /// for and its project, workspace and runner. It lasts 10 minutes.
    #[command(
        name = "id-token",
        after_help = "Services check it with the keys of its issuer (`iss`), as clouds do for AWS roles, \
Google Cloud workload identity and Azure federated credentials: \
https://fctl.sh/docs/identity-tokens

Examples:
  curl -H \"Authorization: Bearer $(fctl id-token -a https://api.acme.dev)\" https://api.acme.dev/deploys
  fctl id-token -a sts.amazonaws.com --aws-session-tags
  fctl id-token -a api://AzureADTokenExchange --subject project
  fctl id-token -a https://vault.acme.dev --claims     # what it says, without the token"
    )]
    IdToken(cmd::id_token::IdTokenArgs),
    /// Resolve review threads of a pull request (agents that review and
    /// comment, in their session's sandbox): GitHub lets only tokens that
    /// can push resolve them, so fctl does it for them.
    #[command(after_help = "Examples:\n  fctl resolve PRRT_kwDOABCD1234\n  \
                            fctl resolve PRRT_kwDOABCD1234 PRRT_kwDOEFGH5678\n  \
                            fctl resolve --unresolve PRRT_kwDOABCD1234")]
    Resolve(cmd::resolve::ResolveArgs),
    /// Read and write the project's tickets (agents, in the sandbox of a
    /// session whose project tracks its work in Linear, or in one
    /// repository's GitHub issues): fctl reaches the tracker for them,
    /// whatever it is.
    #[command(after_help = "Examples:
  fctl ticket                          # the tracker, and the ticket this session works on
  fctl ticket list --search \"login\"
  fctl ticket view ENG-123
  fctl ticket comment ENG-123 \"The fix needs a migration first: should it run in the deploy?\"
  fctl ticket create --title \"Add a test for retries\" --parent ENG-123
  fctl ticket update ENG-123 --state \"In Review\" --add-label Bug")]
    Ticket(cmd::ticket::TicketArgs),
    /// Read and post in Slack (agents, in the sandbox of a session that
    /// started in Slack, or whose workspace makes channels readable): the
    /// thread the session started from, readable channels, and a reply in
    /// its own thread. fctl reaches Slack for them, and keeps them to it.
    #[command(after_help = "Examples:
  fctl slack                           # what this session reaches in Slack
  fctl slack thread                    # what's new in its thread since you last read it
  fctl slack thread --all
  fctl slack history deploys --since 2d
  fctl slack read https://acme.slack.com/archives/C0123ABC/p1700000000000100
  fctl slack search \"checkout 500\"
  fctl slack reply \"Looking into it: the deploy log is at https://…\"")]
    Slack(cmd::slack::SlackArgs),
    /// Delete published screenshots before they expire (people who manage
    /// their session).
    Unpublish {
        /// Links to published screenshots.
        #[arg(required = true, value_name = "LINK")]
        links: Vec<String>,
    },
    /// A project's memory: notes agents and people keep for the agents of
    /// later sessions, which each session's agent starts with. In a
    /// session's sandbox, the agent keeps its project's.
    #[command(
        after_help = "Examples:\n  fctl memory                        # the notes, newest first\n  \
                            fctl memory -p my-app --stale      # with the stale ones\n  \
                            fctl memory add \"The e2e tests need Chromium: run npx playwright install chromium first.\"\n  \
                            fctl memory stale mem_01JC3V… --reason \"The script moved to xtask\"\n  \
                            fctl memory duplicate mem_01JC3V… --of mem_01JC2Q…\n  \
                            fctl memory rm mem_01JC3V…         # people who can edit the project"
    )]
    Memory(cmd::memory::MemoryArgs),
    /// Record a retrospective as you finish a piece of work, and update it
    /// as later turns carry on with it (agents, in a session's sandbox), or
    /// read a project's (`fctl retro list`).
    #[command(
        after_help = "Examples:\n  fctl retro --outcome completed --worked-on \"Retried failed uploads (#41).\" \\\n    \
                            --approach \"Used the existing backoff helper.\" --challenges \"The tests need MinIO.\" \\\n    \
                            --insights \"Start MinIO with docker compose up minio first.\"\n  \
                            fctl retro update rtr_01JC3W… --outcome completed   # the parts left out stay\n  \
                            fctl retro list -p my-app --outcome blocked\n  \
                            fctl retro list my-app#12"
    )]
    Retro(cmd::retro::RetroArgs),
    /// Review agents: a project's reviews of its pull requests, asking for
    /// one, and turning them on or off (people); reading fctl's earlier
    /// findings and posting a review (review agents, in their sandbox).
    #[command(after_help = "Examples:
  fctl review                          # the project's reviews, newest first
  fctl review settings --on --effort high
  fctl review start acme/web#12
  fctl review threads                  # a review agent, in its sandbox
  fctl review submit review.json       # a review agent, in its sandbox")]
    Review(cmd::review::ReviewArgs),
    /// Schedules: tasks fctl starts a session for on its own, once at a set
    /// time or again and again, on the Claude subscription of the person
    /// each runs for. Run one now, or from another tool with an access
    /// token.
    #[command(
        visible_alias = "schedule",
        after_help = "Examples:
  fctl schedules                       # the project's schedules
  fctl schedules add \"Weekly dependencies\" --cron \"0 9 * * 1\" -m \"Update the dependencies…\"
  fctl schedules add --at 2h -m \"Check whether the deploy went out.\"
  fctl schedules run \"Weekly dependencies\"
  fctl schedules pause sch_01JC…
  fctl schedules runs sch_01JC…"
    )]
    Schedules(cmd::schedules::SchedulesArgs),
    /// Webhooks: addresses fctl posts a workspace's or a project's events
    /// to as they happen (a session starts, finishes a turn, asks something,
    /// has pull requests ready for review; reviews; schedules), signed with
    /// each one's secret.
    #[command(
        visible_alias = "webhook",
        after_help = "Examples:
  fctl webhooks                        # the workspace's webhooks (its admins)
  fctl webhooks -p web                 # a project's
  fctl webhooks add https://hooks.example.com/fctl --events session.question,session.ready_for_review
  fctl webhooks test \"Deploy bot\" --event session.ready_for_review
  fctl webhooks deliveries \"Deploy bot\" --failed
  fctl webhooks resend \"Deploy bot\" --failed --since 6h
  fctl webhooks events                 # what webhooks get"
    )]
    Webhooks(cmd::webhooks::WebhooksArgs),
    /// Service accounts: a workspace's credentials for programs of its own
    /// (a portal where people start agents, a chat bot, a script), which
    /// start sessions for the people who allow them, run its schedules and
    /// read its sessions. Its admins make them; everyone says whether each
    /// may start sessions for them.
    #[command(
        name = "service-accounts",
        visible_alias = "service-account",
        after_help = "Examples:
  fctl service-accounts                # the workspace's, with your answer to each
  fctl service-accounts create \"Acme portal\" --description \"Our agent portal at portal.acme.dev\"
  fctl service-accounts allow \"Acme portal\"
  fctl service-accounts people \"Acme portal\"
  FCTL_TOKEN=fctl_svc_… fctl run -p web --on-behalf-of ada@acme.dev \"Fix the login redirect\""
    )]
    ServiceAccounts(cmd::service_accounts::ServiceAccountsArgs),
    /// A project's autopilot (experimental): an agent that runs the
    /// project, or its whole workspace, on its own. People put it on, steer
    /// it and answer what it asks; in its own session's sandbox, the
    /// autopilot keeps its plan and log and asks people.
    #[command(after_help = "Examples:
  fctl autopilot -p crm                  # where it stands
  fctl autopilot on -p crm --direction \"Build a CRM for small agencies…\"
  fctl autopilot steer -p crm \"Focus on the pipeline board this week.\"
  fctl autopilot answer -p crm apa_01JC… \"Stripe\"
  fctl autopilot secret -p crm apa_01JC…   # asks for the value without showing it
  fctl autopilot pause -p crm
  fctl autopilot brief                   # the autopilot, in its sandbox")]
    Autopilot(cmd::autopilot::AutopilotArgs),
    /// Follow a session live and message the agent (Ctrl-C detaches).
    Attach {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
        /// Follow without sending messages.
        #[arg(long)]
        read_only: bool,
    },
    /// Print a session's transcript.
    #[command(after_help = "Examples:
  fctl logs my-app#12                 # all of it
  fctl logs my-app#12 --last-turn     # the last message to the agent, and what followed
  fctl logs -f my-app#12              # and keep following
  fctl logs my-app#12 --json          # one event per line (JSON Lines)")]
    Logs {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
        /// Keep following new events.
        #[arg(short, long)]
        follow: bool,
        /// Only its last turn: the last message to the agent, and what
        /// followed.
        #[arg(long)]
        last_turn: bool,
    },
    /// Print the diffs of a session's changes, as its agent last read them
    /// (since its branch left the base branch, uncommitted work included):
    /// every changed file's, or those of the paths given.
    #[command(after_help = "Examples:
  fctl diff my-app#12                    # every changed file, as git prints them
  fctl diff my-app#12 src/auth           # the files in a directory
  fctl diff my-app#12 --repo acme/docs   # another repository the agent changed
  fctl diff my-app#12 | git apply        # the same changes, here
  fctl diff --json my-app#12 | jq -r '.files[].path'")]
    Diff(cmd::sessions::DiffArgs),
    /// Send a message to a session's agent. A stopped session resumes for
    /// it, on the Claude subscription it ran on.
    Send {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
        /// The message (or pipe it in).
        message: Vec<String>,
        /// Send a file with it (repeat for more, up to 10).
        #[arg(short, long = "attach", value_name = "FILE")]
        attach: Vec<std::path::PathBuf>,
        /// Send it at most once: run the same command again with the same
        /// key, within a day, and the session gets the message only if it
        /// didn't yet; another message with the key is one of its own. A
        /// failed send names the key it used.
        #[arg(long, value_name = "KEY")]
        key: Option<String>,
        /// To the session a paused autopilot works in: resume the
        /// autopilot with the message, so that it takes it up as the
        /// autopilot (planning, starting and steering sessions) rather
        /// than its agent alone. Takes steering the autopilot.
        #[arg(long)]
        wake: bool,
    },
    /// The files sent in a session, with its messages or as it started:
    /// list them, and download them.
    #[command(
        subcommand,
        after_help = "Examples:
  fctl files list my-app#12                  # name, size, when, id
  fctl files get my-app#12 model.3mf         # writes ./model.3mf
  fctl files get my-app#12 --all --dir in/   # every file, the newest of each name
  fctl send my-app#14 --attach model.3mf \"Slice this one\"   # and pass it on"
    )]
    Files(cmd::files::FilesCmd),
    /// Interrupt the agent's current turn.
    Interrupt {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
    },
    /// Dismiss the question a session's agent asks, without answering it:
    /// the agent isn't woken, and the transcript says you dismissed it.
    #[command(
        after_help = "To answer it instead, send the session a message (fctl send).

Examples:
  fctl dismiss my-app#12"
    )]
    Dismiss {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
    },
    /// Stop a session (its sandbox is kept so it can resume).
    Stop {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
    },
    /// Move a session off its runner, to another that would run it: for a
    /// runner that went quiet, or sleeps but for a moment now and then.
    #[command(
        name = "move",
        after_help = "It doesn't wait for that runner: one online stops the session first, for a minute at most.
It carries on as a resume on another runner does: from its snapshot, if it has one, else from its branch with a new conversation.

Examples:
  fctl move my-app#12"
    )]
    Move {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
    },
    /// Resume a stopped or failed session on your Claude subscription,
    /// optionally with a new message.
    Resume {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
        /// A message for the agent when it resumes.
        message: Vec<String>,
        /// Send a file with the message (repeat for more, up to 10).
        #[arg(short, long = "attach", value_name = "FILE")]
        attach: Vec<std::path::PathBuf>,
    },
    /// Continue a session on your Claude subscription: one that waits for
    /// its subscription's limit to reset, or for a message, starts again
    /// on yours, and a stopped one resumes on it. Messages keep a session
    /// on the subscription it ran on.
    #[command(
        name = "take-over",
        after_help = "It runs on the Claude connection you chose for its workspace (Settings → Claude), which may be another of your own.

Examples:
  fctl take-over my-app#12"
    )]
    TakeOver {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
    },
    /// Follow a session: notifications reach you when it waits for your
    /// reply, pauses on a usage limit or fails.
    Follow {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
    },
    /// Stop following a session (no more notifications about it).
    Unfollow {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
    },
    /// Share a session with someone in its workspace, or change what they
    /// may do in it (its owners); without them, list who it is shared
    /// with. Its project's people see it already.
    #[command(
        after_help = "Whoever can message a session's agent can have it hand over what its sandbox holds: the project's secrets, its GitHub tokens and the Claude token it runs on.

Examples:
  fctl share my-app#12                                  # who it is shared with
  fctl share my-app#12 grace@example.com                # they view it and message its agent
  fctl share my-app#12 grace@example.com --role viewer  # they only view it
  fctl unshare my-app#12 grace@example.com"
    )]
    Share(cmd::sessions::ShareArgs),
    /// Stop sharing a session with someone (its owners).
    Unshare {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
        /// Their address in the session's workspace, or their user id.
        person: String,
    },
    /// Archive a session (its owners): lists leave it out, and nothing that
    /// happens to its pull requests reaches its agent. Messages still do.
    Archive {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
    },
    /// Bring an archived session back into the lists (its owners).
    Unarchive {
        /// A session: its id (ses_…), its URL, or project#number.
        session: String,
    },
    /// Open a session or project in the browser (or the Claude app with --claude).
    Open {
        /// A session or project (default: the instance).
        target: Option<String>,
        /// Open the session in the Claude app instead, or on claude.ai without one.
        #[arg(long)]
        claude: bool,
    },
    /// Connect your Claude subscription.
    #[command(subcommand)]
    Claude(cmd::claude::ClaudeCmd),
    /// Choose what notifies you, and see the browsers that show it.
    #[command(subcommand)]
    Notifications(cmd::notifications::NotificationsCmd),
    /// Make this machine a runner, and look after the host service that
    /// runs its sessions here.
    ///
    /// A runner is a machine that runs sessions; the host is the `fctl host`
    /// service on it, which connects to the control plane and runs each
    /// session in a sandbox of its own. One machine runs one host and is one
    /// runner. These commands act on the machine you run them on; `fctl
    /// runners` sees and manages runners from anywhere, by name or id.
    #[command(subcommand)]
    Host(cmd::host::HostCmd),
    /// Runners, the machines that run sessions, from any machine: the ones
    /// you see, approving the ones that wait in your workspaces, managing
    /// them, and workspaces' enrollment tokens.
    ///
    /// A runner is a machine with the `fctl host` service on it, which
    /// `fctl host install` registers. These commands take a runner by name
    /// or id, from any machine; `fctl host` looks after the one you are on.
    #[command(
        visible_alias = "runner",
        after_help = "Examples:
  fctl runners                                  # yours, your workspaces' (every one for instance admins)
  fctl runners --pending                        # the ones that wait for approval
  fctl runners approve build-7                  # its name or id
  fctl runners reject rnr_01JC…
  fctl runners remove build-7 --yes
  fctl runners enrollment-tokens create \"Build fleet\" -w acme --remove-offline-after 5m"
    )]
    Runners {
        #[command(subcommand)]
        cmd: Option<cmd::runners::RunnersCmd>,
        /// Only this workspace's (its slug or id), without a command.
        #[arg(short, long)]
        workspace: Option<String>,
        /// Only the ones that wait for approval, without a command.
        #[arg(long)]
        pending: bool,
    },
    /// Manage people, invitations, workspaces, GitHub and runners
    /// (instance admins).
    #[command(subcommand)]
    Admin(cmd::admin::AdminCmd),
    /// Set the address commits credit you with, set up two-factor sign-in,
    /// export your data, or delete your account.
    #[command(subcommand)]
    Account(cmd::account::AccountCmd),
    /// Create a personal access token for scripts, CI and bots, limited to
    /// what it is for.
    Token(cmd::tokens::TokenArgs),
    /// Where you are signed in and your access tokens, and revoke them.
    Tokens {
        #[command(subcommand)]
        cmd: Option<cmd::tokens::TokensCmd>,
    },
    /// Update fctl itself.
    #[command(name = "self", subcommand)]
    SelfCmd(cmd::selfcmd::SelfCmd),
    /// Shell completions: print them, or set them up with --install.
    Completions {
        /// bash, zsh, fish, elvish or powershell (with --install: yours).
        shell: Option<clap_complete::Shell>,
        /// Set them up for your shell (zsh, bash or fish).
        #[arg(long)]
        install: bool,
        /// Rewrite the scripts installed earlier (fctl self update does this).
        #[arg(long, conflicts_with = "install")]
        refresh: bool,
    },
}

fn main() {
    let cli = Cli::parse();
    let filter = tracing_subscriber::EnvFilter::try_from_env("FCTL_LOG").unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(
            if matches!(cli.command, Command::Host(cmd::host::HostCmd::Run)) {
                "info"
            } else {
                "warn"
            },
        )
    });
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(log_colors(
            std::io::stderr().is_terminal(),
            std::env::var_os("NO_COLOR").as_deref(),
            std::env::var_os("FCTL_LOG_FORMAT").as_deref(),
        ))
        .with_target(false)
        .init();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("fctl: {e}");
            std::process::exit(70);
        }
    };
    let code = match rt.block_on(run(cli)) {
        Ok(()) => 0,
        Err(e) => {
            if let Some(api) = e.downcast_ref::<fctl_client::Error>().and_then(|e| e.api()) {
                eprintln!(
                    "{} {}",
                    style::red("error:"),
                    style::terminal_safe(&api.message)
                );
                if api.code == fctl_proto::ErrorCode::VerificationRequired {
                    eprintln!(
                        "{}",
                        style::dim(
                            "In a terminal, fctl asks for it. Without one, confirm first: `fctl account verify --code <code>`."
                        )
                    );
                }
            } else {
                eprintln!("{} {e:#}", style::red("error:"));
            }
            1
        }
    };
    std::process::exit(code);
}

/// Whether the log on stderr takes colors: only in a terminal, since the
/// host service's log goes to a file (launchd) or the journal (systemd),
/// which would keep the color codes. `NO_COLOR` (unless empty, as
/// tracing-subscriber reads it) and `FCTL_LOG_FORMAT=plain`, which the
/// service sets, take them off a terminal too.
fn log_colors(terminal: bool, no_color: Option<&OsStr>, format: Option<&OsStr>) -> bool {
    terminal && no_color.is_none_or(OsStr::is_empty) && format.is_none_or(|f| f != "plain")
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let server = cli.server.as_deref();
    let json = cli.json;
    config::act_for(cli.on_behalf_of.as_deref());
    match cli.command {
        Command::Login { url, no_browser } => {
            cmd::auth::login(url.as_deref().or(server), no_browser, json).await
        }
        Command::Logout => cmd::auth::logout(server).await,
        Command::Whoami => cmd::auth::whoami(server, json).await,
        Command::Workspaces { cmd: c } => {
            let c = c.unwrap_or(cmd::workspaces::WorkspacesCmd::List);
            cmd::workspaces::run(server, c, json).await
        }
        Command::Projects(c) => cmd::projects::run(server, c, json).await,
        Command::Run(args) => cmd::sessions::start(server, args, json).await,
        Command::Sessions(args) => cmd::sessions::list(server, args, json).await,
        Command::Search(args) => cmd::search::run(server, args, json).await,
        Command::Show { session } => cmd::sessions::show(server, &session, json).await,
        Command::Edit(args) => cmd::sessions::edit(server, args, json).await,
        Command::Publish(args) => cmd::publish::publish(args, json).await,
        Command::Ask(args) => cmd::ask::run(args, json).await,
        Command::IdToken(args) => cmd::id_token::run(args, json).await,
        Command::Pulls(args) => cmd::pulls::run(server, args, json).await,
        Command::Unpublish { links } => cmd::publish::unpublish(server, &links, json).await,
        Command::Memory(args) => cmd::memory::run(server, args, json).await,
        Command::Retro(args) => cmd::retro::run(server, args, json).await,
        Command::Review(args) => cmd::review::run(server, args, json).await,
        Command::Schedules(args) => cmd::schedules::run(server, args, json).await,
        Command::Webhooks(args) => cmd::webhooks::run(server, args, json).await,
        Command::ServiceAccounts(args) => cmd::service_accounts::run(server, args, json).await,
        Command::Autopilot(args) => cmd::autopilot::run(server, args, json).await,
        Command::Attach { session, read_only } => {
            cmd::attach::attach(server, &session, read_only).await
        }
        Command::Logs {
            session,
            follow,
            last_turn,
        } => cmd::sessions::logs(server, &session, follow, last_turn, json).await,
        Command::Diff(args) => cmd::sessions::diff(server, args, json).await,
        Command::Files(cmd) => cmd::files::run(server, cmd, json).await,
        Command::Send {
            session,
            message,
            attach,
            key,
            wake,
        } => {
            cmd::sessions::send(
                server,
                &session,
                &message.join(" "),
                &attach,
                key.as_deref(),
                wake,
                json,
            )
            .await
        }
        Command::Interrupt { session } => cmd::sessions::interrupt(server, &session).await,
        Command::Dismiss { session } => cmd::sessions::dismiss(server, &session, json).await,
        Command::Stop { session } => cmd::sessions::stop(server, &session, json).await,
        Command::Move { session } => cmd::sessions::move_off(server, &session, json).await,
        Command::Resume {
            session,
            message,
            attach,
        } => cmd::sessions::resume(server, &session, &message.join(" "), &attach, json).await,
        Command::TakeOver { session } => cmd::sessions::take_over(server, &session, json).await,
        Command::Follow { session } => cmd::sessions::follow(server, &session, true, json).await,
        Command::Unfollow { session } => cmd::sessions::follow(server, &session, false, json).await,
        Command::Share(args) => cmd::sessions::share(server, args, json).await,
        Command::Unshare { session, person } => {
            cmd::sessions::unshare(server, &session, &person, json).await
        }
        Command::Archive { session } => cmd::sessions::archive(server, &session, true, json).await,
        Command::Unarchive { session } => {
            cmd::sessions::archive(server, &session, false, json).await
        }
        Command::Open { target, claude } => {
            cmd::sessions::open(server, target.as_deref(), claude).await
        }
        Command::Claude(c) => cmd::claude::run(server, c, json).await,
        Command::Notifications(c) => cmd::notifications::run(server, c, json).await,
        Command::Host(c) => cmd::host::run(server, c, json).await,
        Command::Runners {
            cmd: c,
            workspace,
            pending,
        } => {
            let c = c.unwrap_or(cmd::runners::RunnersCmd::List { workspace, pending });
            cmd::runners::run(server, c, json).await
        }
        Command::Admin(c) => cmd::admin::run(server, c, json).await,
        Command::Account(c) => cmd::account::run(server, c, json).await,
        Command::Token(args) => cmd::tokens::create(server, args, json).await,
        Command::Tokens { cmd: c } => {
            let c = c.unwrap_or(cmd::tokens::TokensCmd::List);
            cmd::tokens::run(server, c, json).await
        }
        Command::Resolve(args) => cmd::resolve::resolve(args, json).await,
        Command::Ticket(args) => cmd::ticket::run(args, json).await,
        Command::Slack(args) => cmd::slack::run(args, json).await,
        Command::SelfCmd(c) => cmd::selfcmd::run(c, json).await,
        Command::Completions {
            shell,
            install,
            refresh,
        } => cmd::completions::run(shell, install, refresh),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn every_command_is_well_formed() {
        // Clap's own checks: no flag defined twice in a command, groups of
        // flags that exist, and the like.
        Cli::command().debug_assert();
    }

    #[test]
    fn help_texts_leave_the_source_indentation_out() {
        // A help text that goes on to the next line without a `\` keeps the
        // spaces that indent that line in the source, and prints them.
        fn check(cmd: &clap::Command, path: &str) {
            let texts = [
                cmd.get_about(),
                cmd.get_long_about(),
                cmd.get_before_help(),
                cmd.get_before_long_help(),
                cmd.get_after_help(),
                cmd.get_after_long_help(),
            ];
            let args = cmd
                .get_arguments()
                .flat_map(|a| [a.get_help(), a.get_long_help()]);
            for text in texts.into_iter().chain(args).flatten() {
                for line in text.to_string().lines() {
                    let indent = line.len() - line.trim_start().len();
                    assert!(indent <= 8, "`{path} --help` prints {line:?}");
                }
            }
            for sub in cmd.get_subcommands() {
                check(sub, &format!("{path} {}", sub.get_name()));
            }
        }
        check(&Cli::command(), "fctl");
    }

    #[test]
    fn the_help_points_agents_to_llms_txt() {
        // `fctl` alone prints the short help, as `-h` does; `--help` and
        // `fctl help` the long one. Wrapped to the terminal's width.
        for line in ["fctl", "fctl -h", "fctl --help", "fctl help"] {
            let Err(e) = Cli::try_parse_from(line.split(' ')) else {
                panic!("`{line}` ran a command");
            };
            let help = e.render().to_string();
            let words = help.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                words.contains("Agents: read https://fctl.sh/llms.txt to learn fctl"),
                "`{line}` printed {help}"
            );
        }
    }

    #[test]
    fn the_slack_events_a_project_may_choose_are_fctls() {
        use clap::CommandFactory;
        let cmd = Cli::command();
        let help = cmd
            .find_subcommand("projects")
            .and_then(|p| p.find_subcommand("slack"))
            .and_then(|c| c.get_after_help())
            .map(|h| h.to_string())
            .unwrap_or_default();
        let named: Vec<&str> = help
            .split(|c: char| !(c.is_ascii_lowercase() || c == '_' || c == '.'))
            .map(|w| w.trim_matches('.'))
            .filter(|w| w.contains('.') && !w.contains(".."))
            .collect();
        assert!(named.len() >= 6, "{help}");
        for kind in named {
            assert!(
                fctl_domain::hooks::Kind::parse(kind).is_some(),
                "`fctl projects slack --help` names {kind}, which isn't an event"
            );
        }
    }

    #[test]
    fn the_log_takes_colors_only_in_a_terminal() {
        let plain = Some(OsStr::new("plain"));
        // `fctl host run` in a terminal; into a file or a pipe; as the host
        // service runs it, into a file or the journal.
        assert!(log_colors(true, None, None));
        assert!(!log_colors(false, None, None));
        assert!(!log_colors(false, None, plain));
        // NO_COLOR, unless empty, and the service's setting take them off a
        // terminal too.
        assert!(!log_colors(true, Some(OsStr::new("1")), None));
        assert!(log_colors(true, Some(OsStr::new("")), None));
        assert!(!log_colors(true, None, plain));
    }

    #[test]
    fn sessions_are_shared_and_archived_from_the_top() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("fctl").chain(args.iter().copied()))
                .map(|c| c.command)
        };
        assert!(matches!(
            parse(&["unshare", "my-app#12", "grace@example.com"]),
            Ok(Command::Unshare { .. })
        ));
        assert!(matches!(
            parse(&["archive", "my-app#12", "--json"]),
            Ok(Command::Archive { .. })
        ));
        assert!(matches!(
            parse(&["unarchive", "ses_01ABC"]),
            Ok(Command::Unarchive { .. })
        ));
        assert!(matches!(
            parse(&["sessions", "--archived", "-p", "my-app"]),
            Ok(Command::Sessions(cmd::sessions::ListArgs {
                archived: true,
                ..
            }))
        ));
        assert!(matches!(
            parse(&["sessions", "--since", "1h"]),
            Ok(Command::Sessions(cmd::sessions::ListArgs {
                since: Some(_),
                ..
            }))
        ));
        assert!(matches!(
            parse(&["projects", "secrets", "set", "STRIPE_KEY", "-p", "my-app"]),
            Ok(Command::Projects(cmd::projects::ProjectsCmd::Secrets(_)))
        ));
        assert!(matches!(
            parse(&["projects", "members", "-p", "my-app", "--json"]),
            Ok(Command::Projects(cmd::projects::ProjectsCmd::Members(_)))
        ));
        // A secret's value never comes as an argument.
        assert!(parse(&["projects", "secrets", "set", "STRIPE_KEY", "sk_live_123"]).is_err());
    }

    #[test]
    fn edit_changes_the_model_or_effort_alone() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("fctl").chain(args.iter().copied()))
                .map(|c| c.command)
        };
        assert!(matches!(
            parse(&["edit", "my-app#12", "--effort", "medium"]),
            Ok(Command::Edit(cmd::sessions::EditArgs {
                effort: Some(_),
                title: None,
                ..
            }))
        ));
        assert!(matches!(
            parse(&["edit", "my-app#12", "--model", "sonnet", "--effort", "high"]),
            Ok(Command::Edit(cmd::sessions::EditArgs {
                model: Some(_),
                effort: Some(_),
                ..
            }))
        ));
        // Something to change.
        assert!(parse(&["edit", "my-app#12"]).is_err());
    }

    #[test]
    fn runners_are_approved_and_enrolled_from_the_top() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("fctl").chain(args.iter().copied()))
                .map(|c| c.command)
        };
        use cmd::runners::{EnrollmentTokensCmd, RunnersCmd};
        assert!(matches!(
            parse(&["runners"]),
            Ok(Command::Runners {
                cmd: None,
                pending: false,
                ..
            })
        ));
        assert!(matches!(
            parse(&["runners", "--pending", "-w", "acme"]),
            Ok(Command::Runners {
                cmd: None,
                pending: true,
                workspace: Some(_),
            })
        ));
        assert!(matches!(
            parse(&["runners", "approve", "build-7", "--json"]),
            Ok(Command::Runners {
                cmd: Some(RunnersCmd::Approve { .. }),
                ..
            })
        ));
        assert!(matches!(
            parse(&["runner", "reject", "rnr_01ABC"]),
            Ok(Command::Runners {
                cmd: Some(RunnersCmd::Reject { .. }),
                ..
            })
        ));
        let Ok(Command::Runners {
            cmd:
                Some(RunnersCmd::EnrollmentTokens {
                    cmd:
                        Some(EnrollmentTokensCmd::Create {
                            name,
                            approval,
                            remove_offline_after,
                            ..
                        }),
                    workspace,
                }),
            ..
        }) = parse(&[
            "runners",
            "enrollment-tokens",
            "create",
            "Build fleet",
            "-w",
            "acme",
            "--approval",
            "--remove-offline-after",
            "5m",
            "--expires",
            "never",
        ])
        else {
            panic!("expected an enrollment token to be made");
        };
        assert_eq!(
            (name.as_str(), approval, workspace.as_deref()),
            ("Build fleet", true, Some("acme"))
        );
        assert!(remove_offline_after.is_some());
        assert!(
            parse(&[
                "runners",
                "enroll-tokens",
                "create",
                "x",
                "--expires",
                "soon"
            ])
            .is_err()
        );
        // An enrollment token is the whole registration: no runner token,
        // workspace or personal runner with it.
        assert!(matches!(
            parse(&["host", "install", "--enroll", "fctl_et_x"]),
            Ok(Command::Host(cmd::host::HostCmd::Install { .. }))
        ));
        for other in [
            &["--token", "fctl_rt_x"][..],
            &["--workspace", "acme"],
            &["--personal"],
        ] {
            let mut args = vec!["host", "install", "--enroll", "fctl_et_x"];
            args.extend_from_slice(other);
            assert!(parse(&args).is_err(), "{args:?}");
        }
    }
}
