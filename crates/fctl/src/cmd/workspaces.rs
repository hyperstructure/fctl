//! `fctl workspaces …`: the workspaces you are in, their people, runners,
//! GitHub accounts and settings.

use crate::config;
use crate::style;
use anyhow::{Context, Result, bail};
use clap::builder::BoolishValueParser;
use clap::{ArgGroup, Subcommand, ValueEnum};
use fctl_client::Api;
use fctl_proto::api::{
    BaseRole, ConnectGithubRequest, CreateWorkspaceRequest, GithubConnectionStatus,
    InviteToWorkspaceRequest, ReviewAppAccount, ReviewAppState, Runner, UpdateMembershipRequest,
    UpdateWorkspaceRequest, Workspace, WorkspaceInvitation, WorkspaceMember, WorkspaceReviewApp,
};
use fctl_proto::session::{WorkspaceColor, WorkspaceRole};
use std::io::{BufRead, IsTerminal, Write};

/// A workspace's color: one of the brand's, or one of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Color {
    Workspace(WorkspaceColor),
    /// `#rrggbb`.
    Own(String),
}

impl Color {
    /// The request's `color` and `hex`: with a color of its own, the
    /// workspace color nearest it too, which control planes before colors
    /// of their own keep in its place.
    fn request(&self) -> (WorkspaceColor, Option<String>) {
        match self {
            Self::Workspace(c) => (*c, None),
            Self::Own(hex) => (
                fctl_domain::validate::nearest_color(hex).unwrap_or(WorkspaceColor::Ink),
                Some(hex.clone()),
            ),
        }
    }
}

fn color(s: &str) -> Result<Color, String> {
    if let Some(c) = WorkspaceColor::parse(&s.trim().to_lowercase()) {
        return Ok(Color::Workspace(c));
    }
    match fctl_domain::validate::own_color("color", s) {
        Ok(Some(hex)) => Ok(Color::Own(hex)),
        _ => Err("use yellow, pink, blue, ink or a color of its own as #rrggbb".into()),
    }
}

/// How a workspace's color reads: its name, or its own `#rrggbb`.
fn color_text(w: &Workspace) -> String {
    w.hex.as_deref().map_or_else(
        || w.color.as_str().to_owned(),
        |hex| style::terminal_safe(hex).into_owned(),
    )
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Base {
    /// Members see the projects they are members of.
    None,
    /// Members see every project's sessions.
    Viewer,
    /// Members start sessions and message agents in every project.
    Editor,
    /// Members also change every project's settings, secrets and members.
    Maintainer,
}

impl From<Base> for BaseRole {
    fn from(b: Base) -> Self {
        match b {
            Base::None => Self::None,
            Base::Viewer => Self::Viewer,
            Base::Editor => Self::Editor,
            Base::Maintainer => Self::Maintainer,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Role {
    Admin,
    Member,
}

#[derive(Subcommand)]
pub enum LinearCmd {
    /// The Linear workspaces it works in (the default).
    #[command(visible_alias = "ls")]
    List,
    /// Install fctl's app in a Linear workspace and connect it (admins of
    /// both). Opens Linear's sign-in in your browser.
    Connect {
        /// Print the link without opening a browser.
        #[arg(long)]
        no_browser: bool,
    },
    /// Stop working in a Linear workspace (admins): its projects take no
    /// more tickets from it.
    Disconnect {
        /// The Linear workspace: its name, its address (linear.app/<key>)
        /// or its id.
        organization: String,
    },
    /// The teams fctl's app reaches in a Linear workspace, for projects to
    /// choose (`fctl projects set --tickets linear --linear-team KEY[,KEY…]`):
    /// for the workspace's admins and its projects' maintainers.
    Teams {
        /// The Linear workspace (default: the only one).
        organization: Option<String>,
    },
}

/// On or off, as `fctl workspaces slack set` takes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum OnOff {
    On,
    Off,
}

impl OnOff {
    fn on(self) -> bool {
        self == Self::On
    }
}

/// What transcripts keep of Slack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Keep {
    /// What came from Slack stays in transcripts.
    Keep,
    /// fctl drops what Slack's messages said once a session ends.
    Drop,
}

#[derive(Subcommand)]
pub enum SlackCmd {
    /// The Slack workspaces it works in, with what it lets people and
    /// agents do there (the default).
    #[command(visible_alias = "ls")]
    List,
    /// Install fctl's app in a Slack workspace and connect it (admins).
    /// Opens Slack in your browser.
    Connect {
        /// The Slack workspace to install it in, as when you connect one
        /// again: its name, its address (<name>.slack.com) or its id
        /// (T…). Slack's sign-in then offers it alone.
        #[arg(long)]
        team: Option<String>,
        /// Print the link without opening a browser.
        #[arg(long)]
        no_browser: bool,
    },
    /// Stop working in a Slack workspace (admins): nothing there reaches
    /// the workspace's sessions any more, and once no workspace works there
    /// fctl's app uninstalls itself.
    Disconnect {
        /// The Slack workspace: its name, its address (<name>.slack.com) or
        /// its id (T…).
        team: String,
    },
    /// Change what people and agents may do there (admins).
    #[command(
        after_help = "Examples:\n  fctl workspaces slack set --channels off\n  fctl workspaces slack set --agent-replies off --transcripts drop\n  fctl workspaces slack set --instructions \"Answer in three lines at most.\"\n  fctl workspaces slack instructions > slack.md   # edit it, then:\n  fctl workspaces slack set --instructions-file slack.md\n  fctl workspaces slack set --instructions default   # fctl's guidance (\"\" for none)"
    )]
    Set {
        /// The Slack workspace (default: the only one).
        #[arg(long)]
        team: Option<String>,
        /// Mentions in channels, /fctl and Send to fctl… start sessions.
        #[arg(long, value_enum)]
        channels: Option<OnOff>,
        /// Messages to fctl's app start sessions.
        #[arg(long = "direct-messages", value_enum)]
        direct_messages: Option<OnOff>,
        /// Agents search the readable channels.
        #[arg(long, value_enum)]
        search: Option<OnOff>,
        /// Agents post in their own thread with `fctl slack reply`.
        #[arg(long = "agent-replies", value_enum)]
        agent_replies: Option<OnOff>,
        /// People get their notifications from fctl's app, when they ask.
        #[arg(long, value_enum)]
        notifications: Option<OnOff>,
        /// Projects post their chosen events to a channel.
        #[arg(long = "project-events", value_enum)]
        project_events: Option<OnOff>,
        /// Know people by their verified address in Slack (where the
        /// instance allows it).
        #[arg(long = "match-email", value_enum)]
        match_email: Option<OnOff>,
        /// What sessions' transcripts keep of Slack once they end.
        #[arg(long, value_enum)]
        transcripts: Option<Keep>,
        /// How agents write what they post in Slack (their turns' last
        /// messages and their own replies): "default" for fctl's guidance,
        /// which changes with fctl, or "" for none. Yours take the place of
        /// fctl's, which `fctl workspaces slack instructions` prints for you
        /// to start from.
        #[arg(
            long,
            value_name = "TEXT|default",
            conflicts_with = "instructions_file"
        )]
        instructions: Option<String>,
        /// Read those instructions from a file (`-`: stdin).
        #[arg(long, value_name = "FILE")]
        instructions_file: Option<std::path::PathBuf>,
    },
    /// What agents are told about writing in Slack: the workspace's own
    /// instructions, or fctl's guidance where it has none.
    Instructions {
        #[arg(long)]
        team: Option<String>,
    },
    /// Public channels of the Slack workspace, to map or make readable
    /// (admins).
    Channels {
        /// Only those whose name has these letters.
        query: Option<String>,
        #[arg(long)]
        team: Option<String>,
    },
    /// Mentions of fctl in a channel start sessions in a project (admins):
    /// `none` for no project of its own.
    Map {
        /// The channel: web-team, or its id (a `#` needs quotes in a shell).
        channel: String,
        /// The project (slug or id), or `none`.
        project: String,
        #[arg(long)]
        team: Option<String>,
    },
    /// Agents of projects that read Slack read these public channels
    /// (admins). fctl's app joins them, which shows there.
    Readable {
        /// Channels: incidents, deploys…
        #[arg(required = true)]
        channels: Vec<String>,
        /// Stop agents reading them instead.
        #[arg(long)]
        off: bool,
        #[arg(long)]
        team: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum WorkspacesCmd {
    /// List your workspaces, and the invitations waiting for you.
    List,
    /// Show a workspace.
    Show {
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// What a workspace's sessions' snapshots take now: how many, and
    /// their size, with fctl and in each bucket of its runners' own.
    Snapshots {
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Create a workspace: you are its primary admin.
    #[command(
        after_help = "Examples:\n  fctl workspaces create \"Side project\" --color pink\n  fctl workspaces create Acme --color '#2a9d8f'\n  fctl workspaces create Acme --as ada.lovelace@company.example"
    )]
    Create {
        /// Its name.
        name: String,
        /// Its address in URLs (default: from the name).
        #[arg(long)]
        slug: Option<String>,
        /// Its avatar's color, until you upload an image: yellow, pink,
        /// blue or ink (default: one your other workspaces don't have), or
        /// one of its own as #rrggbb (quoted, as the shell takes # for a
        /// comment: '#ff8800').
        #[arg(long, value_name = "COLOR", value_parser = color)]
        color: Option<Color>,
        /// The address you are a member as, one of yours (default: your
        /// primary one). Its people see it, and your commits in its
        /// projects credit its commit email.
        #[arg(long = "as", value_name = "EMAIL")]
        email: Option<String>,
    },
    /// Change a workspace's name, address, avatar, rules or setup (admins).
    #[command(
        group(ArgGroup::new("change").required(true).multiple(true).args(["name", "slug", "color", "avatar", "base_role", "require_two_factor", "require_google", "skip_invites", "autopilots", "snapshots", "snapshot_days", "claude_oversight", "claude_limit_pauses", "claude_admin_email"])),
        after_help = "Examples:\n  fctl workspaces set --name hyperstructure --avatar logo.png\n  fctl workspaces set --color '#2a9d8f'           # a color of its own\n  fctl workspaces set -w side-project --base-role editor\n  fctl workspaces set --require-two-factor on\n  fctl workspaces set -w acme --require-google acme.com,acme.dev   # members there open it only signed in with Google as such an address\n  fctl workspaces set -w acme --require-google off\n  fctl workspaces set -w side-project --skip-invites on\n  fctl workspaces set -w acme --claude-oversight readiness   # less for its admins\n  fctl workspaces set -w acme --claude-admin-email each      # an email for each, not weekly"
    )]
    Set {
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
        /// Its name.
        #[arg(long)]
        name: Option<String>,
        /// Its address in URLs; links with the old one stop working.
        #[arg(long)]
        slug: Option<String>,
        /// Its avatar's color, when it has no image: yellow, pink, blue or
        /// ink, or one of its own as #rrggbb (quoted: '#ff8800').
        #[arg(long, value_name = "COLOR", value_parser = color)]
        color: Option<Color>,
        /// An image for its avatar (PNG, JPEG, GIF or WebP, square works
        /// best), or `none` for its initial on its color.
        #[arg(long, value_name = "FILE|none")]
        avatar: Option<String>,
        /// The role every member has in every project, on top of their own.
        #[arg(long, value_enum)]
        base_role: Option<Base>,
        /// Members need two-factor sign-in: it is closed to those without.
        /// It stays on while the instance requires it.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        require_two_factor: Option<bool>,
        /// Its members who are in it as an address at these domains
        /// (comma-separated, acme.com,acme.dev) open it only when they
        /// signed in with Google as such an address; members in it as
        /// other addresses sign in as before. `off` stops requiring it.
        /// Sign in with Google as your own address there first.
        #[arg(long, value_name = "DOMAINS|off")]
        require_google: Option<String>,
        /// With --require-google: a passkey alone opens it too.
        #[arg(long, requires = "require_google")]
        google_passkeys: bool,
        /// Leave inviting people out of the app's setup checklist, as in a
        /// workspace for one; `off` asks for it again.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        skip_invites: Option<bool>,
        /// Let its projects have autopilots (experimental), agents that run
        /// a project, or the workspace, on their own; `off` pauses those it
        /// has.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        autopilots: Option<bool>,
        /// Whether its sessions save snapshots as their sandboxes stop
        /// (their conversation and uncommitted work, encrypted), so that a
        /// session resumes on any runner as it was: on by default; `off`
        /// deletes those it kept within the hour.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        snapshots: Option<bool>,
        /// Days a session's snapshot stays after it was saved, 1 to 365
        /// (30 by default).
        #[arg(long, value_name = "DAYS", value_parser = clap::value_parser!(u32).range(1..=365))]
        snapshot_days: Option<u32>,
        /// What its admins see of members' Claude connections, never a
        /// token: `details` (the default, where the instance allows it),
        /// `readiness` (only whether their sessions can run and when their
        /// token runs out) or `off`. Members see what it is in their
        /// settings.
        #[arg(long, value_enum, value_name = "LEVEL")]
        claude_oversight: Option<super::claude_overview::Oversight>,
        /// Whether its admins see how often members' sessions paused on
        /// usage limits in the last 7 and 30 days, where the instance lets
        /// them (on by default).
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        claude_limit_pauses: Option<bool>,
        /// How its admins hear by email, where the instance sends email, of
        /// members' tokens that run out or stop working: `each`, `weekly`
        /// (the default) or `off`.
        #[arg(long, value_enum, value_name = "HOW")]
        claude_admin_email: Option<super::claude_overview::AdminEmail>,
    },
    /// Use this workspace by default.
    Use {
        /// The workspace (slug or id).
        workspace: String,
    },
    /// Put your workspaces in the order you want them, in lists and the
    /// app's sidebar: the ones you name first, the others after them as
    /// they were.
    #[command(
        after_help = "Examples:\n  fctl workspaces order side-project acme   # these two first\n  fctl workspaces order acme                # acme first"
    )]
    Order {
        /// Your workspaces (slugs or ids), in order.
        #[arg(required = true, value_name = "WORKSPACE")]
        workspaces: Vec<String>,
    },
    /// The people in a workspace, and the invitations nobody answered yet;
    /// with --claude, what each member's sessions there run on (admins).
    #[command(
        after_help = "Examples:\n  fctl workspaces members -w acme\n  fctl workspaces members -w acme --claude              # each member's Claude connection\n  fctl workspaces members -w acme --claude --problems   # those whose sessions can't run soon\n  fctl workspaces members -w acme --claude --expiring 7d --json"
    )]
    Members {
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
        /// Each member's Claude connection there, as much as its admins see
        /// (`fctl workspaces set --claude-oversight`): its kind and who set
        /// it, its plan, when Claude last answered it, when its token runs
        /// out and how often their sessions paused on usage limits. Never
        /// the token, its account or its label. For its admins.
        #[arg(long)]
        claude: bool,
        /// Only those whose token runs out within this long: 30d, 2w, 12h.
        #[arg(long, value_name = "DURATION", requires = "claude", value_parser = super::claude_overview::within)]
        expiring: Option<i64>,
        /// Only those whose sessions can't run there (no connection, or one
        /// that stopped working) or whose token runs out within 30 days (or
        /// --expiring).
        #[arg(long, requires = "claude")]
        problems: bool,
    },
    /// Invite someone to a workspace, by an address they sign in with (admins).
    Invite {
        /// An address they sign in with.
        email: String,
        /// Make them an admin.
        #[arg(long)]
        admin: bool,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Take back an invitation (admins).
    Uninvite {
        /// The address the invitation is for.
        email: String,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Make someone an admin or a member (admins).
    Role {
        /// Their address in the workspace, or their user id.
        person: String,
        /// Admins manage the workspace and own all its projects.
        #[arg(value_enum)]
        role: Role,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Remove someone from a workspace (admins). Their sessions there stop.
    Remove {
        /// Their address in the workspace, or their user id.
        person: String,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Hand the primary admin role to another admin (the primary admin).
    Transfer {
        /// Their address in the workspace, or their user id.
        person: String,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Join a workspace you are invited to.
    Join {
        /// The workspace (its slug or name) or the invitation's id.
        workspace: String,
    },
    /// Decline an invitation to a workspace.
    Decline {
        /// The workspace (its slug or name) or the invitation's id.
        workspace: String,
    },
    /// Leave a workspace. Your sessions there stop.
    Leave {
        /// The workspace (slug or id).
        workspace: String,
    },
    /// The runners a workspace's sessions run on.
    Runners {
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Let one of your runners run a workspace's sessions: everyone's, if
    /// you are one of its admins, or only yours. Adding it again changes
    /// whose.
    #[command(
        after_help = "Examples:\n  fctl workspaces add-runner -w side-project              # on the runner: this machine\n  fctl workspaces add-runner studio-mac -w side-project\n  fctl workspaces add-runner studio-mac -w acme --personal   # only your sessions in acme\n  fctl workspaces add-runner rnr_01… -w side-project      # an id from `fctl runners`"
    )]
    AddRunner {
        /// The runner's name or id (default: this machine's, on a runner).
        runner: Option<String>,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
        /// Run only your sessions there. A member's runner always does; an
        /// admin's runs everyone's without it.
        #[arg(long)]
        personal: bool,
    },
    /// Stop a runner from taking a workspace's sessions. The ones running
    /// there stop, and resume on another runner.
    RemoveRunner {
        /// The runner's name or id (default: this machine's, on a runner).
        runner: Option<String>,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// The GitHub accounts a workspace works in.
    Github {
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Which GitHub App review agents post their reviews as on each of a
    /// workspace's GitHub accounts: the instance's review app where it's
    /// installed, else its GitHub App. Admins get links that install it.
    ReviewApp {
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Let a workspace work in a GitHub account the instance's GitHub App
    /// is installed on (admins). Opens a GitHub sign-in in your browser,
    /// which shows what you may connect: every repository of your own
    /// account, or of an organization whose every repository the app
    /// reaches and you are an admin of; otherwise the repositories you are
    /// an admin of. You choose from it on the workspace's GitHub tab,
    /// unless you name the repositories here.
    #[command(
        after_help = "Examples:\n  fctl workspaces connect\n  fctl workspaces connect hyperstructure\n  fctl workspaces connect acme --repo web --repo design"
    )]
    Connect {
        /// The GitHub account (organization or user). Without it, you
        /// choose from every account GitHub shows you the app on.
        account: Option<String>,
        /// Only this repository of it (repeatable), connected once you sign
        /// in. Without it, you choose the repositories after signing in.
        #[arg(long = "repo", value_name = "NAME", requires = "account")]
        repos: Vec<String>,
        /// Print the link without opening a browser.
        #[arg(long)]
        no_browser: bool,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Stop a workspace from working in a GitHub account (admins). Its
    /// sessions get no more tokens for it.
    Disconnect {
        /// The GitHub account (organization or user).
        account: String,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// The Slack workspaces a workspace works in, where people start and
    /// steer agents: connect one (admins), choose what people and agents
    /// may do there, map channels to projects, and make channels readable.
    #[command(
        after_help = "Examples:\n  fctl workspaces slack\n  fctl workspaces slack connect\n  fctl workspaces slack map web-team web\n  fctl workspaces slack readable incidents deploys\n  fctl workspaces slack set --agent-replies off"
    )]
    Slack {
        #[command(subcommand)]
        cmd: Option<SlackCmd>,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long, global = true)]
        workspace: Option<String>,
    },
    /// The Linear workspaces a workspace works in, whose teams its
    /// projects take tickets from: connect one (admins, who sign in to
    /// Linear as one of its admins), disconnect one, or list its teams.
    #[command(
        after_help = "Examples:\n  fctl workspaces linear\n  fctl workspaces linear connect\n  fctl workspaces linear teams\n  fctl workspaces linear disconnect acme"
    )]
    Linear {
        #[command(subcommand)]
        cmd: Option<LinearCmd>,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long, global = true)]
        workspace: Option<String>,
    },
    /// Run your sessions in a workspace only on runners you registered,
    /// not on its other people's, which see a session's Claude token.
    /// Turning it on stops the ones running on others' runners; they
    /// resume on yours.
    #[command(
        after_help = "Examples:\n  fctl workspaces own-runners on -w acme    # only on your runners\n  fctl workspaces own-runners off -w acme   # on any of acme's runners\n  fctl workspaces own-runners -w acme       # which it is"
    )]
    OwnRunners {
        /// on or off. Without it, shows which it is.
        #[arg(value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        on: Option<bool>,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// The Claude connection your sessions in a workspace run on.
    Claude {
        /// One of your connections, by its id or name in `fctl claude
        /// status` (an account or a label), `on-runners` for the token you
        /// keep on your runners, or `default` for your default one.
        /// Without it, shows the one in use.
        credential: Option<String>,
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// What happened in a workspace (admins).
    Audit {
        /// The workspace (slug or id); default from `fctl workspaces use`,
        /// else your only one.
        #[arg(short, long)]
        workspace: Option<String>,
        /// Entries before this time (milliseconds), for the page after
        /// one's `next_before`.
        #[arg(long, value_name = "MS")]
        before: Option<i64>,
    },
    /// Delete a workspace with its projects, sessions and transcripts (its
    /// primary admin). This cannot be undone.
    Delete {
        /// The workspace (slug or id).
        workspace: String,
        /// The workspace's name, to confirm without being asked (for scripts).
        #[arg(long, value_name = "NAME")]
        confirm: Option<String>,
    },
}

/// What someone who is in no workspace can do: create one, where the
/// instance lets them (`WorkspaceList::can_create`), or ask its admins
/// for one.
pub fn no_workspace(can_create: bool) -> &'static str {
    if can_create {
        "Create one with `fctl workspaces create <name>`."
    } else {
        "This instance's admins create workspaces: ask one to add you to one."
    }
}

/// The workspace a command is about: the one named, the default one, or
/// your only one.
pub async fn resolve(api: &Api, named: Option<String>) -> Result<Workspace> {
    if let Some(w) = named.or_else(|| config::CliConfig::load().workspace) {
        return Ok(api.workspace(&w).await?);
    }
    let list = api.workspaces().await?;
    match list.workspaces.as_slice() {
        [only] => Ok(only.clone()),
        [] => bail!(
            "You aren't in a workspace yet. {} Or join one you are invited to (`fctl workspaces join`).",
            no_workspace(list.can_create)
        ),
        more => bail!(
            "Which workspace? Pass --workspace, or set a default with `fctl workspaces use <workspace>`. Yours: {}",
            more.iter()
                .map(|w| w.slug.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Someone in a workspace, by their address there or their user id.
async fn person(api: &Api, workspace: &Workspace, who: &str) -> Result<WorkspaceMember> {
    let members = api.workspace_members(workspace.id.as_str()).await?.members;
    members
        .into_iter()
        .find(|m| m.user.id.as_str() == who || m.email.eq_ignore_ascii_case(who))
        .with_context(|| {
            format!(
                "Nobody in {} is {who}. `fctl workspaces members -w {}` lists them.",
                workspace.name, workspace.slug
            )
        })
}

/// The runner named (its name or id), else this machine's.
async fn runner_or_this(api: &Api, which: Option<&str>) -> Result<Runner> {
    match which {
        Some(which) => super::admin::find_runner(api, which).await,
        None => super::host::this_runner(api).await,
    }
}

/// "primary admin", "admin", "member".
pub fn role(r: WorkspaceRole) -> &'static str {
    match r {
        WorkspaceRole::Owner => "primary admin",
        WorkspaceRole::Admin => "admin",
        WorkspaceRole::Member => "member",
    }
}

fn base(b: BaseRole) -> &'static str {
    match b {
        BaseRole::None => "see the projects they are members of",
        BaseRole::Viewer => "see every project's sessions",
        BaseRole::Editor => "start sessions in every project",
        BaseRole::Maintainer => "start sessions in and manage every project",
    }
}

/// Whether a workspace's sessions save snapshots, and what those it keeps
/// take, where.
fn print_snapshots(w: &Workspace, s: &fctl_proto::api::WorkspaceSnapshots) {
    let days = w
        .snapshot_days
        .unwrap_or(fctl_domain::snapshots::DEFAULT_DAYS);
    if !s.instance {
        println!(
            "{}",
            style::amber(
                "The instance keeps no snapshots: its admins turned them off. A session resumes on another runner without its conversation or uncommitted work."
            )
        );
        return;
    }
    if !w.snapshots {
        println!(
            "Session snapshots in {}: off. A session resumes on another runner without its conversation or uncommitted work.",
            w.name
        );
        return;
    }
    println!(
        "Session snapshots in {}: on, each kept {} after it was saved",
        w.name,
        style::count(days, "day", "days")
    );
    let size = fctl_domain::snapshots::size_words;
    let mut lines = vec![(format!("{} with fctl", s.kept.count), size(s.kept.bytes))];
    for b in &s.buckets {
        lines.push((format!("{} in {}", b.count, b.bucket), size(b.bytes)));
    }
    let width = lines.iter().map(|(l, _)| l.len()).max().unwrap_or(0);
    for (what, bytes) in lines {
        println!("  {what:<width$}  {}", style::dim(&bytes));
    }
}

fn print_workspace(w: &Workspace) {
    let mark = if w.blocked {
        style::amber("closed until you set up two-factor sign-in")
    } else {
        style::dim(role(w.role))
    };
    println!("{:<24} {:<28} {}", style::bold(&w.slug), w.name, mark);
}

/// The service accounts of `w` that wait for your answer, with how to give
/// it: they start sessions for you only once you allow them.
fn print_asks(w: &Workspace) {
    for a in w
        .service_accounts
        .iter()
        .filter(|a| a.consent && a.answer.is_none())
    {
        println!(
            "{} {} asks to start agents for you in {}, on your Claude subscription: {}",
            style::blue("?"),
            style::bold(&style::terminal_safe(&a.name)),
            w.name,
            style::dim(&format!(
                "fctl service-accounts allow \"{}\" -w {} (or deny)",
                style::terminal_safe(&a.name),
                w.slug
            ))
        );
    }
}

fn print_invitation(i: &WorkspaceInvitation) {
    let from = i
        .invited_by
        .as_ref()
        .map(|u| format!(" by {}", u.name))
        .unwrap_or_default();
    let mut line = format!(
        "{:<24} {:<28} {}",
        style::bold(&i.workspace.slug),
        i.workspace.name,
        style::accent(&format!("invited as {}{from}", i.email))
    );
    if i.needs_two_factor {
        line.push_str(&format!(
            "  {}",
            style::amber("set up two-factor sign-in to join")
        ));
    }
    println!("{line}");
    // What joining means, said before: programs of its own that start
    // sessions for its people who allow them.
    if !i.service_accounts.is_empty() {
        let names: Vec<&str> = i.service_accounts.iter().map(|s| s.name.as_str()).collect();
        println!(
            "  {}",
            style::dim(&format!(
                "Its service accounts ({}) start agents for its people who allow them, on their Claude subscription: fctl asks you once you join.",
                style::terminal_safe(&names.join(", "))
            ))
        );
    }
}

fn confirm_name(name: &str) -> Result<()> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        bail!("Pass --confirm \"{name}\" to delete it without being asked");
    }
    print!("Type the workspace's name ({name}) to delete it: ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    stdin.lock().read_line(&mut line)?;
    if line.trim() != name {
        bail!("Not deleted: the name didn't match");
    }
    Ok(())
}

pub async fn run(server: Option<&str>, cmd: WorkspacesCmd, json: bool) -> Result<()> {
    let api = config::api(server)?;
    match cmd {
        WorkspacesCmd::List => {
            let list = api.workspaces().await?;
            if json {
                return style::print_json(&list);
            }
            if list.workspaces.is_empty() && list.invitations.is_empty() {
                println!(
                    "You aren't in a workspace yet. {}",
                    no_workspace(list.can_create)
                );
            }
            for w in &list.workspaces {
                print_workspace(w);
            }
            for w in &list.workspaces {
                print_asks(w);
            }
            if !list.invitations.is_empty() {
                println!();
                for i in &list.invitations {
                    print_invitation(i);
                }
                println!(
                    "{}",
                    style::dim("Join one with `fctl workspaces join <workspace>`.")
                );
            }
        }
        WorkspacesCmd::Snapshots { workspace } => {
            let w = resolve(&api, workspace).await?;
            let s = api.workspace_snapshots(w.id.as_str()).await?;
            if json {
                return style::print_json(&s);
            }
            print_snapshots(&w, &s);
        }
        WorkspacesCmd::Show { workspace } => {
            let w = resolve(&api, workspace).await?;
            if json {
                return style::print_json(&w);
            }
            println!(
                "{} {}",
                style::bold(&w.name),
                style::dim(&format!("({})", w.slug))
            );
            println!("you:      {}, as {}", role(w.role), w.email);
            if let Some(p) = &w.primary {
                println!("primary:  {}", p.name);
            }
            println!(
                "color:    {}{}",
                color_text(&w),
                if w.avatar_url.is_some() {
                    style::dim(" — its image shows instead")
                } else {
                    String::new()
                }
            );
            println!("members:  {} — they {}", w.members, base(w.base_role));
            println!("projects: {}", w.projects);
            println!(
                "runners:  {} ({} online){}",
                w.runners,
                w.runners_online,
                if w.own_runners {
                    style::dim(" — your sessions run only on yours")
                } else {
                    String::new()
                }
            );
            println!(
                "github:   {}",
                if w.github.is_empty() {
                    "—".to_owned()
                } else {
                    w.github.join(", ")
                }
            );
            println!(
                "sign-in:  {}",
                match &w.sign_in {
                    Some(r) => format!(
                        "members in it as an address at {} sign in with Google as one{}",
                        fctl_domain::sign_in::domains_words(&r.domains),
                        if r.passkeys { ", or a passkey" } else { "" }
                    ),
                    None => "as the instance lets each member".to_owned(),
                }
            );
            if w.sign_in_blocked {
                println!(
                    "          {}",
                    style::amber(&format!(
                        "closed to you: you're in it as {}, and signed in another way. Sign in again with Google as that address (fctl login, then continue with Google).",
                        w.email
                    ))
                );
            }
            println!(
                "2fa:      {}",
                if w.instance_requires_two_factor {
                    "required of members, as the instance requires it"
                } else if w.require_two_factor {
                    "required of members"
                } else {
                    "up to each member"
                }
            );
            // Control planes before snapshots say no days.
            if let Some(days) = w.snapshot_days {
                println!(
                    "snapshot: {}",
                    if w.snapshots {
                        format!(
                            "each session's, kept {} after it stops, so that it resumes on any runner as it was",
                            style::count(days, "day", "days")
                        )
                    } else {
                        "none: a session resumes on another runner without its conversation or uncommitted work".to_owned()
                    }
                );
            }
            // Control planes before it say nothing of it.
            if let Some(c) = &w.claude_oversight {
                println!("claude:   {}", super::claude_overview::settings_line(c));
            }
            if w.blocked && !w.sign_in_blocked {
                println!(
                    "{}",
                    style::amber(
                        "It requires two-factor sign-in, which you haven't set up: run `fctl account two-factor enable`."
                    )
                );
            }
            println!("{}", style::dim(&format!("{}/w/{}", api.base(), w.slug)));
        }
        WorkspacesCmd::Create {
            name,
            slug,
            color,
            email,
        } => {
            let (color, hex) = color.as_ref().map(Color::request).unzip();
            let w = api
                .create_workspace(&CreateWorkspaceRequest {
                    name,
                    slug,
                    color,
                    hex: hex.flatten(),
                    email,
                })
                .await?;
            if json {
                return style::print_json(&w);
            }
            println!(
                "{} Created {} {}",
                style::accent("✓"),
                style::bold(&w.slug),
                style::dim(&format!("{}/w/{}", api.base(), w.slug))
            );
            println!(
                "{}",
                style::dim(
                    "Next: invite people (fctl workspaces invite), add a runner (fctl host install --workspace), connect GitHub (fctl workspaces connect)."
                )
            );
        }
        WorkspacesCmd::Set {
            workspace,
            name,
            slug,
            color,
            avatar,
            base_role,
            require_two_factor,
            skip_invites,
            autopilots,
            snapshots,
            snapshot_days,
            claude_oversight,
            claude_limit_pauses,
            claude_admin_email,
            require_google,
            google_passkeys,
        } => {
            let w = resolve(&api, workspace).await?;
            let mut out = w.clone();
            let sign_in = require_google
                .as_deref()
                .map(|d| google_rule(d, google_passkeys))
                .transpose()?;
            if name.is_some()
                || slug.is_some()
                || color.is_some()
                || base_role.is_some()
                || require_two_factor.is_some()
                || sign_in.is_some()
                || skip_invites.is_some()
                || autopilots.is_some()
                || snapshots.is_some()
                || snapshot_days.is_some()
                || claude_oversight.is_some()
                || claude_limit_pauses.is_some()
                || claude_admin_email.is_some()
            {
                let (color, hex) = color.as_ref().map(Color::request).unzip();
                out = api
                    .update_workspace(
                        w.id.as_str(),
                        &UpdateWorkspaceRequest {
                            name,
                            slug,
                            color,
                            hex: hex.flatten(),
                            base_role: base_role.map(Into::into),
                            require_two_factor,
                            skip_invites,
                            autopilots,
                            snapshots,
                            snapshot_days,
                            claude_oversight: claude_oversight.map(Into::into),
                            claude_limit_pauses,
                            claude_admin_email: claude_admin_email.map(Into::into),
                            sign_in,
                        },
                    )
                    .await?;
            }
            if let Some(a) = avatar {
                out = if a.eq_ignore_ascii_case("none") {
                    api.remove_workspace_avatar(w.id.as_str()).await?
                } else {
                    let bytes = std::fs::read(&a).with_context(|| format!("reading {a}"))?;
                    api.set_workspace_avatar(w.id.as_str(), bytes).await?
                };
            }
            if json {
                return style::print_json(&out);
            }
            println!("{} Saved {}", style::accent("✓"), style::bold(&out.slug));
            if (claude_oversight.is_some()
                || claude_limit_pauses.is_some()
                || claude_admin_email.is_some())
                && let Some(c) = &out.claude_oversight
            {
                println!(
                    "  {}",
                    style::dim(&format!(
                        "Claude: {}",
                        super::claude_overview::settings_line(c)
                    ))
                );
            }
        }
        WorkspacesCmd::Order { workspaces } => {
            let list = api.order_workspaces(&workspaces).await?;
            if json {
                return style::print_json(&list);
            }
            for w in &list.workspaces {
                print_workspace(w);
            }
        }
        WorkspacesCmd::Use { workspace } => {
            let w = api.workspace(&workspace).await?;
            let mut cfg = config::CliConfig::load();
            cfg.workspace = Some(w.slug.clone());
            cfg.save()?;
            if json {
                return style::print_json(&w);
            }
            println!(
                "{} Using {} by default",
                style::accent("✓"),
                style::bold(&w.slug)
            );
        }
        WorkspacesCmd::Members {
            workspace,
            claude: true,
            expiring,
            problems,
        } => {
            let w = resolve(&api, workspace).await?;
            if !w.role.is_admin() {
                bail!(
                    "Only {}'s admins see its members' Claude connections. Your own: `fctl claude status`.",
                    w.name
                );
            }
            let overview = api
                .workspace_claude(w.id.as_str())
                .await
                .map_err(|e| super::claude_overview::refused(e, "workspace"))?;
            let filter = super::claude_overview::Filter { expiring, problems };
            let now = style::now_ms();
            let overview = filter.apply(overview, now);
            if json {
                return style::print_json(&overview);
            }
            for line in super::claude_overview::lines(
                &overview,
                super::claude_overview::Place {
                    workspace: Some(&w.name),
                    slug: Some(&w.slug),
                },
                filter,
                now,
            ) {
                println!("{line}");
            }
        }
        WorkspacesCmd::Members { workspace, .. } => {
            let w = resolve(&api, workspace).await?;
            let list = api.workspace_members(w.id.as_str()).await?;
            if json {
                return style::print_json(&list);
            }
            for m in &list.members {
                println!(
                    "{:<28} {:<36} {:<14} {}",
                    style::bold(&m.user.name),
                    m.email,
                    role(m.role),
                    match m.two_factor {
                        Some(true) => style::accent("2fa"),
                        Some(false) => style::dim("no 2fa"),
                        None => String::new(),
                    }
                );
            }
            for i in &list.invitations {
                println!(
                    "{:<28} {:<36} {:<14} {}",
                    style::dim("invited"),
                    i.email,
                    role(i.role),
                    style::dim(&format!("until {}", style::until(i.expires_at)))
                );
            }
        }
        WorkspacesCmd::Invite {
            email,
            admin,
            workspace,
        } => {
            let w = resolve(&api, workspace).await?;
            let inv = api
                .invite_to_workspace(
                    w.id.as_str(),
                    &InviteToWorkspaceRequest {
                        email,
                        role: admin.then_some(WorkspaceRole::Admin),
                    },
                )
                .await?;
            if json {
                return style::print_json(&inv);
            }
            println!(
                "{} Invited {} to {}{}",
                style::accent("✓"),
                inv.email,
                style::bold(&w.name),
                if inv.emailed == Some(true) {
                    " (emailed)"
                } else {
                    ""
                }
            );
            println!(
                "{}",
                style::dim(
                    "They join it in the app, or with `fctl workspaces join`, once they can sign in to this instance."
                )
            );
        }
        WorkspacesCmd::Uninvite { email, workspace } => {
            let w = resolve(&api, workspace).await?;
            let list = api.workspace_members(w.id.as_str()).await?;
            let inv = list
                .invitations
                .iter()
                .find(|i| i.email.eq_ignore_ascii_case(&email) || i.id.as_str() == email)
                .with_context(|| format!("No invitation to {} is for {email}", w.name))?;
            let out = api
                .revoke_workspace_invitation(w.id.as_str(), inv.id.as_str())
                .await?;
            if json {
                return style::print_json(&out);
            }
            println!(
                "{} Took back the invitation for {}",
                style::accent("✓"),
                inv.email
            );
        }
        WorkspacesCmd::Role {
            person: who,
            role: r,
            workspace,
        } => {
            let w = resolve(&api, workspace).await?;
            let m = person(&api, &w, &who).await?;
            let to = match r {
                Role::Admin => WorkspaceRole::Admin,
                Role::Member => WorkspaceRole::Member,
            };
            let out = api
                .set_workspace_role(w.id.as_str(), m.user.id.as_str(), to)
                .await?;
            if json {
                return style::print_json(&out);
            }
            println!(
                "{} {} is {} of {}",
                style::accent("✓"),
                m.user.name,
                if to == WorkspaceRole::Admin {
                    "an admin"
                } else {
                    "a member"
                },
                w.name
            );
        }
        WorkspacesCmd::Remove {
            person: who,
            workspace,
        } => {
            let w = resolve(&api, workspace).await?;
            let m = person(&api, &w, &who).await?;
            let out = api
                .remove_workspace_member(w.id.as_str(), m.user.id.as_str())
                .await?;
            if json {
                return style::print_json(&out);
            }
            println!(
                "{} Removed {} from {}",
                style::accent("✓"),
                m.user.name,
                w.name
            );
        }
        WorkspacesCmd::Transfer {
            person: who,
            workspace,
        } => {
            let w = resolve(&api, workspace).await?;
            let m = person(&api, &w, &who).await?;
            let out = api
                .transfer_workspace(w.id.as_str(), m.user.id.as_str())
                .await?;
            if json {
                return style::print_json(&out);
            }
            println!(
                "{} {} is the primary admin of {}; you stay an admin",
                style::accent("✓"),
                m.user.name,
                w.name
            );
        }
        WorkspacesCmd::Join { workspace } => {
            let inv = invitation(&api, &workspace).await?;
            let w = api.accept_invitation(inv.id.as_str()).await?;
            if json {
                return style::print_json(&w);
            }
            println!(
                "{} Joined {} as {}",
                style::accent("✓"),
                style::bold(&w.name),
                w.email
            );
            print_asks(&w);
        }
        WorkspacesCmd::Decline { workspace } => {
            let inv = invitation(&api, &workspace).await?;
            let out = api.decline_invitation(inv.id.as_str()).await?;
            if json {
                return style::print_json(&out);
            }
            println!(
                "{} Declined the invitation to {}",
                style::accent("✓"),
                inv.workspace.name
            );
        }
        WorkspacesCmd::Leave { workspace } => {
            let w = api.workspace(&workspace).await?;
            let me = api.me().await?;
            let out = api
                .remove_workspace_member(w.id.as_str(), me.user.id.as_str())
                .await?;
            if json {
                return style::print_json(&out);
            }
            println!("{} Left {}", style::accent("✓"), w.name);
        }
        WorkspacesCmd::Runners { workspace } => {
            let w = resolve(&api, workspace).await?;
            let list = api.workspace_runners(w.id.as_str()).await?;
            if json {
                return style::print_json(&list);
            }
            if list.runners.is_empty() {
                println!(
                    "{} has no runners yet. Add one of yours with `fctl workspaces add-runner -w {}` on it, or register a machine with `fctl host install --workspace {}`.",
                    w.name, w.slug, w.slug
                );
            }
            for r in &list.runners {
                let about: Vec<String> = r
                    .created_by
                    .as_ref()
                    .map(|u| {
                        if r.personal.contains(&w.id) {
                            format!("{}'s, only their sessions", u.name)
                        } else {
                            format!("{}'s", u.name)
                        }
                    })
                    .into_iter()
                    .chain([r.id.to_string()])
                    .collect();
                println!(
                    "{:<24} {:<8} {}/{} sessions  {}",
                    style::bold(&r.name),
                    style::runner_status(r),
                    r.active_sessions,
                    r.capacity,
                    style::dim(&about.join(" · "))
                );
            }
        }
        WorkspacesCmd::AddRunner {
            runner,
            workspace,
            personal,
        } => {
            let w = resolve(&api, workspace).await?;
            let r = runner_or_this(&api, runner.as_deref()).await?;
            let list = api
                .add_workspace_runner(w.id.as_str(), r.id.as_str(), personal.then_some(true))
                .await?;
            if json {
                return style::print_json(&list);
            }
            let only_yours = list
                .runners
                .iter()
                .any(|x| x.id == r.id && x.personal.contains(&w.id));
            if only_yours {
                println!(
                    "{} {} runs your sessions in {}, and nobody else's",
                    style::accent("✓"),
                    style::bold(&r.name),
                    w.name
                );
            } else {
                println!(
                    "{} {} runs {}'s sessions too",
                    style::accent("✓"),
                    style::bold(&r.name),
                    w.name
                );
            }
        }
        WorkspacesCmd::RemoveRunner { runner, workspace } => {
            let w = resolve(&api, workspace).await?;
            let r = runner_or_this(&api, runner.as_deref()).await?;
            let list = api
                .remove_workspace_runner(w.id.as_str(), r.id.as_str())
                .await?;
            if json {
                return style::print_json(&list);
            }
            println!(
                "{} {} takes no more of {}'s sessions",
                style::accent("✓"),
                style::bold(&r.name),
                w.name
            );
        }
        WorkspacesCmd::Github { workspace } => {
            let w = resolve(&api, workspace).await?;
            let g = api.workspace_github(w.id.as_str()).await?;
            if json {
                return style::print_json(&g);
            }
            if !g.configured {
                println!("This instance has no GitHub App.");
                return Ok(());
            }
            if g.connections.is_empty() {
                println!(
                    "{} works in no GitHub account yet. Connect one with `fctl workspaces connect`.",
                    w.name
                );
            }
            for c in &g.connections {
                let repos = c
                    .repos
                    .as_ref()
                    .map(|r| r.join(", "))
                    .unwrap_or_else(|| "every repository".into());
                let state = match (c.status, &c.github_user) {
                    (GithubConnectionStatus::Requested, _) => style::amber("not connected"),
                    (GithubConnectionStatus::Active, Some(login)) => {
                        format!(
                            "{} {}",
                            style::accent("connected"),
                            style::dim(&format!("as @{login}"))
                        )
                    }
                    (GithubConnectionStatus::Active, None) => style::accent("connected"),
                };
                println!(
                    "{:<24} {:<34} {}",
                    style::bold(&c.account),
                    style::dim(&repos),
                    state
                );
            }
            for o in &g.offers {
                let repos = if o.all {
                    "every repository, or some of them".to_owned()
                } else {
                    o.repos.join(", ")
                };
                println!(
                    "{:<24} {:<34} {}",
                    style::bold(&o.account),
                    style::dim(&repos),
                    style::amber("waiting for you to choose, on its GitHub tab")
                );
            }
            // Which app posts the reviews, where the instance has a review app.
            if !g.connections.is_empty()
                && let Ok(r) = api.workspace_review_app(w.id.as_str()).await
                && let Some(line) = reviews_post_as(&r)
            {
                println!("{}", style::dim(&style::terminal_safe(&line)));
            }
            if let Some(url) = &g.install_url {
                println!(
                    "{}",
                    style::dim(&format!(
                        "Install the {} app on another account, or give it more repositories: {url}",
                        g.app_slug.as_deref().unwrap_or("GitHub")
                    ))
                );
            } else if g.configured && !g.can_connect {
                println!(
                    "{}",
                    style::dim(
                        "Connecting accounts takes signing in to GitHub, which this instance isn't set up for: its admins add the GitHub App's client secret."
                    )
                );
            }
        }
        WorkspacesCmd::ReviewApp { workspace } => {
            let w = resolve(&api, workspace).await?;
            let r = api.workspace_review_app(w.id.as_str()).await?;
            if json {
                return style::print_json(&r);
            }
            let github_app = r
                .github_app
                .as_ref()
                .map_or("the GitHub App", |a| a.slug.as_str());
            let Some(app) = r.app.as_ref().filter(|_| r.configured) else {
                println!(
                    "This instance has no review app: review agents post their reviews as {github_app}, which its agents act as on GitHub."
                );
                return Ok(());
            };
            let app = app.slug.as_str();
            println!(
                "Review agents post their reviews as {} where it's installed, apart from what agents write as {github_app}; elsewhere as {github_app}.",
                style::bold(app)
            );
            if let Some(problem) = &r.problem {
                println!("{}", style::amber(&style::terminal_safe(problem)));
            }
            if r.accounts.is_empty() {
                println!(
                    "{} works in no GitHub account yet. Connect one with `fctl workspaces connect`.",
                    w.name
                );
                return Ok(());
            }
            println!();
            for a in &r.accounts {
                let (posts, state) = review_app_state(a, app, github_app, r.problem.is_some());
                println!("{:<24} {:<14} {}", style::bold(&a.account), posts, state);
            }
            for a in &r.accounts {
                let Some(url) = a.install_url.as_deref() else {
                    continue;
                };
                let what = match a.state {
                    ReviewAppState::NotInstalled => format!("Install {app} on {}", a.account),
                    ReviewAppState::Partly => {
                        format!("Give {app} the rest of {}'s repositories", a.account)
                    }
                    ReviewAppState::Installed | ReviewAppState::Unknown => continue,
                };
                println!();
                println!("{what}, in a browser where you're signed in to fctl:");
                println!("  {}", style::terminal_safe(url));
            }
        }
        WorkspacesCmd::Connect {
            account,
            repos,
            no_browser,
            workspace,
        } => {
            let w = resolve(&api, workspace).await?;
            let named = !repos.is_empty();
            let link = api
                .connect_github(
                    w.id.as_str(),
                    &ConnectGithubRequest {
                        account: account.clone(),
                        repos: named.then_some(repos),
                    },
                )
                .await?;
            if json {
                return style::print_json(&link);
            }
            let what = match &account {
                Some(a) => style::bold(a),
                None => "GitHub accounts".to_owned(),
            };
            println!(
                "Connect {what} to {} by signing in to GitHub, in a browser where you're signed in to fctl. The link works for 10 minutes:",
                style::bold(&w.name)
            );
            println!();
            println!("  {}", style::terminal_safe(&link.url));
            println!();
            // The link goes through the server, which sends the browser on
            // to GitHub: one to another site isn't opened.
            if !no_browser
                && fctl_client::http::same_site(api.base(), &link.url)
                && crate::cmd::auth::open_browser(&link.url)
            {
                println!("{}", style::dim("Opened it in your browser."));
            }
            println!(
                "{}",
                style::dim(if named {
                    "GitHub shows fctl what you may connect, and the browser comes back to the workspace. `fctl workspaces github` shows what it works in."
                } else {
                    "GitHub shows fctl what you may connect, and the browser comes back to the workspace, where you choose the repositories. `fctl workspaces github` shows what it works in."
                })
            );
        }
        WorkspacesCmd::Disconnect { account, workspace } => {
            let w = resolve(&api, workspace).await?;
            let g = api.disconnect_github(w.id.as_str(), &account).await?;
            if json {
                return style::print_json(&g);
            }
            println!(
                "{} {} no longer works in {account}",
                style::accent("✓"),
                w.name
            );
        }
        WorkspacesCmd::Slack { cmd, workspace } => {
            let w = resolve(&api, workspace).await?;
            slack(&api, &w, cmd.unwrap_or(SlackCmd::List), json).await?;
        }
        WorkspacesCmd::Linear { cmd, workspace } => {
            let w = resolve(&api, workspace).await?;
            linear(&api, &w, cmd.unwrap_or(LinearCmd::List), json).await?;
        }
        WorkspacesCmd::OwnRunners { on, workspace } => {
            let w = resolve(&api, workspace).await?;
            let w = match on {
                Some(on) => {
                    api.update_membership(
                        w.id.as_str(),
                        &UpdateMembershipRequest {
                            own_runners: Some(on),
                            ..Default::default()
                        },
                    )
                    .await?
                }
                None => w,
            };
            if json {
                return style::print_json(&w);
            }
            if w.own_runners {
                println!(
                    "Your sessions in {} run only on runners you registered",
                    style::bold(&w.name)
                );
                let runners = api.workspace_runners(w.id.as_str()).await?;
                if !runners.runners.iter().any(|r| r.yours) {
                    println!(
                        "{}",
                        style::dim(&format!(
                            "None of yours runs its sessions yet, so they wait. Add one with `fctl workspaces add-runner -w {}` on it, or register a machine with `fctl host install --workspace {}`.",
                            w.slug, w.slug
                        ))
                    );
                }
            } else {
                // The Claude token they run on may keep them on yours anyway.
                let me = super::auth::account(&api).await?;
                let kept = w
                    .claude
                    .as_ref()
                    .and_then(|id| me.claude.iter().find(|c| &c.id == id))
                    .or_else(|| me.claude.iter().find(|c| c.is_default))
                    .is_some_and(|c| c.on_runners);
                if kept {
                    println!(
                        "Your sessions in {} still run only on your runners that keep your Claude token: the connection they run on keeps it there",
                        style::bold(&w.name)
                    );
                } else {
                    println!(
                        "Your sessions in {} run on any of its runners for everyone's sessions, and on yours",
                        style::bold(&w.name)
                    );
                }
            }
        }
        WorkspacesCmd::Claude {
            credential,
            workspace,
        } => {
            let w = resolve(&api, workspace).await?;
            let me = super::auth::account(&api).await?;
            let w = match credential {
                Some(c) => {
                    let claude = if c.eq_ignore_ascii_case("default") {
                        String::new()
                    } else {
                        super::claude::pick_connection(&me.claude, &c, style::now_ms())?
                            .id
                            .to_string()
                    };
                    api.update_membership(
                        w.id.as_str(),
                        &UpdateMembershipRequest {
                            claude: Some(claude),
                            ..Default::default()
                        },
                    )
                    .await?
                }
                None => w,
            };
            if json {
                return style::print_json(&w);
            }
            let used = w
                .claude
                .as_ref()
                .and_then(|id| me.claude.iter().find(|c| &c.id == id))
                .or_else(|| me.claude.iter().find(|c| c.is_default));
            match used {
                Some(c) => {
                    println!(
                        "Your sessions in {} run on {}{}",
                        style::bold(&w.name),
                        if c.on_runners {
                            "the Claude token you keep on your runners".to_owned()
                        } else {
                            c.label
                                .clone()
                                .or_else(|| c.account_email.clone())
                                .unwrap_or_else(|| c.id.to_string())
                        },
                        if w.claude.is_none() {
                            style::dim(" (your default)")
                        } else {
                            String::new()
                        }
                    );
                    if c.on_runners {
                        println!(
                            "{}",
                            style::dim(&format!(
                                "They run only on your runners in {} that keep it.",
                                w.name
                            ))
                        );
                    }
                }
                None => println!("{}", super::claude::NO_CONNECTION),
            }
        }
        WorkspacesCmd::Audit { workspace, before } => {
            let w = resolve(&api, workspace).await?;
            let list = api.workspace_audit(w.id.as_str(), before).await?;
            if json {
                return style::print_json(&list);
            }
            super::admin::print_audit(&list);
        }
        WorkspacesCmd::Delete { workspace, confirm } => {
            let w = api.workspace(&workspace).await?;
            match confirm {
                Some(c) if c == w.name => {}
                Some(_) => bail!(
                    "Not deleted: --confirm must be the workspace's name, {}",
                    w.name
                ),
                None => confirm_name(&w.name)?,
            }
            let out = api.delete_workspace(w.id.as_str(), &w.name).await?;
            if json {
                return style::print_json(&out);
            }
            println!("{} Deleted {}", style::accent("✓"), w.name);
        }
    }
    Ok(())
}

/// An invitation waiting for you, by its workspace or its id.
async fn invitation(api: &Api, which: &str) -> Result<WorkspaceInvitation> {
    let list = api.workspaces().await?;
    list.invitations
        .into_iter()
        .find(|i| {
            i.id.as_str() == which
                || i.workspace.slug.eq_ignore_ascii_case(which)
                || i.workspace.name.eq_ignore_ascii_case(which)
                || i.workspace.id.as_str() == which
        })
        .with_context(|| {
            format!("No invitation to {which} waits for you. `fctl workspaces` lists them.")
        })
}

/// The Slack workspace of `connections` that `named` names (by name,
/// address or id), or the only one.
pub(crate) fn pick_slack<'a>(
    connections: &'a [fctl_proto::slack::SlackConnection],
    named: Option<&str>,
    workspace: &str,
) -> Result<&'a fctl_proto::slack::SlackConnection> {
    match named.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => {
            let n = n.trim_end_matches(".slack.com");
            connections
                .iter()
                .find(|c| {
                    c.team == n
                        || c.name.eq_ignore_ascii_case(n)
                        || c.domain
                            .as_deref()
                            .is_some_and(|d| d.eq_ignore_ascii_case(n))
                })
                .with_context(|| {
                    format!("{workspace} isn't connected to a Slack workspace called {n}")
                })
        }
        None => match connections {
            [only] => Ok(only),
            [] => bail!(
                "{workspace} works in no Slack workspace yet: `fctl workspaces slack connect`"
            ),
            _ => bail!("{workspace} works in several Slack workspaces: name one with --team"),
        },
    }
}

/// A channel's id, from what `named` names: a channel the workspace chose
/// something for, else one of the Slack workspace's public channels.
async fn slack_channel(
    api: &Api,
    w: &Workspace,
    c: &fctl_proto::slack::SlackConnection,
    named: &str,
) -> Result<(String, String)> {
    let name = named.trim().trim_start_matches('#');
    if let Some(ch) = c
        .channels
        .iter()
        .find(|ch| ch.id == name || ch.name.eq_ignore_ascii_case(name))
    {
        return Ok((ch.id.clone(), ch.name.clone()));
    }
    let list = api
        .slack_channels(w.id.as_str(), &c.team, Some(name), None)
        .await?;
    list.channels
        .iter()
        .find(|ch| ch.id == name || ch.name.eq_ignore_ascii_case(name))
        .map(|ch| (ch.id.clone(), ch.name.clone()))
        .with_context(|| {
            format!("{} has no public channel #{name}: a private one's members invite fctl's app, and mention it there", c.name)
        })
}

/// `--instructions`: `None` for fctl's guidance (`default`); an empty text
/// for none.
fn own_instructions(arg: &str) -> Option<String> {
    (!arg.trim().eq_ignore_ascii_case("default")).then(|| arg.trim().to_owned())
}

/// How agents write in Slack, in words: as fctl suggests, as the
/// workspace's admins ask (their first line), or as nobody says.
fn writing_words(instructions: &Option<String>, workspace: &str) -> String {
    match instructions.as_deref().map(str::trim) {
        None => "Agents write in Slack as fctl suggests: short replies that lead with the answer (`fctl workspaces slack instructions`)".into(),
        Some("") => "Agents are told nothing about writing in Slack".into(),
        Some(own) => {
            let lines: Vec<&str> = own.lines().filter(|l| !l.trim().is_empty()).collect();
            let more = match lines.len() {
                0 | 1 => String::new(),
                2 => " (and 1 more line)".into(),
                n => format!(" (and {} more lines)", n - 1),
            };
            format!(
                "Agents write in Slack as {workspace}'s admins ask: {}{more}",
                lines.first().map_or("", |l| l.trim())
            )
        }
    }
}

async fn slack(api: &Api, w: &Workspace, cmd: SlackCmd, json: bool) -> Result<()> {
    let on = |b: bool| {
        if b {
            style::accent("on")
        } else {
            style::dim("off")
        }
    };
    match cmd {
        SlackCmd::List => {
            let l = api.workspace_slack(w.id.as_str()).await?;
            if json {
                return style::print_json(&l);
            }
            if !l.configured {
                println!(
                    "This instance has no Slack app: its admins create one (`fctl admin slack` gives its manifest)."
                );
                return Ok(());
            }
            if l.connections.is_empty() {
                println!(
                    "{} works in no Slack workspace yet. Connect one with `fctl workspaces slack connect`.",
                    w.name
                );
            }
            for c in &l.connections {
                let state = match c.status {
                    fctl_proto::slack::SlackStatus::Active => style::accent("connected"),
                    fctl_proto::slack::SlackStatus::Revoked => {
                        style::amber("access revoked: connect it again")
                    }
                };
                println!(
                    "{:<24} {:<28} {}",
                    style::bold(&style::terminal_safe(&c.name)),
                    style::dim(&style::terminal_safe(
                        &c.domain
                            .as_deref()
                            .map(|d| format!("{d}.slack.com"))
                            .unwrap_or_else(|| c.team.clone())
                    )),
                    state
                );
                println!("  {}", style::terminal_safe(&c.reach));
                let st = &c.settings;
                println!(
                    "  Channels {} · Messages {} · Search {} · Agent replies {} · Notifications {} · Project events {} · Match by address {} · Transcripts {}",
                    on(st.channels),
                    on(st.direct_messages),
                    on(st.search),
                    on(st.agent_replies),
                    on(st.notifications),
                    on(st.project_events),
                    on(st.match_email),
                    match st.transcripts {
                        fctl_proto::slack::SlackTranscripts::Keep => style::dim("keep"),
                        fctl_proto::slack::SlackTranscripts::Drop =>
                            style::accent("drop when sessions end"),
                    }
                );
                println!(
                    "  {}",
                    style::terminal_safe(&writing_words(&st.instructions, &w.name))
                );
                for ch in &c.channels {
                    let mut what = Vec::new();
                    if let Some(p) = &ch.project {
                        what.push(format!("mentions start sessions in {}", p.slug));
                    }
                    if ch.readable {
                        what.push("readable".to_owned());
                    }
                    println!(
                        "  {} {}",
                        style::dim("→"),
                        style::terminal_safe(&format!("#{}: {}", ch.name, what.join(", ")))
                    );
                }
                println!(
                    "  {}",
                    style::dim(&format!(
                        "{} {} linked their Slack account",
                        c.linked,
                        if c.linked == 1 { "member" } else { "members" }
                    ))
                );
            }
            if l.configured && !l.events {
                println!(
                    "{}",
                    style::dim(
                        "This instance takes no Slack events yet, so nothing in Slack reaches fctl: its admins set SLACK_SIGNING_SECRET, or SLACK_APP_TOKEN for Socket Mode."
                    )
                );
            }
        }
        SlackCmd::Connect { team, no_browser } => {
            let team = match team {
                Some(t) if fctl_domain::slack::is_id(&t) && t.starts_with('T') => Some(t),
                Some(t) => {
                    let l = api.workspace_slack(w.id.as_str()).await?;
                    Some(pick_slack(&l.connections, Some(&t), &w.name)?.team.clone())
                }
                None => None,
            };
            let link = api.connect_slack(w.id.as_str(), team.as_deref()).await?;
            if json {
                return style::print_json(&link);
            }
            println!(
                "Install fctl's app in a Slack workspace and connect it to {}, in a browser where you're signed in to fctl. The link works for 10 minutes:",
                style::bold(&w.name)
            );
            println!();
            println!("  {}", style::terminal_safe(&link.url));
            println!();
            if !no_browser
                && fctl_client::http::same_site(api.base(), &link.url)
                && crate::cmd::auth::open_browser(&link.url)
            {
                println!("{}", style::dim("Opened it in your browser."));
            }
        }
        SlackCmd::Disconnect { team } => {
            let l = api.workspace_slack(w.id.as_str()).await?;
            let c = pick_slack(&l.connections, Some(&team), &w.name)?;
            let l = api.disconnect_slack(w.id.as_str(), &c.team).await?;
            if json {
                return style::print_json(&l);
            }
            println!(
                "{} {} no longer works in {} on Slack",
                style::accent("✓"),
                w.name,
                style::terminal_safe(&c.name)
            );
        }
        SlackCmd::Set {
            team,
            channels,
            direct_messages,
            search,
            agent_replies,
            notifications,
            project_events,
            match_email,
            transcripts,
            instructions,
            instructions_file,
        } => {
            let instructions = match &instructions_file {
                Some(path) => Some(super::projects::read_text(path)?),
                None => instructions,
            };
            let l = api.workspace_slack(w.id.as_str()).await?;
            let c = pick_slack(&l.connections, team.as_deref(), &w.name)?;
            let req = fctl_proto::slack::UpdateSlackRequest {
                channels: channels.map(OnOff::on),
                direct_messages: direct_messages.map(OnOff::on),
                search: search.map(OnOff::on),
                agent_replies: agent_replies.map(OnOff::on),
                notifications: notifications.map(OnOff::on),
                project_events: project_events.map(OnOff::on),
                match_email: match_email.map(OnOff::on),
                transcripts: transcripts.map(|t| match t {
                    Keep::Keep => fctl_proto::slack::SlackTranscripts::Keep,
                    Keep::Drop => fctl_proto::slack::SlackTranscripts::Drop,
                }),
                instructions: instructions.as_deref().map(own_instructions),
            };
            let l = api.update_slack(w.id.as_str(), &c.team, &req).await?;
            if json {
                return style::print_json(&l);
            }
            println!(
                "{} Saved for {}",
                style::accent("✓"),
                style::terminal_safe(&c.name)
            );
        }
        SlackCmd::Instructions { team } => {
            let l = api.workspace_slack(w.id.as_str()).await?;
            let c = pick_slack(&l.connections, team.as_deref(), &w.name)?;
            let text = c.settings.writing();
            if json {
                // What agents are told (`null`: nothing), and whether it is
                // fctl's guidance.
                return style::print_json(&serde_json::json!({
                    "text": text,
                    "defaults": c.settings.instructions.is_none(),
                }));
            }
            if let Some(text) = text {
                println!("{}", style::terminal_safe(text));
            }
        }
        SlackCmd::Channels { query, team } => {
            let l = api.workspace_slack(w.id.as_str()).await?;
            let c = pick_slack(&l.connections, team.as_deref(), &w.name)?;
            let list = api
                .slack_channels(w.id.as_str(), &c.team, query.as_deref(), None)
                .await?;
            if json {
                return style::print_json(&list);
            }
            for ch in &list.channels {
                println!(
                    "{:<28} {}",
                    style::bold(&style::terminal_safe(&format!("#{}", ch.name))),
                    style::dim(&style::terminal_safe(&format!(
                        "{}{}",
                        ch.members
                            .map(|m| format!("{m} members"))
                            .unwrap_or_default(),
                        if ch.member { " · fctl is in it" } else { "" }
                    )))
                );
            }
            if list.more {
                println!(
                    "{}",
                    style::dim("More channels: narrow them down with a query.")
                );
            }
        }
        SlackCmd::Map {
            channel,
            project,
            team,
        } => {
            let l = api.workspace_slack(w.id.as_str()).await?;
            let c = pick_slack(&l.connections, team.as_deref(), &w.name)?;
            let (id, name) = slack_channel(api, w, c, &channel).await?;
            let none = project.eq_ignore_ascii_case("none");
            let l = api
                .set_slack_channel(
                    w.id.as_str(),
                    &c.team,
                    &id,
                    &fctl_proto::slack::SetSlackChannelRequest {
                        name: Some(name.clone()),
                        project: Some(if none { String::new() } else { project.clone() }),
                        readable: None,
                    },
                )
                .await?;
            if json {
                return style::print_json(&l);
            }
            if none {
                println!(
                    "{} Mentions in #{} start sessions in whichever project people can, or choose",
                    style::accent("✓"),
                    style::terminal_safe(&name)
                );
            } else {
                println!(
                    "{} Mentions in #{} start sessions in {}",
                    style::accent("✓"),
                    style::terminal_safe(&name),
                    style::bold(&style::terminal_safe(&project))
                );
            }
        }
        SlackCmd::Readable {
            channels,
            off,
            team,
        } => {
            let l = api.workspace_slack(w.id.as_str()).await?;
            let c = pick_slack(&l.connections, team.as_deref(), &w.name)?;
            let mut last = None;
            for ch in &channels {
                let (id, name) = slack_channel(api, w, c, ch).await?;
                last = Some(
                    api.set_slack_channel(
                        w.id.as_str(),
                        &c.team,
                        &id,
                        &fctl_proto::slack::SetSlackChannelRequest {
                            name: Some(name.clone()),
                            project: None,
                            readable: Some(!off),
                        },
                    )
                    .await?,
                );
                if !json {
                    println!(
                        "{} #{} {}",
                        style::accent("✓"),
                        style::terminal_safe(&name),
                        if off {
                            "isn't readable any more"
                        } else {
                            "is readable"
                        }
                    );
                }
            }
            if json && let Some(l) = last {
                return style::print_json(&l);
            }
        }
    }
    Ok(())
}

/// The Linear workspace of `connections` that `named` names (by name,
/// address or id), or the only one.
fn pick_linear<'a>(
    connections: &'a [fctl_proto::tickets::LinearConnection],
    named: Option<&str>,
    workspace: &str,
) -> Result<&'a fctl_proto::tickets::LinearConnection> {
    match named.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => connections
            .iter()
            .find(|c| {
                c.organization == n
                    || c.url_key.eq_ignore_ascii_case(n)
                    || c.name.eq_ignore_ascii_case(n)
            })
            .with_context(|| {
                format!("{workspace} isn't connected to a Linear workspace called {n}")
            }),
        None => match connections {
            [only] => Ok(only),
            [] => bail!(
                "{workspace} works in no Linear workspace yet: `fctl workspaces linear connect`"
            ),
            _ => bail!("{workspace} works in several Linear workspaces: name one"),
        },
    }
}

async fn linear(api: &Api, w: &Workspace, cmd: LinearCmd, json: bool) -> Result<()> {
    match cmd {
        LinearCmd::List => {
            let l = api.workspace_linear(w.id.as_str()).await?;
            if json {
                return style::print_json(&l);
            }
            if !l.configured {
                println!(
                    "This instance has no Linear app: its admins set one up (see the self-hosting guide)."
                );
                return Ok(());
            }
            if l.connections.is_empty() {
                println!(
                    "{} works in no Linear workspace yet. Connect one with `fctl workspaces linear connect`.",
                    w.name
                );
            }
            for c in &l.connections {
                let state = match c.status {
                    fctl_proto::tickets::LinearStatus::Active => style::accent("connected"),
                    fctl_proto::tickets::LinearStatus::Revoked => {
                        style::amber("access revoked: connect it again")
                    }
                };
                println!(
                    "{:<24} {:<28} {}",
                    style::bold(&style::terminal_safe(&c.name)),
                    style::dim(&style::terminal_safe(&format!("linear.app/{}", c.url_key))),
                    state
                );
                for p in &c.projects {
                    // From control planes before several teams, the first.
                    let keys: Vec<String> = if p.team_keys.is_empty() {
                        p.team_key.iter().map(|t| format!("{t}'s")).collect()
                    } else {
                        p.team_keys.iter().map(|t| format!("{t}'s")).collect()
                    };
                    let teams = match keys.as_slice() {
                        [] => None,
                        [one] => Some(one.clone()),
                        [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
                    };
                    println!(
                        "  {} {}",
                        style::dim("→"),
                        style::terminal_safe(&match teams {
                            Some(t) => format!("{} takes {t} tickets", p.slug),
                            None => p.slug.clone(),
                        })
                    );
                }
            }
            if !l.webhook && l.configured {
                println!(
                    "{}",
                    style::dim(
                        "This instance takes no Linear webhooks yet, so delegating tickets starts nothing: its admins set LINEAR_WEBHOOK_SECRET."
                    )
                );
            }
        }
        LinearCmd::Connect { no_browser } => {
            let link = api
                .connect_linear(
                    w.id.as_str(),
                    &fctl_proto::tickets::ConnectLinearRequest::default(),
                )
                .await?;
            if json {
                return style::print_json(&link);
            }
            println!(
                "Install fctl's app in a Linear workspace and connect it to {} by signing in to Linear as one of its admins, in a browser where you're signed in to fctl. The link works for 10 minutes:",
                style::bold(&w.name)
            );
            println!();
            println!("  {}", style::terminal_safe(&link.url));
            println!();
            if !no_browser
                && fctl_client::http::same_site(api.base(), &link.url)
                && crate::cmd::auth::open_browser(&link.url)
            {
                println!("{}", style::dim("Opened it in your browser."));
            }
            println!(
                "{}",
                style::dim(
                    "Then choose a project's teams with `fctl projects set --tickets linear --linear-team KEY[,KEY…]`."
                )
            );
        }
        LinearCmd::Disconnect { organization } => {
            let l = api.workspace_linear(w.id.as_str()).await?;
            let c = pick_linear(&l.connections, Some(&organization), &w.name)?;
            let l = api
                .disconnect_linear(w.id.as_str(), &c.organization)
                .await?;
            if json {
                return style::print_json(&l);
            }
            println!(
                "{} {} no longer works in {} on Linear",
                style::accent("✓"),
                w.name,
                style::terminal_safe(&c.name)
            );
        }
        LinearCmd::Teams { organization } => {
            let l = api.workspace_linear(w.id.as_str()).await?;
            let c = pick_linear(&l.connections, organization.as_deref(), &w.name)?;
            let teams = api.linear_teams(w.id.as_str(), &c.organization).await?;
            if json {
                return style::print_json(&teams);
            }
            for t in &teams.teams {
                println!(
                    "{:<8} {}",
                    style::bold(&style::terminal_safe(&t.key)),
                    style::terminal_safe(&t.name)
                );
                // The states fctl moves its tickets through, once each.
                let mut moves: Vec<&str> = Vec::new();
                for s in [&t.start_state, &t.review_state, &t.done_state]
                    .into_iter()
                    .flatten()
                {
                    if !moves.contains(&s.as_str()) {
                        moves.push(s);
                    }
                }
                let words = match moves.as_slice() {
                    [] => None,
                    [one] => Some((*one).to_owned()),
                    [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
                };
                if let Some(words) = words {
                    println!(
                        "{}",
                        style::dim(&format!(
                            "         tickets move to {}",
                            style::terminal_safe(&words)
                        ))
                    );
                }
                for p in &t.projects {
                    println!(
                        "{}",
                        style::dim(&format!(
                            "         project {}",
                            style::terminal_safe(&p.name)
                        ))
                    );
                }
            }
        }
    }
    Ok(())
}

/// Which app posts the reviews on review app `r`'s accounts, in a line:
/// `None` without a review app.
fn reviews_post_as(r: &WorkspaceReviewApp) -> Option<String> {
    let app = r.app.as_ref().filter(|_| r.configured)?.slug.as_str();
    if let Some(problem) = &r.problem {
        return Some(problem.clone());
    }
    let github_app = r
        .github_app
        .as_ref()
        .map_or("the GitHub App", |a| a.slug.as_str());
    let of = |state: ReviewAppState| -> Vec<String> {
        r.accounts
            .iter()
            .filter(|a| a.state == state)
            .map(|a| a.account.clone())
            .collect()
    };
    let (missing, partly) = (of(ReviewAppState::NotInstalled), of(ReviewAppState::Partly));
    if missing.len() == r.accounts.len() {
        return Some(format!(
            "Review agents post their reviews as {github_app}, as agents act on GitHub; installing {app} tells them apart: `fctl workspaces review-app`."
        ));
    }
    let mut elsewhere: Vec<String> = missing;
    elsewhere.extend(partly.iter().map(|a| format!("some repositories of {a}")));
    Some(match elsewhere.as_slice() {
        [] => format!("Review agents post their reviews as {app}."),
        _ => format!(
            "Review agents post their reviews as {app}, but as {github_app} in {}: `fctl workspaces review-app` says more.",
            elsewhere.join(" and ")
        ),
    })
}

/// Which app posts the reviews on an account, and how the review app
/// stands there, for `fctl workspaces review-app`; `unusable` when fctl
/// can't sign in to GitHub as the review app (`WorkspaceReviewApp::problem`).
fn review_app_state(
    a: &ReviewAppAccount,
    app: &str,
    github_app: &str,
    unusable: bool,
) -> (String, String) {
    match a.state {
        ReviewAppState::Installed => (app.to_owned(), style::accent("installed")),
        ReviewAppState::Partly => (
            app.to_owned(),
            style::amber(&format!(
                "it doesn't reach {}, whose reviews post as {github_app}",
                a.unreached.join(", ")
            )),
        ),
        ReviewAppState::NotInstalled => (
            github_app.to_owned(),
            style::dim(&format!("{app} isn't installed there")),
        ),
        ReviewAppState::Unknown if unusable => (
            github_app.to_owned(),
            style::dim(&format!("fctl can't tell whether {app} is installed there")),
        ),
        ReviewAppState::Unknown => (
            "?".to_owned(),
            style::dim(&format!(
                "GitHub didn't say whether {app} is installed there"
            )),
        ),
    }
}

/// The requirement `--require-google` asks for: Google at `domains`
/// (comma-separated), or none, said as `off` or `none` alone: an empty
/// value (an unset variable in a script) is an error, not none.
fn google_rule(domains: &str, passkeys: bool) -> Result<fctl_proto::api::SignInRule> {
    let off = matches!(domains.trim().to_ascii_lowercase().as_str(), "off" | "none");
    let list: Vec<String> = domains
        .split([',', ' '])
        .filter(|d| !d.trim().is_empty())
        .map(|d| d.trim().to_owned())
        .collect();
    if !off && list.is_empty() {
        bail!(
            "--require-google needs domains, like acme.com,acme.dev, or off to stop requiring it"
        );
    }
    Ok(fctl_proto::api::SignInRule {
        domains: if off { Vec::new() } else { list },
        provider: fctl_domain::sign_in::GOOGLE.to_owned(),
        passkeys,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use fctl_proto::api::GithubAppRef;

    #[derive(Parser)]
    struct Fctl {
        #[command(subcommand)]
        workspaces: WorkspacesCmd,
    }

    fn set_color(color: &str) -> Option<Color> {
        match Fctl::try_parse_from(["fctl", "set", "--color", color])
            .ok()?
            .workspaces
        {
            WorkspacesCmd::Set { color, .. } => color,
            _ => None,
        }
    }

    #[test]
    fn slack_instructions_are_fctls_the_workspaces_own_or_none() {
        assert_eq!(own_instructions("default"), None);
        assert_eq!(own_instructions(" Default\n"), None);
        assert_eq!(own_instructions(""), Some(String::new()));
        assert_eq!(
            own_instructions(" Answer in one line. "),
            Some("Answer in one line.".into())
        );
        let set = |args: &[&str]| {
            let mut all = vec!["fctl", "slack", "set"];
            all.extend_from_slice(args);
            Fctl::try_parse_from(all).map(|f| match f.workspaces {
                WorkspacesCmd::Slack {
                    cmd:
                        Some(SlackCmd::Set {
                            instructions,
                            instructions_file,
                            ..
                        }),
                    ..
                } => (instructions, instructions_file),
                _ => (None, None),
            })
        };
        assert!(set(&["--instructions", "default"]).is_ok_and(|s| s.0.is_some()));
        assert!(set(&["--instructions-file", "-"]).is_ok_and(|s| s.1.is_some()));
        assert!(set(&["--instructions", "x", "--instructions-file", "-"]).is_err());
        assert_eq!(
            writing_words(
                &Some("Answer in one line.\n\n- No tables.\n".into()),
                "Acme"
            ),
            "Agents write in Slack as Acme's admins ask: Answer in one line. (and 1 more line)"
        );
        assert_eq!(
            writing_words(&Some(String::new()), "Acme"),
            "Agents are told nothing about writing in Slack"
        );
        assert!(writing_words(&None, "Acme").contains("as fctl suggests"));
    }

    #[test]
    fn require_google_reads_domains_or_off() {
        let r = google_rule("acme.com, acme.dev", true).ok();
        assert_eq!(
            r.as_ref().map(|r| r.domains.clone()),
            Some(vec!["acme.com".to_owned(), "acme.dev".to_owned()])
        );
        assert!(r.is_some_and(|r| r.passkeys && r.provider == "google"));
        for off in ["off", "OFF", "none"] {
            assert!(
                google_rule(off, false).is_ok_and(|r| r.domains.is_empty()),
                "{off}"
            );
        }
        // An unset variable isn't off.
        assert!(google_rule("", false).is_err());
        assert!(google_rule(" , ", false).is_err());
    }

    #[test]
    fn a_color_is_one_of_the_brand_or_one_of_its_own() {
        assert_eq!(
            set_color("Pink"),
            Some(Color::Workspace(WorkspaceColor::Pink))
        );
        assert_eq!(set_color("#2A9D8F"), Some(Color::Own("#2a9d8f".into())));
        assert_eq!(set_color("0af"), Some(Color::Own("#00aaff".into())));
        assert_eq!(set_color("teal"), None);
        // Control planes before colors of their own keep the workspace color nearest it.
        assert_eq!(
            Color::Own("#2a9d8f".into()).request(),
            (WorkspaceColor::Blue, Some("#2a9d8f".into()))
        );
        assert_eq!(
            Color::Workspace(WorkspaceColor::Ink).request(),
            (WorkspaceColor::Ink, None)
        );
    }

    fn review_app(states: &[(&str, ReviewAppState)]) -> WorkspaceReviewApp {
        let app = |slug: &str| GithubAppRef {
            slug: slug.into(),
            avatar_url: None,
        };
        WorkspaceReviewApp {
            configured: true,
            app: Some(app("fctl-review")),
            github_app: Some(app("fctl-sh")),
            accounts: states
                .iter()
                .map(|(account, state)| ReviewAppAccount {
                    account: (*account).into(),
                    state: *state,
                    unreached: Vec::new(),
                    install_url: None,
                })
                .collect(),
            problem: None,
        }
    }

    #[test]
    fn says_which_app_posts_the_reviews() {
        use ReviewAppState::*;
        let line = |states: &[(&str, ReviewAppState)]| reviews_post_as(&review_app(states));
        assert_eq!(
            line(&[("acme", Installed)]).as_deref(),
            Some("Review agents post their reviews as fctl-review.")
        );
        assert_eq!(
            line(&[
                ("acme", Installed),
                ("globex", NotInstalled),
                ("initech", Partly)
            ])
            .as_deref(),
            Some(
                "Review agents post their reviews as fctl-review, but as fctl-sh in globex and some repositories of initech: `fctl workspaces review-app` says more."
            )
        );
        assert_eq!(
            line(&[("acme", NotInstalled)]).as_deref(),
            Some(
                "Review agents post their reviews as fctl-sh, as agents act on GitHub; installing fctl-review tells them apart: `fctl workspaces review-app`."
            )
        );
        let none = WorkspaceReviewApp {
            configured: false,
            app: None,
            ..review_app(&[])
        };
        assert_eq!(reviews_post_as(&none), None);
        // fctl can't sign in as the review app: why, rather than where.
        let problem = "fctl can't sign in to GitHub as fctl-review, so every review posts as fctl-sh: GitHub refused the key in GITHUB_REVIEW_APP_PRIVATE_KEY (A JSON web token could not be decoded).";
        let unusable = WorkspaceReviewApp {
            problem: Some(problem.into()),
            ..review_app(&[("acme", Unknown)])
        };
        assert_eq!(reviews_post_as(&unusable).as_deref(), Some(problem));
    }

    #[test]
    fn an_account_says_why_nobody_knows_where_the_review_app_is() {
        let a = &review_app(&[("acme", ReviewAppState::Unknown)]).accounts[0];
        let (posts, state) = review_app_state(a, "fctl-review", "fctl-sh", false);
        assert_eq!(posts, "?");
        assert!(state.contains("GitHub didn't say whether fctl-review is installed there"));
        // Every review posts as the GitHub App while fctl can't sign in as it.
        let (posts, state) = review_app_state(a, "fctl-review", "fctl-sh", true);
        assert_eq!(posts, "fctl-sh");
        assert!(state.contains("fctl can't tell whether fctl-review is installed there"));
    }
}
