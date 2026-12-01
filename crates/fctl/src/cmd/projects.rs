//! `fctl projects …`

use crate::config;
use crate::style;
use anyhow::{Context, Result, bail};
use clap::builder::BoolishValueParser;
use clap::{ArgGroup, Args, Subcommand, ValueEnum};
use fctl_proto::api::{
    AddProjectRepoRequest, CreateProjectRequest, CreateRepoRequest, ProjectRepoList,
    UpdateMembershipRequest, UpdateProjectRequest,
};
use fctl_proto::session::{
    DEFAULT_PULL_REQUEST_INSTRUCTIONS, FollowUps, GithubAccess, IconStyle, ImageBuild, Project,
    ProjectIcon, ProjectSettings, RepoAccess, Verbosity, WorkspaceColor,
};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

/// A project's icon, which the web app's sidebar and its pages show.
#[derive(Args, Clone, Default)]
pub struct IconArgs {
    /// Its icon: the name of an IconMCP glyph the web app has, like store,
    /// server-stack or sprout (iconmcp.com shows them all); "" for the one
    /// that fits its name and description.
    #[arg(long, value_name = "NAME")]
    pub icon: Option<String>,
    /// The icon's color: ink (the default), yellow, pink or blue, or one of
    /// its own as #rrggbb (quoted, as the shell takes # for a comment:
    /// '#ff8800'), which the web app makes lighter or darker where a theme
    /// needs it to read.
    #[arg(long, value_name = "COLOR", value_parser = icon_color)]
    pub icon_color: Option<IconColorArg>,
    /// How it's drawn: outline (the default), duotone or solid.
    #[arg(long, value_enum, value_name = "STYLE")]
    pub icon_style: Option<IconStyleArg>,
}

/// An icon's color: a workspace color, or one of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconColorArg {
    Workspace(WorkspaceColor),
    /// `#rrggbb`.
    Own(String),
}

fn icon_color(s: &str) -> Result<IconColorArg, String> {
    if let Some(c) = WorkspaceColor::parse(&s.trim().to_lowercase()) {
        return Ok(IconColorArg::Workspace(c));
    }
    match fctl_domain::validate::icon_hex(s) {
        Ok(Some(hex)) => Ok(IconColorArg::Own(hex)),
        _ => Err("use ink, yellow, pink, blue or a color of its own as #rrggbb".into()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum IconStyleArg {
    Outline,
    Duotone,
    Solid,
}

impl From<IconStyleArg> for IconStyle {
    fn from(s: IconStyleArg) -> Self {
        match s {
            IconStyleArg::Outline => Self::Outline,
            IconStyleArg::Duotone => Self::Duotone,
            IconStyleArg::Solid => Self::Solid,
        }
    }
}

impl IconArgs {
    fn given(&self) -> bool {
        self.icon.is_some() || self.icon_color.is_some() || self.icon_style.is_some()
    }

    /// The icon these ask for, over `current`: a color or a style alone
    /// changes the current one. An empty name takes it away (an empty name
    /// in the request). `None`: nothing asked.
    fn apply(&self, current: Option<&ProjectIcon>) -> Result<Option<ProjectIcon>> {
        if !self.given() {
            return Ok(None);
        }
        let name = match (&self.icon, current) {
            (Some(n), _) => n.trim().to_owned(),
            (None, Some(c)) => c.name.clone(),
            (None, None) => {
                bail!("Name the icon too (--icon NAME): the project has none of its own to color")
            }
        };
        if name.is_empty() && (self.icon_color.is_some() || self.icon_style.is_some()) {
            bail!("An icon of \"\" is none: leave out --icon-color and --icon-style");
        }
        // A workspace color takes the place of one of its own, and the other way round.
        let (color, hex) = match &self.icon_color {
            Some(IconColorArg::Workspace(c)) => (*c, None),
            Some(IconColorArg::Own(hex)) => (
                // For control planes before colors of their own, which keep only this.
                fctl_domain::validate::nearest_color(hex).unwrap_or(WorkspaceColor::Ink),
                Some(hex.clone()),
            ),
            None => current.map_or((WorkspaceColor::Ink, None), |c| (c.color, c.hex.clone())),
        };
        Ok(Some(ProjectIcon {
            name,
            color,
            style: self
                .icon_style
                .map(Into::into)
                .or(current.map(|c| c.style))
                .unwrap_or_default(),
            hex,
        }))
    }
}

/// A project's icon, as `fctl projects show` says it.
fn icon_line(icon: Option<&ProjectIcon>) -> String {
    match icon {
        Some(i) => format!(
            "{} ({}, {})",
            i.name,
            i.hex
                .as_deref()
                .map_or(i.color.as_str().into(), style::terminal_safe),
            i.style.as_str()
        ),
        None => "the one that fits its name".into(),
    }
}

#[derive(Subcommand)]
pub enum ProjectsCmd {
    /// List your projects, in all your workspaces or one.
    List {
        /// Only this workspace's projects (slug or id).
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// Show one project.
    Show {
        project: String,
        /// Print only what its agents are told about the pull requests
        /// they open and the issues they work on: the project's own
        /// instructions, or fctl's defaults, to start yours from. With
        /// --json, `text` (null for nothing) and whether it is fctl's
        /// `defaults`.
        #[arg(long)]
        pr_instructions: bool,
    },
    /// Create a project in a workspace.
    Create {
        /// The project's name.
        name: String,
        /// The workspace it belongs to (default from `fctl workspaces use`,
        /// or your only one).
        #[arg(short, long)]
        workspace: Option<String>,
        /// Link an existing GitHub repository (owner/name) of an account the
        /// workspace works in.
        #[arg(long)]
        repo: Option<String>,
        /// Create a new repository with this name, in an organization the
        /// workspace works in.
        #[arg(long, conflicts_with = "repo")]
        new_repo: Option<String>,
        /// The organization to create the new repository in (default: the
        /// instance's, or the workspace's first).
        #[arg(long, requires = "new_repo")]
        owner: Option<String>,
        /// Make the new repository public.
        #[arg(long, requires = "new_repo")]
        public: bool,
        /// URL name (default: from the name).
        #[arg(long)]
        slug: Option<String>,
        /// A sentence for people (agents do not see it).
        #[arg(long)]
        description: Option<String>,
        #[command(flatten)]
        icon: IconArgs,
        /// Turn on claude.ai connectors in the project's sessions: agents
        /// can then use the connectors (mail, files, docs) of the person
        /// who starts a session without asking. Off by default.
        #[arg(long)]
        connectors: bool,
        /// Connectors are off already; kept so that existing scripts work.
        #[arg(long, hide = true, conflicts_with = "connectors")]
        no_connectors: bool,
    },
    /// Change a project's name, description, default branch or settings
    /// (maintainers). Sessions take a change of settings when they next
    /// start or resume.
    #[command(
        group(ArgGroup::new("change").required(true).multiple(true).args(["name", "description", "icon", "icon_color", "icon_style", "default_branch", "model", "effort", "compact_window", "instructions", "instructions_file", "auto_pull_request", "remote_control", "connectors", "credit_people", "credit_claude", "idle_timeout", "runners", "runner_fallback", "publish_screenshots", "screenshot_days", "project_memory", "stale_note_days", "retrospectives", "github", "pr_descriptions", "pr_instructions", "pr_instructions_file", "follow_ups", "tickets", "tickets_repo", "linear_team", "linear_project", "linear_start", "linear_review", "linear_done", "explore_label", "image", "build", "build_context", "setup_script", "package_caches", "env", "unset_env", "cpus", "memory", "id_tokens", "aws_role", "aws_region", "aws_session_tags", "gcp_provider", "gcp_service_account", "azure_tenant", "azure_client"])),
        after_help = "Examples:\n  fctl projects set --name \"Web app\" --description \"The storefront\"   # its slug stays\n  fctl projects set --description \"\"            # no description\n  fctl projects set --icon store --icon-color yellow --icon-style duotone\n  fctl projects set --icon-color '#2a9d8f'       # a color of its own\n  fctl projects set --icon \"\"                   # the icon that fits its name again\n  fctl projects set --default-branch develop     # sessions start from develop\n  fctl projects set --model opus --effort high    # \"default\" for Claude's own\n  fctl projects set --compact-window 400k        # Claude compacts as its context nears 400K tokens\n  fctl projects set --instructions-file agents.md   # what agents are told in every session\n  fctl projects set --instructions \"\"           # nothing besides fctl's own\n  fctl projects set --auto-pull-request off      # agents open pull requests when asked to\n  fctl projects set --remote-control off --connectors on\n  fctl projects set --credit-claude off          # no Claude trailer\n  fctl projects set -p my-app --credit-people off --credit-claude off   # no trailers at all\n  fctl projects set --idle-timeout 30            # idle sessions keep their sandbox for 30 minutes\n  fctl projects set -p ml --runners gpu          # its sessions wait for a runner of the gpu pool\n  fctl projects set --runners gpu --runner-fallback 15m   # or run on any runner after 15 minutes\n  fctl projects set --runners \"\"                # any runner of the workspace\n  fctl projects set --publish-screenshots on --screenshot-days 7\n  fctl projects set --project-memory off --retrospectives off   # agents keep neither\n  fctl projects set --stale-note-days 7         # fctl deletes notes a week after they go stale (never: kept)\n  fctl projects set -p web --github comment    # its agents review and comment, and never push\n  fctl projects set -p web --github triage     # its agents only label tickets and comment on them\n  fctl projects set --pr-descriptions brief      # pull requests described in a few sentences\n  fctl projects set --pr-instructions-file prs.md   # how agents handle pull requests and issues\n  fctl projects set --pr-instructions default    # fctl's rules for them (\"\" for none)\n  fctl projects set --follow-ups comments,checks,conflicts   # agents come back for @fctl, failed checks and conflicts\n  fctl projects set --tickets linear --linear-team ENG   # tickets in Linear: delegate them to fctl there\n  fctl projects set --linear-team ENG,DES --linear-project DES:Website   # two teams, one of them narrowed\n  fctl projects set --tickets github --tickets-repo acme/web   # one repository's GitHub issues\n  fctl projects set --tickets none               # agents use no ticket tracker\n  fctl projects set --image ghcr.io/acme/agent:1  # sessions start from this image\n  fctl projects set --build .devcontainer/devcontainer.json  # or one built from the repository\n  fctl projects set --setup-script @setup.sh --env NODE_ENV=test\n  fctl projects set --package-caches on          # sessions on a runner share their downloads\n  fctl projects set --cpus 8 --memory 16g"
    )]
    Set {
        /// The project (slug or id); default from `fctl projects use`.
        #[arg(short, long)]
        project: Option<String>,
        /// Its name, as people see it. Its slug, in its URL and in
        /// commands, stays.
        #[arg(long)]
        name: Option<String>,
        /// A sentence for people (agents do not see it); "" clears it.
        #[arg(long)]
        description: Option<String>,
        #[command(flatten)]
        icon: IconArgs,
        /// The branch sessions start from, unless one asks for another
        /// (`fctl run --base`). The repository must have it, unless it has
        /// no commits yet. Sessions that already started keep theirs.
        #[arg(long, value_name = "BRANCH")]
        default_branch: Option<String>,
        /// The model its agents work with: opus, sonnet, haiku, fable or a
        /// model's ID; "default" for Claude's own. A session can ask for
        /// another (`fctl run --model`).
        #[arg(long)]
        model: Option<String>,
        /// Their effort level: low, medium, high, xhigh or max; "default"
        /// for Claude's own.
        #[arg(long, value_name = "LEVEL")]
        effort: Option<String>,
        /// The context size Claude compacts the conversation near, from
        /// 100k to 1m tokens ("default" for Claude's own, near the model's
        /// whole window). A smaller one spends less of the plan on each step
        /// of a long session.
        #[arg(long, value_name = "TOKENS|default", value_parser = compact_window_arg)]
        compact_window: Option<OrDefault>,
        /// What its agents are told in every session, after fctl's own
        /// instructions ("" for nothing). They read the repository's
        /// CLAUDE.md too.
        #[arg(long, conflicts_with = "instructions_file")]
        instructions: Option<String>,
        /// Read those instructions from a file (`-`: stdin).
        #[arg(long, value_name = "FILE")]
        instructions_file: Option<PathBuf>,
        /// Ask agents to open a pull request when they finish their task (on
        /// by default). Off, they open one when someone asks for it.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        auto_pull_request: Option<bool>,
        /// Remote Control: people follow the project's sessions in
        /// claude.ai/code and the Claude apps, in sessions on a full Claude
        /// login (on by default).
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        remote_control: Option<bool>,
        /// Let agents use the claude.ai connectors (mail, files, docs) of the
        /// person who starts a session, without asking. Only full Claude
        /// logins have them, and new projects start with them off.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        connectors: Option<bool>,
        /// Credit the person who started a session in its commits, with a
        /// Co-authored-by trailer for the commit email they set (`fctl
        /// account set`).
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        credit_people: Option<bool>,
        /// Credit Claude in commits, as Claude Code does by default: its
        /// Co-authored-by trailer, and in Remote Control sessions the
        /// claude.ai session link.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        credit_claude: Option<bool>,
        /// Minutes a session that waits for a message keeps its sandbox, and
        /// its runner's slot, before it stops (default 10). A message
        /// resumes it.
        #[arg(long, value_name = "MINUTES", value_parser = clap::value_parser!(u32).range(1..=10_080))]
        idle_timeout: Option<u32>,
        /// The labels a runner needs to run the project's sessions, which
        /// choose a pool (an enrollment token's labels) or runners whose
        /// `host.toml` sets them: gpu,large. "" for any runner of the
        /// workspace.
        #[arg(long, value_name = "LABELS", value_delimiter = ',')]
        runners: Option<Vec<String>>,
        /// How long a session waits for a runner with those labels before
        /// any runner takes it: 10m, 1h, or never (the default: it waits
        /// for one).
        #[arg(long, value_name = "DURATION|never", value_parser = fallback_arg)]
        runner_fallback: Option<OrNever>,
        /// Let agents publish screenshots for their pull requests (`fctl
        /// publish`), at links anyone who has one can open until they
        /// expire. Needs the instance's admins to allow it too. Off takes
        /// the project's published screenshots offline.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        publish_screenshots: Option<bool>,
        /// Days a published screenshot's link works, 1 to 60 (default 30).
        #[arg(long, value_name = "DAYS", value_parser = clap::value_parser!(u32).range(1..=60))]
        screenshot_days: Option<u32>,
        /// Let agents keep the project's memory (`fctl memory`): each
        /// session's agent starts with the notes earlier agents and people
        /// left, and adds what future agents should know (on by default).
        /// Off, its notes stay for people to read.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        project_memory: Option<bool>,
        /// Days a stale memory note stays before fctl deletes it, 1 to 365,
        /// or never (by default: until someone deletes it).
        #[arg(long, value_name = "DAYS|never", value_parser = stale_note_days_arg)]
        stale_note_days: Option<OrNever>,
        /// Ask agents for a retrospective of each piece of work they finish
        /// (`fctl retro`): what they worked on, how, what got in the way
        /// and what a future agent should know (on by default).
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        retrospectives: Option<bool>,
        /// The most its sessions' agents may do on GitHub, and what a
        /// session gets unless it asks for less: push, comment (review,
        /// comment and resolve review threads; push nothing), triage
        /// (label tickets and comment on them, nothing else) or read.
        /// Running sessions get no more from their next GitHub token on.
        #[arg(long, value_enum)]
        github: Option<super::tokens::Github>,
        /// How much agents write in the descriptions of the pull requests
        /// they open (balanced by default). They keep them up to date as
        /// later commits change the pull request.
        #[arg(long, value_enum, value_name = "LEVEL")]
        pr_descriptions: Option<Descriptions>,
        /// How agents handle the pull requests they open and the issues they
        /// work on, such as waiting for checks and when to write `Fixes`:
        /// "default" for fctl's rules, which change with fctl, or "" for
        /// none. Yours take the place of fctl's, which `fctl projects show
        /// --pr-instructions` prints for you to start from.
        #[arg(
            long,
            value_name = "TEXT|default",
            conflicts_with = "pr_instructions_file"
        )]
        pr_instructions: Option<String>,
        /// Read those instructions from a file (`-`: stdin).
        #[arg(long, value_name = "FILE")]
        pr_instructions_file: Option<PathBuf>,
        /// What brings agents back to the pull requests they opened, on
        /// the Claude subscription each session ran on: comments (people
        /// who can write to the repository mention @fctl or @agent, or
        /// start with "fctl:" or "agent:"), checks (a check of the newest
        /// commit fails), closed (merged or closed) and conflicts (it
        /// conflicts with its base branch). A comma-separated list of them,
        /// all, or none.
        #[arg(long, value_name = "LIST", value_parser = follow_ups_arg)]
        follow_ups: Option<FollowUps>,
        /// The ticket tracker its agents read and write tickets in: none
        /// (none at all, GitHub's issues included), github (GitHub Issues)
        /// or linear (a Linear team, which also starts sessions for the
        /// issues people delegate to fctl there). Running sessions get its
        /// GitHub tokens with their next one, within the hour.
        #[arg(long, value_enum)]
        tickets: Option<TrackerArg>,
        /// For GitHub Issues: the one repository whose issues agents read
        /// and write (owner/name, one they write to), or "all" for every
        /// repository they write to.
        #[arg(long, value_name = "OWNER/NAME|all")]
        tickets_repo: Option<String>,
        /// For Linear: the teams whose issues the project works on, by their
        /// keys (ENG, or ENG,DES for several: the first is where agents
        /// file new tickets), in the Linear workspace its workspace works
        /// in (`fctl workspaces linear teams`). Teams it keeps keep their
        /// Linear projects.
        #[arg(long, value_name = "KEY[,KEY…]")]
        linear_team: Option<String>,
        /// For Linear: only the issues of this Linear project of a team, by
        /// name, or "all" for the whole team's. With several teams, a name
        /// finds the team that has it, or name the team too (DES:Website,
        /// DES:all); repeat it for more.
        #[arg(long, value_name = "[KEY:]NAME|all")]
        linear_project: Vec<String>,
        /// For Linear: move a ticket to the team's first started state (In
        /// Progress) as its session starts work on it (on by default).
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        linear_start: Option<bool>,
        /// For Linear: move a ticket to the team's review state (In Review)
        /// when a turn of its session ends with a pull request up (on by
        /// default).
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        linear_review: Option<bool>,
        /// For Linear: move a ticket to the team's first completed state
        /// (Done) once its session's pull requests merged, one that
        /// completes it (Fixes ENG-123) among them (on by default).
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        linear_done: Option<bool>,
        /// For Linear: the label that asks for an exploration, where the
        /// agent looks into a ticket and replies with a plan without
        /// changing code ("explore" unless set; "" for none).
        #[arg(long, value_name = "LABEL")]
        explore_label: Option<String>,
        /// The image sessions start from, like ghcr.io/acme/agent:1, on
        /// runners whose owners allow it ("" for each runner's own). Only
        /// the Apple container and Docker drivers use images.
        #[arg(long, value_name = "REF", conflicts_with = "build")]
        image: Option<String>,
        /// Build the image from this Dockerfile or devcontainer.json in the
        /// project's repository, as its default branch has it ("" to stop),
        /// on runners whose owners allow builds from it.
        #[arg(long, value_name = "FILE")]
        build: Option<String>,
        /// The directory in the repository the Dockerfile builds in
        /// (default: its root; "" goes back to it).
        #[arg(long, value_name = "DIR")]
        build_context: Option<String>,
        /// The script that runs in the repository after cloning: the script
        /// itself, @FILE to read it from a file, - from stdin, or "" for none.
        #[arg(long, value_name = "SCRIPT")]
        setup_script: Option<String>,
        /// Share what package managers download (npm, pnpm, Yarn, Bun,
        /// Cargo, uv, pip, Go, Playwright) between the project's sessions on
        /// each runner, in caches the runner keeps for the project, up to
        /// the size its owner allows (max_cache_gb in host.toml).
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        package_caches: Option<bool>,
        /// Set an environment variable in the sandboxes (repeatable). Not
        /// secret: put credentials in the project's secrets.
        #[arg(long, value_name = "KEY=VALUE")]
        env: Vec<String>,
        /// Remove an environment variable (repeatable).
        #[arg(long, value_name = "KEY")]
        unset_env: Vec<String>,
        /// CPUs per sandbox, 1 to 64 ("default" for each runner's default).
        #[arg(long, value_name = "N|default", value_parser = cpus_arg)]
        cpus: Option<OrDefault>,
        /// Memory per sandbox, like 16g ("default" for each runner's default).
        #[arg(long, value_name = "SIZE|default", value_parser = memory_arg)]
        memory: Option<OrDefault>,
        /// Let agents mint identity tokens (`fctl id-token`), which prove
        /// to your services and clouds that a request comes from one of the
        /// project's sessions (on by default). Review agents never do.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        id_tokens: Option<bool>,
        /// The AWS role its agents assume with their identity tokens, like
        /// arn:aws:iam::123456789012:role/fctl-agents ("" for none). Its
        /// trust policy must trust them: `fctl projects identity` prints it.
        #[arg(long, value_name = "ARN")]
        aws_role: Option<String>,
        /// The region the AWS CLI and SDKs use there ("" for theirs).
        #[arg(long, value_name = "REGION")]
        aws_region: Option<String>,
        /// Put session tags in the agents' AWS tokens (fctl:project,
        /// fctl:user and more), for conditions and permissions on them. The
        /// role's trust policy must then allow sts:TagSession.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        aws_session_tags: Option<bool>,
        /// The Google Cloud workload identity provider its agents' tokens go
        /// to: projects/NUMBER/locations/global/workloadIdentityPools/POOL/providers/PROVIDER
        /// ("" for none).
        #[arg(long, value_name = "PROVIDER")]
        gcp_provider: Option<String>,
        /// The service account they act as there ("" to act as the pool's
        /// principals, given access themselves).
        #[arg(long, value_name = "EMAIL")]
        gcp_service_account: Option<String>,
        /// The Microsoft Entra tenant (directory) id of the Azure application
        /// its agents act as.
        #[arg(long, value_name = "ID")]
        azure_tenant: Option<String>,
        /// That application's client id, whose federated credential trusts
        /// them ("" for no Azure).
        #[arg(long, value_name = "ID")]
        azure_client: Option<String>,
    },
    /// How the project's agents prove who they are: their workspace's
    /// issuer, the subject of their identity tokens, and the commands and
    /// policies that let each of the project's clouds trust them.
    #[command(after_help = "Examples:
  fctl projects identity -p web
  fctl projects identity -p web --json | jq -r '.aws.trust_policy' > trust-policy.json")]
    Identity {
        /// The project (slug or id); default from `fctl projects use`.
        #[arg(short, long)]
        project: Option<String>,
    },
    /// The project's ticket tracker as it works now, and the sessions its
    /// tickets started lately. Change it with `fctl projects set --tickets`.
    Tickets {
        /// The project (slug or id); default from `fctl projects use`.
        #[arg(short, long)]
        project: Option<String>,
    },
    /// What the project does with Slack: whether its agents read the
    /// channels its workspace's admins made readable, and the channel its
    /// events go to. The flags change them (maintainers).
    #[command(
        after_help = "Events: session.ready_for_review and session.failed unless you choose others, among session.question, session.finished, pull_request.opened and pull_request.merged (as webhooks name them).\n\nExamples:\n  fctl projects slack -p web\n  fctl projects slack -p web --read-channels off\n  fctl projects slack -p web --events web-alerts\n  fctl projects slack -p web --events web-alerts --kinds session.failed,session.question\n  fctl projects slack -p web --events C0123ABCD   # a private channel, by its ID, once its members invited fctl\n  fctl projects slack -p web --events none"
    )]
    Slack {
        /// The project (slug or id); default from `fctl projects use`.
        #[arg(short, long)]
        project: Option<String>,
        /// Whether its agents read the channels its workspace's admins made
        /// readable (on by default). Off, they read their own thread alone.
        #[arg(long, value_name = "ON|OFF", value_parser = BoolishValueParser::new(), hide_possible_values = true)]
        read_channels: Option<bool>,
        /// The channel its events go to: a public channel's name (without
        /// `#`, or quoted), any channel's ID (C…), or none. fctl's app joins
        /// a public one; a private one's members invite it first.
        #[arg(long, value_name = "CHANNEL|none")]
        events: Option<String>,
        /// Which events go there, comma-separated (the default:
        /// session.ready_for_review,session.failed).
        #[arg(long, value_name = "EVENTS", value_delimiter = ',')]
        kinds: Option<Vec<String>>,
        /// The Slack workspace of the channel, where the project's workspace
        /// works in several: its name, address (<name>.slack.com) or id.
        #[arg(long)]
        team: Option<String>,
    },
    /// Use this project by default for `fctl run` and `fctl sessions`.
    Use {
        /// The project (slug or id).
        project: String,
    },
    /// Put a workspace's projects in the order you want them, in lists and
    /// the app's sidebar: the ones you name first, the others after them as
    /// they were.
    #[command(
        after_help = "Examples:\n  fctl projects order web api       # these two first in their workspace\n  fctl projects order -w acme docs  # docs first in acme"
    )]
    Order {
        /// Projects of one workspace (slugs or ids), in order.
        #[arg(required = true, value_name = "PROJECT")]
        projects: Vec<String>,
        /// Their workspace (slug or id); default: the first project's.
        #[arg(short, long)]
        workspace: Option<String>,
    },
    /// The repositories the project's agents may use besides its primary one.
    #[command(subcommand)]
    Repos(ReposCmd),
    /// The project's members and their roles: list them, add someone in
    /// its workspace, change a role, remove someone.
    #[command(
        after_help = "Its workspace's admins own it besides, and every member of the workspace has the workspace's base role in it.\n\nExamples:\n  fctl projects members -p my-app\n  fctl projects members add grace@example.com -p my-app   # an editor\n  fctl projects members add grace@example.com --role viewer\n  fctl projects members role grace@example.com maintainer\n  fctl projects members remove grace@example.com"
    )]
    Members(super::project_members::MembersArgs),
    /// The project's secrets, which its sandboxes get as environment
    /// variables (maintainers): list their names, set one, remove one.
    /// Nobody reads a value back.
    #[command(
        after_help = "Anything an agent runs can read them, as it can the project's other variables.\n\nExamples:\n  fctl projects secrets -p my-app\n  fctl projects secrets set STRIPE_KEY -p my-app     # asks for the value\n  printenv STRIPE_KEY | fctl projects secrets set STRIPE_KEY -p my-app\n  fctl projects secrets remove STRIPE_KEY -p my-app"
    )]
    Secrets(super::project_secrets::SecretsArgs),
    /// Delete a project with its sessions and their transcripts (owners only).
    /// Its repository on GitHub stays. This cannot be undone.
    Delete {
        /// The project (slug or id).
        project: String,
        /// The project's slug, to confirm without being asked (for scripts).
        #[arg(long, value_name = "SLUG")]
        confirm: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum ReposCmd {
    /// List them, the primary repository first.
    List {
        /// The project (slug or id); default from `fctl projects use`.
        #[arg(short, long)]
        project: Option<String>,
    },
    /// Let agents use a repository, or change what they may do in it.
    ///
    /// Agents clone it when they need it, in sessions that start afterwards.
    Add {
        /// owner/name, or owner/* for every repository of the account the
        /// GitHub App can reach (read only). The project's repositories all
        /// belong to one account.
        repo: String,
        /// Let agents push branches and open pull requests (default: read only).
        #[arg(long)]
        write: bool,
        /// The project (slug or id); default from `fctl projects use`.
        #[arg(short, long)]
        project: Option<String>,
    },
    /// Stop agents from using a repository.
    ///
    /// Running sessions lose it when their GitHub tokens are next refreshed,
    /// within the hour.
    Remove {
        /// owner/name, or owner/*.
        repo: String,
        /// The project (slug or id); default from `fctl projects use`.
        #[arg(short, long)]
        project: Option<String>,
    },
}

fn print_repos(list: &ProjectRepoList) {
    for r in &list.repos {
        let name = match &r.name {
            Some(n) => format!("{}/{n}", r.owner),
            None => format!("{}/*", r.owner),
        };
        let access = match (r.primary, r.access, &r.name) {
            (true, ..) => "primary, read and write".to_owned(),
            (_, RepoAccess::Write, _) => "read and write".to_owned(),
            (_, RepoAccess::Read, Some(_)) => "read only".to_owned(),
            (_, RepoAccess::Read, None) => format!("read only, every repository of {}", r.owner),
        };
        println!("{:<40} {}", style::bold(&name), style::dim(&access));
    }
}

/// When a project's idle sessions stop, in words.
fn idle(s: &ProjectSettings) -> String {
    let minutes = fctl_domain::settings::idle_timeout_secs(s) / 60;
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    format!("stop after waiting {minutes} {unit} for a message; a message resumes them")
}

/// Whether a project's sessions share their package caches, in words.
fn caches(s: &ProjectSettings) -> &'static str {
    if s.package_caches {
        "sessions on each runner share what their package managers download"
    } else {
        "each session's package managers download what it needs"
    }
}

/// Whether a project's agents publish screenshots, in words.
fn screenshots(s: &ProjectSettings) -> String {
    if s.publish_screenshots {
        let days = fctl_domain::published::days(s);
        let lasts = if days == 1 {
            "24 hours".to_owned()
        } else {
            format!("{days} days")
        };
        format!("publish screenshots, at links that work for {lasts}")
    } else {
        "don't publish screenshots".to_owned()
    }
}

/// What a project's agents keep for the people and agents after them, in
/// words.
fn learning(s: &ProjectSettings) -> &'static str {
    match (s.project_memory, s.retrospectives) {
        (true, true) => "keep the project's memory and record retrospectives",
        (true, false) => "keep the project's memory and record no retrospectives",
        (false, true) => "keep no memory and record retrospectives",
        (false, false) => "keep no memory and record no retrospectives",
    }
}

/// How long a project keeps its stale memory notes, in words.
fn stale_notes(s: &ProjectSettings) -> String {
    match s.stale_note_days {
        Some(days) => format!(
            "fctl deletes stale notes once they have been stale {}",
            fctl_domain::memory::stale_days_words(days)
        ),
        None => "stale notes stay until someone deletes them".to_owned(),
    }
}

/// Whether a project's agents prove who they are, and the clouds they
/// reach, in words.
fn identity(s: &ProjectSettings) -> String {
    if !s.id_tokens {
        return "mint no identity tokens".to_owned();
    }
    let c = &s.cloud_access;
    let mut clouds = Vec::new();
    if let Some(aws) = &c.aws {
        clouds.push(format!("AWS as {}", aws.role_arn));
    }
    if let Some(gcp) = &c.gcp {
        clouds.push(match &gcp.service_account {
            Some(sa) => format!("Google Cloud as {sa}"),
            None => "Google Cloud".to_owned(),
        });
    }
    if let Some(azure) = &c.azure {
        clouds.push(format!("Azure as {}", azure.client_id));
    }
    if clouds.is_empty() {
        "prove who they are with identity tokens (fctl id-token)".to_owned()
    } else {
        format!(
            "prove who they are with identity tokens, and reach {}",
            clouds.join(", ")
        )
    }
}

/// What `fctl projects set` changes of a project's clouds: an empty value
/// takes a cloud, or one of its settings, away.
struct CloudFlags {
    aws_role: Option<String>,
    aws_region: Option<String>,
    aws_session_tags: Option<bool>,
    gcp_provider: Option<String>,
    gcp_service_account: Option<String>,
    azure_tenant: Option<String>,
    azure_client: Option<String>,
}

impl CloudFlags {
    fn any(&self) -> bool {
        self.aws_role.is_some()
            || self.aws_region.is_some()
            || self.aws_session_tags.is_some()
            || self.gcp_provider.is_some()
            || self.gcp_service_account.is_some()
            || self.azure_tenant.is_some()
            || self.azure_client.is_some()
    }

    fn apply(&self, c: &mut fctl_proto::identity::CloudAccess, slug: &str) -> Result<()> {
        use fctl_proto::identity::{AwsAccess, AzureAccess, GcpAccess};
        fn given(v: &Option<String>) -> Option<&str> {
            v.as_deref().map(str::trim)
        }
        match given(&self.aws_role) {
            Some("") => c.aws = None,
            Some(arn) => c.aws.get_or_insert_with(AwsAccess::default).role_arn = arn.to_owned(),
            None => {}
        }
        if self.aws_region.is_some() || self.aws_session_tags.is_some() {
            let Some(aws) = c.aws.as_mut() else {
                bail!("{slug}'s agents reach no AWS role: name one with --aws-role");
            };
            if let Some(region) = given(&self.aws_region) {
                aws.region = (!region.is_empty()).then(|| region.to_owned());
            }
            if let Some(on) = self.aws_session_tags {
                aws.session_tags = on;
            }
        }
        match given(&self.gcp_provider) {
            Some("") => c.gcp = None,
            Some(provider) => {
                c.gcp.get_or_insert_with(GcpAccess::default).provider = provider.to_owned();
            }
            None => {}
        }
        if let Some(sa) = given(&self.gcp_service_account) {
            let Some(gcp) = c.gcp.as_mut() else {
                bail!(
                    "{slug}'s agents reach no Google Cloud workload identity provider: name one with --gcp-provider"
                );
            };
            gcp.service_account = (!sa.is_empty()).then(|| sa.to_owned());
        }
        match (given(&self.azure_tenant), given(&self.azure_client)) {
            (_, Some("")) => c.azure = None,
            (None, None) => {}
            (tenant, client) => {
                let was = c.azure.clone().unwrap_or_default();
                let azure = AzureAccess {
                    tenant_id: tenant.map_or(was.tenant_id, str::to_owned),
                    client_id: client.map_or(was.client_id, str::to_owned),
                };
                if azure.tenant_id.is_empty() || azure.client_id.is_empty() {
                    bail!(
                        "Azure takes both the tenant (--azure-tenant) and the application's client id (--azure-client)"
                    );
                }
                c.azure = Some(azure);
            }
        }
        Ok(())
    }
}

/// `fctl projects identity`: the issuer, the subject, and what each cloud
/// needs to trust the project's agents.
fn print_identity(slug: &str, id: &fctl_proto::identity::ProjectIdentity) {
    println!("issuer:   {}", id.issuer);
    println!("keys:     {}", id.jwks_url);
    println!(
        "subject:  {} {}",
        id.subject,
        style::dim(&format!("(tokens last {} minutes)", id.lifetime_secs / 60))
    );
    if !id.enabled {
        println!(
            "\n{}",
            style::amber(&format!(
                "{slug}'s agents mint no identity tokens: turn them on with `fctl projects set -p {slug} --id-tokens on`."
            ))
        );
    }
    if let Some(aws) = &id.aws {
        println!("\n{}", style::bold("AWS"));
        println!("{}", aws.commands.trim_end());
        println!("\n{}", style::dim("trust-policy.json:"));
        println!("{}", aws.trust_policy);
    }
    if let Some(gcp) = &id.gcp {
        println!("\n{}", style::bold("Google Cloud"));
        println!("{}", gcp.commands.trim_end());
    }
    if let Some(azure) = &id.azure {
        println!("\n{}", style::bold("Azure"));
        println!("{}", azure.commands.trim_end());
    }
    if id.aws.is_none() && id.gcp.is_none() && id.azure.is_none() {
        println!(
            "\n{}",
            style::dim(&format!(
                "Services check tokens with the issuer's keys. Clouds: fctl projects set -p {slug} --aws-role, --gcp-provider or --azure-client. https://fctl.sh/docs/identity-tokens"
            ))
        );
    }
}

/// What a project's agents may do on GitHub, in words.
fn on_github(s: &ProjectSettings) -> &'static str {
    match s.github_access.unwrap_or_default() {
        GithubAccess::Push => "push, or less when a session asks",
        GithubAccess::Comment => "review and comment at most, and push nothing",
        GithubAccess::Triage => "label tickets and comment on them at most, and write nothing else",
        GithubAccess::Read => "only read",
    }
}

/// How much agents write in the descriptions of their pull requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Descriptions {
    /// A few sentences: what changed and why, and how it was verified.
    Brief,
    /// A short summary of what changed and why, and the decisions and
    /// assumptions worth confirming.
    Balanced,
    /// Everything: how it works, the choices made and the alternatives,
    /// how it was verified in detail.
    Full,
}

impl From<Descriptions> for Verbosity {
    fn from(d: Descriptions) -> Self {
        match d {
            Descriptions::Brief => Self::Brief,
            Descriptions::Balanced => Self::Balanced,
            Descriptions::Full => Self::Full,
        }
    }
}

/// How a project's agents describe their pull requests, in words.
fn descriptions(s: &ProjectSettings) -> &'static str {
    match s.pull_request_descriptions {
        Verbosity::Brief => "describe their pull requests in a few sentences",
        Verbosity::Balanced => {
            "describe their pull requests in a short summary, with what's worth confirming"
        }
        Verbosity::Full => "describe their pull requests in full",
    }
}

/// `--follow-ups`: what brings agents back, as a list, `all` or `none`.
fn follow_ups_arg(s: &str) -> std::result::Result<FollowUps, String> {
    let mut f = FollowUps::default();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "all" => f = FollowUps::ALL,
            "none" => f = FollowUps::default(),
            "comments" => f.comments = true,
            "checks" => f.checks = true,
            "closed" => f.closed = true,
            "conflicts" => f.conflicts = true,
            other => {
                return Err(format!(
                    "{other:?} isn't one: use comments, checks, closed and conflicts, all or none"
                ));
            }
        }
    }
    Ok(f)
}

/// Whether a project's agents open pull requests by themselves, and how
/// they describe them, in words.
fn pull_requests(s: &ProjectSettings) -> String {
    format!(
        "{}, and {}",
        if s.auto_pull_request {
            "open one when they finish their task"
        } else {
            "open one when someone asks for it"
        },
        descriptions(s)
    )
}

/// `--pr-instructions`: `None` for fctl's defaults, `default`; an empty
/// text for none.
fn own_rules(arg: &str) -> Option<String> {
    (!arg.trim().eq_ignore_ascii_case("default")).then(|| arg.trim().to_owned())
}

/// What a project's agents are told about pull requests and issues, in
/// words.
fn rules(s: &ProjectSettings) -> String {
    match s.pull_request_instructions() {
        None => "are told no rules for pull requests and issues".into(),
        Some(text) if text == DEFAULT_PULL_REQUEST_INSTRUCTIONS => {
            "follow fctl's rules for pull requests and issues".into()
        }
        Some(text) => format!(
            "follow the project's rules for pull requests and issues: {}",
            style::terminal_safe(&script_summary(text))
        ),
    }
}

/// The model and effort a project's agents work with, in words.
fn model(s: &ProjectSettings) -> String {
    match (s.model.as_deref(), s.effort.as_deref()) {
        (None, None) => "Claude's default model and effort".to_owned(),
        (Some(m), None) => format!("{m}, at Claude's default effort"),
        (None, Some(e)) => format!("Claude's default model, at {e} effort"),
        (Some(m), Some(e)) => format!("{m}, at {e} effort"),
    }
}

/// `--model` and `--effort`: `None` for Claude's own, `default` or `""`.
fn or_claudes(arg: &str) -> Option<String> {
    let arg = arg.trim();
    (!arg.is_empty() && !arg.eq_ignore_ascii_case("default")).then(|| arg.to_owned())
}

/// Text from a file, or from stdin for `-`.
pub(crate) fn read_text(path: &Path) -> Result<String> {
    if path == Path::new("-") {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        return Ok(text);
    }
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

/// What a project's sessions do in the Claude apps and on claude.ai, in
/// words. Both take a full Claude login.
fn claude_apps(s: &ProjectSettings) -> &'static str {
    match (s.remote_control, s.claude_ai_connectors) {
        (true, true) => {
            "on a full Claude login, sessions show up in the Claude apps and agents use the claude.ai connectors of whoever starts them"
        }
        (true, false) => {
            "on a full Claude login, sessions show up in the Claude apps; agents use no claude.ai connectors"
        }
        (false, true) => {
            "sessions stay out of the Claude apps; on a full Claude login, agents use the claude.ai connectors of whoever starts them"
        }
        (false, false) => {
            "sessions stay out of the Claude apps, and agents use no claude.ai connectors"
        }
    }
}

/// What brings a project's agents back to their pull requests, in words.
fn follow_ups(s: &ProjectSettings) -> String {
    let f = s.follow_ups;
    let reasons: Vec<&str> = [
        (f.comments, "comments that mention them"),
        (f.checks, "failed checks"),
        (f.conflicts, "conflicts with their base branch"),
        (f.closed, "being merged or closed"),
    ]
    .into_iter()
    .filter_map(|(on, what)| on.then_some(what))
    .collect();
    match reasons.as_slice() {
        [] => "don't come back to their pull requests on their own".to_owned(),
        [one] => format!("come back to their pull requests for {one}"),
        [rest @ .., last] => format!(
            "come back to their pull requests for {} and {last}",
            rest.join(", ")
        ),
    }
}

/// What the commits in a project's sessions credit, in words.
fn credit(s: &ProjectSettings) -> &'static str {
    match (s.credit_claude, s.credit_people) {
        (true, true) => "credit Claude, and whoever started the session if they set a commit email",
        (true, false) => "credit Claude alone",
        (false, true) => {
            "credit whoever started the session if they set a commit email, not Claude"
        }
        (false, false) => "credit nobody",
    }
}

/// A number, or `None` for `default`: each runner's own, or Claude's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrDefault(Option<u32>);

/// `--cpus`: a number, or `default`.
fn cpus_arg(s: &str) -> std::result::Result<OrDefault, String> {
    if s.trim().eq_ignore_ascii_case("default") {
        return Ok(OrDefault(None));
    }
    match s.trim().parse::<u32>() {
        Ok(n) if (1..=64).contains(&n) => Ok(OrDefault(Some(n))),
        _ => Err("use 1 to 64 CPUs, or default".into()),
    }
}

/// `--memory`: an amount like 16g, or `default`.
fn memory_arg(s: &str) -> std::result::Result<OrDefault, String> {
    if s.trim().eq_ignore_ascii_case("default") {
        return Ok(OrDefault(None));
    }
    fctl_domain::size::parse_memory_mb(s).map(|m| OrDefault(Some(m)))
}

/// A number of days, or `never`.
#[derive(Clone, Copy, Debug)]
pub struct OrNever(Option<u32>);

/// `--stale-note-days`: 1 to 365 days, or `never`.
fn stale_note_days_arg(s: &str) -> std::result::Result<OrNever, String> {
    use fctl_domain::memory::{MAX_STALE_DAYS, MIN_STALE_DAYS, valid_stale_days};
    if s.trim().eq_ignore_ascii_case("never") {
        return Ok(OrNever(None));
    }
    match s.trim().parse::<u32>() {
        Ok(days) if valid_stale_days(days) => Ok(OrNever(Some(days))),
        _ => Err(format!(
            "use {MIN_STALE_DAYS} to {MAX_STALE_DAYS} days, or never"
        )),
    }
}

/// `--runner-fallback`: a duration like 10m, or `never`.
fn fallback_arg(s: &str) -> std::result::Result<OrNever, String> {
    let minutes = fctl_domain::enrollment::parse_minutes(s)?;
    fctl_domain::pools::check_fallback("runner_fallback", minutes)
        .map(OrNever)
        .map_err(|e| e.message)
}

/// Where a project's sessions run, in words.
fn runners_words(s: &ProjectSettings) -> String {
    if s.runner_labels.is_empty() {
        return "on any runner of the workspace".to_owned();
    }
    let labels = fctl_domain::pools::labels_words(&s.runner_labels);
    match s.runner_fallback_minutes {
        None => format!("on runners with {labels}, and wait for one"),
        Some(m) => format!(
            "on runners with {labels}, or on any runner once they have waited {}",
            fctl_domain::enrollment::minutes(m)
        ),
    }
}

/// `--compact-window`: a number of tokens like 400k, or `default`.
fn compact_window_arg(s: &str) -> std::result::Result<OrDefault, String> {
    use fctl_domain::context;
    if s.trim().eq_ignore_ascii_case("default") {
        return Ok(OrDefault(None));
    }
    context::parse(s)
        .and_then(|t| u32::try_from(t).ok())
        .filter(|&t| context::valid(t))
        .map(|t| OrDefault(Some(t)))
        .ok_or_else(|| {
            format!(
                "use {} to {} tokens (like 400k), or default",
                context::short(context::MIN_TOKENS).to_lowercase(),
                context::short(context::MAX_TOKENS).to_lowercase()
            )
        })
}

/// `--setup-script`: the script, `@FILE`, `-` for stdin; `""` for none.
fn setup_script(arg: &str) -> Result<Option<String>> {
    let text = if arg == "-" {
        std::io::read_to_string(std::io::stdin())?
    } else if let Some(path) = arg.strip_prefix('@') {
        std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?
    } else {
        arg.to_owned()
    };
    Ok((!text.trim().is_empty()).then_some(text))
}

/// Where a project's sessions start from, in words.
fn image(s: &ProjectSettings, repo: Option<&str>) -> String {
    match (&s.image_build, s.image.as_deref()) {
        (Some(b), _) => {
            let from = repo.unwrap_or("the project's repository");
            let context = match &b.context {
                Some(c) if !b.is_devcontainer() => format!(" (in {c}/)"),
                _ => String::new(),
            };
            format!(
                "an image built from {from}'s {}{context}, on runners that build images from {from}",
                b.file
            )
        }
        (None, Some(i)) if !fctl_domain::image::means_default(i) => {
            format!("{i}, on runners that allow it")
        }
        _ => "each runner's own image".into(),
    }
}

/// A sandbox's size as a project sets it, in words.
fn sandbox(s: &ProjectSettings) -> String {
    let cpus = s.cpus.map(fctl_domain::size::cpus);
    let memory = s
        .memory_mb
        .map(|m| format!("{} of memory", fctl_domain::size::memory(m.into())));
    match (cpus, memory) {
        (None, None) => "each runner's default size".into(),
        (Some(c), None) => format!("{c} and the runner's default memory"),
        (None, Some(m)) => format!("the runner's default CPUs and {m}"),
        (Some(c), Some(m)) => format!("{c} and {m}"),
    }
}

/// The first line of a setup script, and how many more it has.
fn script_summary(script: &str) -> String {
    let lines: Vec<&str> = script.lines().filter(|l| !l.trim().is_empty()).collect();
    match lines.as_slice() {
        [] => "none".into(),
        [one] => one.trim().to_owned(),
        [first, rest @ ..] => {
            let more = if rest.len() == 1 { "line" } else { "lines" };
            format!("{} (and {} more {more})", first.trim(), rest.len())
        }
    }
}

async fn repos(api: &fctl_client::Api, cmd: ReposCmd, json: bool) -> Result<()> {
    let list = match cmd {
        ReposCmd::List { project } => {
            let project = super::sessions::project_or_default(project)?;
            let list = api.project_repos(&project).await?;
            if !json && list.repos.is_empty() {
                println!(
                    "{project} has no repositories. Add one with `fctl projects repos add owner/name -p {project}`."
                );
                return Ok(());
            }
            list
        }
        ReposCmd::Add {
            repo,
            write,
            project,
        } => {
            let project = super::sessions::project_or_default(project)?;
            let req = AddProjectRepoRequest {
                repo,
                access: Some(if write {
                    RepoAccess::Write
                } else {
                    RepoAccess::Read
                }),
            };
            api.add_project_repo(&project, &req).await?
        }
        ReposCmd::Remove { repo, project } => {
            let project = super::sessions::project_or_default(project)?;
            let (owner, name) =
                fctl_domain::repos::parse(&repo).map_err(|e| anyhow::anyhow!(e.message))?;
            api.remove_project_repo(&project, &owner, name.as_deref())
                .await?
        }
    };
    if json {
        return style::print_json(&list);
    }
    print_repos(&list);
    Ok(())
}

/// Projects, one a line, under their workspaces when there are several, in
/// the order they come (yours, from the control plane).
fn print_projects(projects: Vec<Project>) {
    let mut workspaces: Vec<String> = Vec::new();
    for p in &projects {
        let id = p
            .workspace
            .as_ref()
            .map(|w| w.id.to_string())
            .unwrap_or_default();
        if !workspaces.contains(&id) {
            workspaces.push(id);
        }
    }
    let several = workspaces.len() > 1;
    let mut projects = projects;
    // Together under each, should a control plane send them mixed.
    projects.sort_by_key(|p| {
        let id = p
            .workspace
            .as_ref()
            .map(|w| w.id.to_string())
            .unwrap_or_default();
        workspaces.iter().position(|w| *w == id)
    });
    let mut last: Option<String> = None;
    for p in projects {
        if several {
            let w = p
                .workspace
                .as_ref()
                .map(|w| w.name.clone())
                .unwrap_or_default();
            if last.as_deref() != Some(w.as_str()) {
                if last.is_some() {
                    println!();
                }
                println!("{}", style::dim(&w));
                last = Some(w);
            }
        }
        let repo =
            fctl_domain::repos::summary(p.repo.as_ref(), p.other_repos, p.all_repos_of.as_deref())
                .unwrap_or_else(|| "no repository".into());
        let active = if p.active_sessions > 0 {
            style::accent(&format!("{} active", p.active_sessions))
        } else {
            style::dim("idle")
        };
        println!(
            "{:<24} {:<40} {}  {}",
            style::bold(&p.slug),
            style::dim(&repo),
            active,
            style::dim(&match p.total_sessions {
                1 => "1 session".to_owned(),
                n => format!("{n} sessions"),
            })
        );
    }
}

pub async fn run(server: Option<&str>, cmd: ProjectsCmd, json: bool) -> Result<()> {
    let api = config::api(server)?;
    match cmd {
        ProjectsCmd::List { workspace } => {
            let list = match &workspace {
                Some(w) => api.workspace_projects(w).await?,
                None => api.projects().await?,
            };
            if json {
                return style::print_json(&list);
            }
            if list.projects.is_empty() {
                println!(
                    "No projects yet. Create one with `fctl projects create <name> --repo owner/name`."
                );
            }
            print_projects(list.projects);
        }
        ProjectsCmd::Order {
            projects,
            workspace,
        } => {
            let workspace = match workspace {
                Some(w) => w,
                None => {
                    let first = projects.first().map(String::as_str).unwrap_or_default();
                    api.project(first)
                        .await?
                        .workspace
                        .map(|w| w.id.to_string())
                        .context("That project has no workspace: pass --workspace")?
                }
            };
            api.update_membership(
                &workspace,
                &UpdateMembershipRequest {
                    project_order: Some(projects),
                    ..Default::default()
                },
            )
            .await?;
            let list = api.workspace_projects(&workspace).await?;
            if json {
                return style::print_json(&list);
            }
            print_projects(list.projects);
        }
        ProjectsCmd::Show {
            project,
            pr_instructions,
        } => {
            let p = api.project(&project).await?;
            if pr_instructions {
                let text = p.settings.pull_request_instructions();
                if json {
                    // What agents are told (`null`: nothing), and whether
                    // it is fctl's defaults.
                    return style::print_json(&serde_json::json!({
                        "text": text,
                        "defaults": p.settings.pull_request_instructions.is_none(),
                    }));
                }
                if let Some(text) = text {
                    println!("{}", style::terminal_safe(text));
                }
                return Ok(());
            }
            if json {
                return style::print_json(&p);
            }
            println!(
                "{} {}",
                style::bold(&p.name),
                style::dim(&format!("({})", p.slug))
            );
            if let Some(d) = &p.description {
                println!("{d}");
            }
            if let Some(w) = &p.workspace {
                println!("in:      {} ({})", w.name, w.slug);
            }
            println!("icon:    {}", icon_line(p.icon.as_ref()));
            println!(
                "repo:    {}",
                p.repo
                    .as_ref()
                    .map(|r| r.full_name())
                    .unwrap_or_else(|| "—".into())
            );
            let others: Vec<String> = api
                .project_repos(p.id.as_str())
                .await?
                .repos
                .into_iter()
                .filter(|r| !r.primary)
                .map(|r| {
                    let access = match r.access {
                        RepoAccess::Write => "read and write",
                        RepoAccess::Read => "read only",
                    };
                    format!(
                        "{}/{} ({access})",
                        r.owner,
                        r.name.as_deref().unwrap_or("*")
                    )
                })
                .collect();
            if !others.is_empty() {
                println!("also:    {}", others.join(", "));
            }
            println!("branch:  {}", p.default_branch);
            let repo = p.repo.as_ref().map(|r| r.full_name());
            println!("image:   {}", image(&p.settings, repo.as_deref()));
            println!("size:    {}", sandbox(&p.settings));
            println!(
                "setup:   {}",
                script_summary(p.settings.setup_script.as_deref().unwrap_or_default())
            );
            println!("caches:  {}", caches(&p.settings));
            if !p.settings.env.is_empty() {
                let keys: Vec<&str> = p.settings.env.keys().map(String::as_str).collect();
                println!("env:     {}", keys.join(", "));
            }
            println!("idle:    sessions {}", idle(&p.settings));
            println!("runners: sessions run {}", runners_words(&p.settings));
            println!("agents:  {}", learning(&p.settings));
            if let Some(text) = p.settings.instructions.as_deref() {
                println!(
                    "         are told: {}",
                    style::terminal_safe(&script_summary(text))
                );
            }
            println!("memory:  {}", stale_notes(&p.settings));
            println!("model:   {}", model(&p.settings));
            println!("context: {}", fctl_domain::context::describe(&p.settings));
            println!("claude:  {}", claude_apps(&p.settings));
            println!("github:  agents {}", on_github(&p.settings));
            println!("identity: agents {}", identity(&p.settings));
            println!("prs:     agents {}", pull_requests(&p.settings));
            println!("         and {}", rules(&p.settings));
            println!("tickets: {}", tickets(&p.settings));
            println!("follow:  agents {}", follow_ups(&p.settings));
            println!("role:    {}", p.role.map(|r| r.as_str()).unwrap_or("—"));
            println!("{}", style::dim(&format!("{}/p/{}", api.base(), p.slug)));
        }
        ProjectsCmd::Create {
            name,
            workspace,
            repo,
            new_repo,
            owner,
            public,
            slug,
            description,
            icon,
            connectors,
            no_connectors: _,
        } => {
            let icon = icon.apply(None)?.filter(|i| !i.name.is_empty());
            let req = CreateProjectRequest {
                workspace: workspace.or_else(|| config::CliConfig::load().workspace),
                name,
                slug,
                description,
                repo,
                create_repo: new_repo.map(|n| CreateRepoRequest {
                    name: n,
                    private: !public,
                    description: None,
                    owner,
                }),
                default_branch: None,
                // Whole settings: follow-ups as new projects start, all on.
                settings: connectors.then(|| ProjectSettings {
                    claude_ai_connectors: true,
                    follow_ups: FollowUps::ALL,
                    ..Default::default()
                }),
                icon,
            };
            let p = api.create_project(&req).await?;
            if json {
                return style::print_json(&p);
            }
            println!(
                "{} Created {} {}",
                style::accent("✓"),
                style::bold(&p.slug),
                style::dim(&format!("{}/p/{}", api.base(), p.slug))
            );
        }
        ProjectsCmd::Repos(cmd) => repos(&api, cmd, json).await?,
        ProjectsCmd::Members(args) => super::project_members::run(&api, args, json).await?,
        ProjectsCmd::Secrets(args) => super::project_secrets::run(&api, args, json).await?,
        ProjectsCmd::Set {
            project,
            name,
            description,
            icon,
            default_branch,
            model: new_model,
            effort,
            compact_window,
            instructions,
            instructions_file,
            auto_pull_request,
            remote_control,
            connectors,
            credit_people,
            credit_claude,
            idle_timeout,
            runners,
            runner_fallback,
            publish_screenshots,
            screenshot_days,
            project_memory,
            stale_note_days,
            retrospectives,
            github,
            pr_descriptions,
            pr_instructions,
            pr_instructions_file,
            follow_ups: new_follow_ups,
            tickets,
            tickets_repo,
            linear_team,
            linear_project,
            linear_start,
            linear_review,
            linear_done,
            explore_label,
            image: new_image,
            build,
            build_context,
            setup_script: script,
            package_caches,
            env,
            unset_env,
            cpus,
            memory,
            id_tokens,
            aws_role,
            aws_region,
            aws_session_tags,
            gcp_provider,
            gcp_service_account,
            azure_tenant,
            azure_client,
        } => {
            let project = super::sessions::project_or_default(project)?;
            let p = api.project(&project).await?;
            let new_icon = icon.apply(p.icon.as_ref())?;
            let clouds = CloudFlags {
                aws_role,
                aws_region,
                aws_session_tags,
                gcp_provider,
                gcp_service_account,
                azure_tenant,
                azure_client,
            };
            // An update replaces all settings: send the others as they are.
            let mut settings = p.settings.clone();
            if let Some(i) = &new_image {
                settings.image = (!i.trim().is_empty()).then(|| i.trim().to_owned());
                settings.image_build = None;
            }
            if let Some(file) = &build {
                settings.image_build = (!file.trim().is_empty()).then(|| {
                    let file = file.trim().to_owned();
                    // A devcontainer.json says where it builds.
                    let context = settings
                        .image_build
                        .as_ref()
                        .and_then(|b| b.context.clone())
                        .filter(|_| !file.to_ascii_lowercase().ends_with(".json"));
                    ImageBuild { file, context }
                });
                if settings.image_build.is_some() {
                    settings.image = None;
                }
            }
            if let Some(dir) = &build_context {
                let Some(b) = settings.image_build.as_mut() else {
                    bail!(
                        "{} builds no image: name its Dockerfile with --build",
                        p.slug
                    );
                };
                b.context = (!dir.trim().is_empty()).then(|| dir.trim().to_owned());
            }
            if let Some(m) = &new_model {
                settings.model = or_claudes(m);
            }
            if let Some(e) = &effort {
                settings.effort = or_claudes(e);
            }
            if let Some(OrDefault(t)) = compact_window {
                settings.compact_window = t;
            }
            let instructions = match &instructions_file {
                Some(path) => Some(read_text(path)?),
                None => instructions,
            };
            if let Some(text) = &instructions {
                settings.instructions = (!text.trim().is_empty()).then(|| text.clone());
            }
            if let Some(on) = auto_pull_request {
                settings.auto_pull_request = on;
            }
            if let Some(on) = remote_control {
                settings.remote_control = on;
            }
            if let Some(on) = connectors {
                settings.claude_ai_connectors = on;
            }
            if let Some(arg) = &script {
                settings.setup_script = setup_script(arg)?;
            }
            if let Some(on) = package_caches {
                settings.package_caches = on;
            }
            for pair in &env {
                let Some((k, v)) = pair.split_once('=') else {
                    bail!("--env takes KEY=VALUE, not {pair}");
                };
                settings.env.insert(k.trim().to_owned(), v.to_owned());
            }
            for k in &unset_env {
                settings.env.remove(k.trim());
            }
            if let Some(OrDefault(c)) = cpus {
                settings.cpus = c;
            }
            if let Some(OrDefault(m)) = memory {
                settings.memory_mb = m;
            }
            if let Some(on) = id_tokens {
                settings.id_tokens = on;
            }
            clouds.apply(&mut settings.cloud_access, &p.slug)?;
            if let Some(on) = credit_people {
                settings.credit_people = on;
            }
            if let Some(on) = credit_claude {
                settings.credit_claude = on;
            }
            if idle_timeout.is_some() {
                settings.idle_timeout_minutes = idle_timeout;
            }
            if let Some(labels) = &runners {
                settings.runner_labels = labels
                    .iter()
                    .map(|l| l.trim().to_owned())
                    .filter(|l| !l.is_empty())
                    .collect();
            }
            if let Some(OrNever(minutes)) = runner_fallback {
                settings.runner_fallback_minutes = minutes;
            }
            if let Some(on) = publish_screenshots {
                settings.publish_screenshots = on;
            }
            if let Some(days) = screenshot_days {
                settings.screenshot_days = Some(days);
            }
            if let Some(on) = project_memory {
                settings.project_memory = on;
            }
            if let Some(OrNever(days)) = stale_note_days {
                settings.stale_note_days = days;
            }
            if let Some(on) = retrospectives {
                settings.retrospectives = on;
            }
            if let Some(g) = github {
                settings.github_access = Some(g.into());
            }
            if let Some(d) = pr_descriptions {
                settings.pull_request_descriptions = d.into();
            }
            let pr_instructions = match &pr_instructions_file {
                Some(path) => Some(read_text(path)?),
                None => pr_instructions,
            };
            if let Some(text) = &pr_instructions {
                settings.pull_request_instructions = own_rules(text);
            }
            if let Some(f) = new_follow_ups {
                settings.follow_ups = f;
            }
            let tracker_changed = tickets.is_some()
                || tickets_repo.is_some()
                || linear_team.is_some()
                || !linear_project.is_empty()
                || linear_start.is_some()
                || linear_review.is_some()
                || linear_done.is_some()
                || explore_label.is_some();
            if tracker_changed {
                settings.tickets = tracker(
                    &api,
                    &p,
                    settings.tickets.clone(),
                    TrackerChange {
                        tracker: tickets,
                        repo: tickets_repo,
                        teams: linear_team,
                        projects: linear_project,
                        start: linear_start,
                        review: linear_review,
                        done: linear_done,
                        explore_label,
                    },
                )
                .await?;
            }
            // The settings only when they change: sent, they replace the
            // stored ones, so a rename would undo what someone changed since
            // they were read.
            let settings_changed = settings != p.settings;
            let p = api
                .update_project(
                    p.id.as_str(),
                    &UpdateProjectRequest {
                        name: name.clone(),
                        description: description.clone(),
                        icon: new_icon.clone(),
                        default_branch: default_branch.clone(),
                        settings: settings_changed.then_some(settings),
                        ..Default::default()
                    },
                )
                .await?;
            if json {
                return style::print_json(&p);
            }
            if name.is_some() {
                println!(
                    "{} Name of {}: {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    style::terminal_safe(&p.name)
                );
            }
            if new_icon.is_some() {
                println!(
                    "{} Icon of {}: {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    icon_line(p.icon.as_ref())
                );
            }
            if description.is_some() {
                println!(
                    "{} Description of {}: {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    p.description
                        .as_deref()
                        .map_or("none".into(), style::terminal_safe)
                );
            }
            if default_branch.is_some() {
                println!(
                    "{} New sessions in {} start from the {} branch",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    p.default_branch
                );
            }
            if new_model.is_some() || effort.is_some() {
                println!(
                    "{} Agents in {} work with {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    model(&p.settings)
                );
            }
            if compact_window.is_some() {
                println!(
                    "{} In {}'s sessions, {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    fctl_domain::context::describe(&p.settings)
                );
            }
            if instructions.is_some() {
                println!(
                    "{} Agents in {} are told {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    match p.settings.instructions.as_deref() {
                        Some(text) =>
                            format!("this: {}", style::terminal_safe(&script_summary(text))),
                        None => "nothing besides fctl's own instructions".to_owned(),
                    }
                );
            }
            if auto_pull_request.is_some() {
                println!(
                    "{} Agents in {} {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    if p.settings.auto_pull_request {
                        "open a pull request when they finish their task"
                    } else {
                        "open pull requests when someone asks for them"
                    }
                );
            }
            if remote_control.is_some() || connectors.is_some() {
                println!(
                    "{} In {}, {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    claude_apps(&p.settings)
                );
            }
            if credit_people.is_some() || credit_claude.is_some() {
                println!(
                    "{} Commits in {}'s sessions {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    credit(&p.settings)
                );
            }
            if idle_timeout.is_some() {
                println!(
                    "{} Sessions in {} {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    idle(&p.settings)
                );
            }
            if runners.is_some() || runner_fallback.is_some() {
                println!(
                    "{} Sessions in {} run {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    runners_words(&p.settings)
                );
            }
            if new_image.is_some() || build.is_some() || build_context.is_some() {
                let repo = p.repo.as_ref().map(|r| r.full_name());
                println!(
                    "{} Sessions in {} start from {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    image(&p.settings, repo.as_deref())
                );
            }
            if cpus.is_some() || memory.is_some() {
                println!(
                    "{} Sandboxes in {} get {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    sandbox(&p.settings)
                );
            }
            if script.is_some() {
                println!(
                    "{} Setup script of {}: {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    script_summary(p.settings.setup_script.as_deref().unwrap_or_default())
                );
            }
            if package_caches.is_some() {
                println!(
                    "{} In {}, {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    caches(&p.settings)
                );
            }
            if id_tokens.is_some() || clouds.any() {
                println!(
                    "{} Agents in {} {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    identity(&p.settings)
                );
                if clouds.any() && p.settings.id_tokens {
                    println!(
                        "{}",
                        style::dim(&format!(
                            "What each cloud needs to trust them: fctl projects identity -p {}",
                            p.slug
                        ))
                    );
                }
            }
            if !env.is_empty() || !unset_env.is_empty() {
                let keys: Vec<&str> = p.settings.env.keys().map(String::as_str).collect();
                println!(
                    "{} Environment of {}: {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    if keys.is_empty() {
                        "no variables".to_owned()
                    } else {
                        keys.join(", ")
                    }
                );
            }
            if publish_screenshots.is_some() || screenshot_days.is_some() {
                println!(
                    "{} Agents in {} {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    screenshots(&p.settings)
                );
                if p.settings.publish_screenshots
                    && !api.instance().await?.features.publish_screenshots
                {
                    println!(
                        "{}",
                        style::amber(
                            "This instance's admins don't allow it yet: `fctl admin set --publish-screenshots on`."
                        )
                    );
                }
            }
            if project_memory.is_some() || retrospectives.is_some() {
                println!(
                    "{} Agents in {} {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    learning(&p.settings)
                );
            }
            if stale_note_days.is_some() {
                println!(
                    "{} In {}'s memory, {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    stale_notes(&p.settings)
                );
            }
            if github.is_some() {
                println!(
                    "{} Agents in {} {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    on_github(&p.settings)
                );
            }
            if pr_descriptions.is_some() {
                println!(
                    "{} Agents in {} {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    descriptions(&p.settings)
                );
            }
            if pr_instructions.is_some() {
                println!(
                    "{} Agents in {} {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    rules(&p.settings)
                );
            }
            if new_follow_ups.is_some() {
                println!(
                    "{} Agents in {} {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    follow_ups(&p.settings)
                );
                if p.settings.follow_ups.any() {
                    println!(
                        "{}",
                        style::dim(
                            "Only for pull requests fctl's agents opened, on the Claude subscription each session ran on."
                        )
                    );
                    if !api.instance().await?.features.github_webhook {
                        println!(
                            "{}",
                            style::amber(
                                "This instance takes no GitHub webhooks, so nothing brings them back yet: its admins set GITHUB_WEBHOOK_SECRET."
                            )
                        );
                    }
                }
            }
            if tracker_changed {
                let t = api.project_tickets(p.id.as_str()).await?;
                println!(
                    "{} Agents in {} use {}",
                    style::accent("✓"),
                    style::bold(&p.slug),
                    style::terminal_safe(&t.scope)
                );
                if let Some(problem) = &t.problem {
                    println!("{}", style::amber(&style::terminal_safe(problem)));
                }
            }
            if settings_changed {
                println!(
                    "{}",
                    style::dim("Sessions take the change when they next start or resume.")
                );
            }
        }
        ProjectsCmd::Identity { project } => {
            let project = super::sessions::project_or_default(project)?;
            let p = api.project(&project).await?;
            let id = api.project_identity(p.id.as_str()).await?;
            if json {
                return style::print_json(&id);
            }
            print_identity(&p.slug, &id);
        }
        ProjectsCmd::Slack {
            project,
            read_channels,
            events,
            kinds,
            team,
        } => {
            let project = super::sessions::project_or_default(project)?;
            let p = api.project(&project).await?;
            let mut slack = p.settings.slack.clone();
            if let Some(on) = read_channels {
                slack.read_channels = on;
            }
            match events.as_deref().map(str::trim) {
                Some("none" | "") => slack.events = None,
                Some(named) => {
                    let workspace = p
                        .workspace
                        .as_ref()
                        .context("the project belongs to no workspace")?;
                    let l = api.workspace_slack(workspace.id.as_str()).await?;
                    let c = super::workspaces::pick_slack(
                        &l.connections,
                        team.as_deref(),
                        &workspace.name,
                    )?;
                    let bare = named.trim_start_matches('#');
                    let (channel, channel_name) = if fctl_domain::slack::is_id(bare) {
                        (bare.to_owned(), bare.to_owned())
                    } else {
                        let found = api
                            .slack_channels(
                                workspace.id.as_str(),
                                &c.team,
                                Some(bare),
                                Some(p.id.as_str()),
                            )
                            .await?;
                        let ch = found
                            .channels
                            .iter()
                            .find(|ch| ch.name.eq_ignore_ascii_case(bare))
                            .with_context(|| {
                                format!(
                                    "{} has no public channel called #{bare}: give a private one's ID (C…) instead",
                                    c.name
                                )
                            })?;
                        (ch.id.clone(), ch.name.clone())
                    };
                    let kinds = match (&kinds, &slack.events) {
                        (Some(k), _) => k.clone(),
                        (None, Some(e)) => e.kinds.clone(),
                        (None, None) => Vec::new(),
                    };
                    slack.events = Some(fctl_proto::slack::SlackEvents {
                        team: c.team.clone(),
                        channel,
                        channel_name,
                        kinds,
                    });
                }
                None => {
                    if let Some(k) = &kinds {
                        let Some(e) = slack.events.as_mut() else {
                            bail!(
                                "{} posts no events to Slack: choose the channel with --events",
                                p.slug
                            );
                        };
                        e.kinds = k.clone();
                    }
                }
            }
            if let Some(e) = &slack.events {
                for k in &e.kinds {
                    if fctl_domain::hooks::Kind::parse(k).is_none() {
                        bail!(
                            "fctl has no event called {k} (`fctl projects slack --help` lists them)"
                        );
                    }
                }
            }
            let p = if slack != p.settings.slack {
                let mut settings = p.settings.clone();
                settings.slack = slack;
                api.update_project(
                    p.id.as_str(),
                    &UpdateProjectRequest {
                        settings: Some(settings),
                        ..Default::default()
                    },
                )
                .await?
            } else {
                p
            };
            if json {
                return style::print_json(&p.settings.slack);
            }
            print_slack(&p);
        }
        ProjectsCmd::Tickets { project } => {
            let project = super::sessions::project_or_default(project)?;
            let t = api.project_tickets(&project).await?;
            if json {
                return style::print_json(&t);
            }
            println!("{}", style::bold(&style::terminal_safe(&t.scope)));
            println!(
                "{}",
                style::dim(match t.via {
                    fctl_proto::tickets::TicketsVia::Gh => "Agents reach it with gh.",
                    fctl_proto::tickets::TicketsVia::Fctl =>
                        "Agents reach it with `fctl ticket`, through fctl.",
                    fctl_proto::tickets::TicketsVia::Nothing => "Agents reach no tracker.",
                })
            );
            if let Some(problem) = &t.problem {
                println!("{}", style::amber(&style::terminal_safe(problem)));
            }
            if let (Some(l), Some(linked)) = (&t.linear, t.linked) {
                // As people find fctl's app there.
                let app = l.app_name.as_deref().unwrap_or("fctl");
                let handle = l.app_handle.as_deref().unwrap_or("fctl");
                println!(
                    "{}",
                    style::dim(&style::terminal_safe(&format!(
                        "Linear workspace {} (linear.app/{}): assign issues to {app} there, or mention @{handle}. {}",
                        l.name,
                        l.url_key,
                        if linked {
                            "Your Linear account is linked, so they start sessions as you."
                        } else {
                            "Link your Linear account first: `fctl account linear connect`."
                        }
                    )))
                );
            }
            if !t.recent.is_empty() {
                println!();
                for r in &t.recent {
                    println!(
                        "{:<10} #{:<5} {}  {}",
                        style::bold(&style::terminal_safe(&r.ticket.key)),
                        r.session.number,
                        style::terminal_safe(&r.session.title),
                        style::status(r.status)
                    );
                }
            }
        }
        ProjectsCmd::Use { project } => {
            let p = api.project(&project).await?;
            let mut cfg = config::CliConfig::load();
            cfg.project = Some(p.slug.clone());
            cfg.save()?;
            println!("Using {} by default", style::bold(&p.slug));
        }
        ProjectsCmd::Delete { project, confirm } => {
            let p = api.project(&project).await?;
            if p.active_sessions > 0 {
                bail!(
                    "stop the project's {} running session(s) first",
                    p.active_sessions
                );
            }
            let typed = match confirm {
                Some(slug) => slug,
                None => {
                    if !std::io::stdin().is_terminal() {
                        bail!(
                            "pass --confirm {} to delete the project without a terminal",
                            p.slug
                        );
                    }
                    println!(
                        "{} deletes {} and its {} session(s) with their transcripts.",
                        style::red("This cannot be undone:"),
                        style::bold(&p.name),
                        p.total_sessions
                    );
                    if let Some(r) = &p.repo {
                        println!("The repository {} on GitHub stays.", r.full_name());
                    }
                    print!("Type the project's slug ({}) to confirm: ", p.slug);
                    std::io::stdout().flush()?;
                    let mut line = String::new();
                    std::io::stdin().lock().read_line(&mut line)?;
                    line.trim().to_owned()
                }
            };
            if typed.trim() != p.slug {
                bail!("that is not the project's slug; nothing was deleted");
            }
            let done = api.delete_project(p.id.as_str()).await?;
            if json {
                return style::print_json(&done);
            }
            println!("Deleted {}", style::bold(&p.name));
            let mut cfg = config::CliConfig::load();
            if cfg.project.as_deref() == Some(p.slug.as_str()) {
                cfg.project = None;
                cfg.save()?;
            }
        }
    }
    Ok(())
}

/// A project's ticket tracker in a few words.
fn tickets(s: &ProjectSettings) -> String {
    use fctl_proto::session::Tracker;
    let t = &s.tickets;
    match t.tracker {
        Tracker::None => "none: agents use no ticket tracker".to_owned(),
        Tracker::Github => match &t.repo {
            Some(r) => format!("GitHub issues of {}", r.full_name()),
            None => "GitHub issues of the repositories agents write to".to_owned(),
        },
        Tracker::Linear => match &t.linear {
            Some(l) => fctl_domain::tickets::linear_scope(l, None),
            None => "Linear, without a team yet".to_owned(),
        },
    }
}

/// What a project does with Slack, in two lines.
fn print_slack(p: &Project) {
    let s = &p.settings.slack;
    println!(
        "{} {}",
        style::bold(&p.slug),
        if s.read_channels {
            "Agents read the channels the workspace's admins made readable, besides their own thread."
        } else {
            "Agents read their own thread alone."
        }
    );
    match &s.events {
        Some(e) => {
            let kinds: Vec<&str> = if e.kinds.is_empty() {
                fctl_proto::slack::SlackEvents::DEFAULT.to_vec()
            } else {
                e.kinds.iter().map(String::as_str).collect()
            };
            println!(
                "  Events to #{}: {}",
                style::terminal_safe(&e.channel_name),
                kinds.join(", ")
            );
        }
        None => println!("  {}", style::dim("Posts no events to Slack's channels.")),
    }
}

/// A ticket tracker, as `--tickets` names it.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum TrackerArg {
    None,
    Github,
    Linear,
}

/// What `fctl projects set` changes of a project's tracker.
struct TrackerChange {
    tracker: Option<TrackerArg>,
    repo: Option<String>,
    /// Linear's teams by their keys, comma-separated.
    teams: Option<String>,
    /// Linear projects, as `--linear-project` names them.
    projects: Vec<String>,
    start: Option<bool>,
    review: Option<bool>,
    done: Option<bool>,
    explore_label: Option<String>,
}

/// A project's tracker with `c`'s changes, the Linear team looked up by its
/// key in the workspace's Linear workspace.
async fn tracker(
    api: &fctl_client::Api,
    p: &Project,
    mut t: fctl_proto::session::Tickets,
    c: TrackerChange,
) -> Result<fctl_proto::session::Tickets> {
    use fctl_proto::session::{LinearTeamChoice, LinearTickets, RepoRef, Tracker};
    if let Some(tr) = c.tracker {
        t.tracker = match tr {
            TrackerArg::None => Tracker::None,
            TrackerArg::Github => Tracker::Github,
            TrackerArg::Linear => Tracker::Linear,
        };
    }
    if let Some(r) = c.repo.as_deref().map(str::trim) {
        t.repo = if r.eq_ignore_ascii_case("all") {
            None
        } else {
            Some(RepoRef::parse(r).context("--tickets-repo takes owner/name, or all")?)
        };
    }
    if c.teams.is_some() || !c.projects.is_empty() {
        let Some(w) = p.workspace.as_ref() else {
            bail!("{} belongs to no workspace", p.slug);
        };
        let l = api.workspace_linear(w.id.as_str()).await?;
        let conn = match (l.connections.as_slice(), &t.linear) {
            (_, Some(current)) if c.teams.is_none() => l
                .connections
                .iter()
                .find(|x| x.organization == current.organization)
                .context("the project's Linear workspace isn't connected any more")?,
            ([only], _) => only,
            ([], _) => bail!(
                "{} works in no Linear workspace yet: `fctl workspaces linear connect -w {}`",
                w.name,
                w.slug
            ),
            (several, _) => several
                .iter()
                .find(|x| t.linear.as_ref().is_some_and(|l| l.organization == x.organization))
                .context("the workspace works in several Linear workspaces: connect only the one, or choose in the project's settings, under Tickets")?,
        };
        let teams = api.linear_teams(w.id.as_str(), &conn.organization).await?;
        let current = t
            .linear
            .clone()
            .filter(|l| l.organization == conn.organization);
        let now: Vec<LinearTeamChoice> = current
            .as_ref()
            .map(LinearTickets::teams)
            .unwrap_or_default();
        let chosen = linear_teams(&teams.teams, c.teams.as_deref(), &now, &conn.name)?;
        // Teams it keeps keep their Linear projects, unless named.
        let mut projects: Vec<Option<String>> = chosen
            .iter()
            .map(|team| {
                now.iter()
                    .find(|n| n.team == team.id)
                    .and_then(|n| n.project.clone())
            })
            .collect();
        for arg in &c.projects {
            let (i, project) = linear_project(&chosen, arg)?;
            for i in i {
                projects[i] = project.clone();
            }
        }
        let base = current.unwrap_or_else(|| LinearTickets {
            organization: conn.organization.clone(),
            team: String::new(),
            team_key: None,
            team_name: None,
            project: None,
            project_name: None,
            more_teams: None,
            move_started: None,
            move_review: None,
            move_done: None,
            explore_label: None,
        });
        let choices = chosen
            .iter()
            .zip(projects)
            .map(|(team, project)| LinearTeamChoice {
                team: team.id.clone(),
                team_key: Some(team.key.clone()),
                team_name: Some(team.name.clone()),
                project_name: project
                    .as_ref()
                    .and_then(|id| team.projects.iter().find(|x| &x.id == id))
                    .map(|x| x.name.clone()),
                project,
            })
            .collect();
        t.linear = base.with_teams(choices);
    }
    if c.start.is_some() || c.review.is_some() || c.done.is_some() || c.explore_label.is_some() {
        let Some(l) = t.linear.as_mut() else {
            bail!("choose the project's Linear team first, with --linear-team");
        };
        if let Some(on) = c.start {
            l.move_started = Some(on);
        }
        if let Some(on) = c.review {
            l.move_review = Some(on);
        }
        if let Some(on) = c.done {
            l.move_done = Some(on);
        }
        if let Some(label) = c.explore_label {
            l.explore_label = Some(label);
        }
    }
    Ok(t)
}

/// The teams `--linear-team` names, by their keys or names, among those
/// fctl's app reaches (`all`): without it, the project's teams `now`.
fn linear_teams<'a>(
    all: &'a [fctl_proto::tickets::LinearTeam],
    named: Option<&str>,
    now: &[fctl_proto::session::LinearTeamChoice],
    workspace: &str,
) -> Result<Vec<&'a fctl_proto::tickets::LinearTeam>> {
    let mut out: Vec<&fctl_proto::tickets::LinearTeam> = Vec::new();
    let Some(named) = named else {
        if now.is_empty() {
            bail!("choose the team first, with --linear-team");
        }
        for n in now {
            out.push(all.iter().find(|x| x.id == n.team).with_context(|| {
                format!(
                    "fctl's app no longer reaches {}: choose the project's teams again with --linear-team",
                    n.label()
                )
            })?);
        }
        return Ok(out);
    };
    for key in named.split(',').map(str::trim).filter(|k| !k.is_empty()) {
        let team = all
            .iter()
            .find(|x| x.key.eq_ignore_ascii_case(key) || x.name.eq_ignore_ascii_case(key))
            .with_context(|| {
                format!(
                    "fctl's app reaches no team {key} in {workspace}: `fctl workspaces linear teams` lists them"
                )
            })?;
        if out.iter().any(|t| t.id == team.id) {
            bail!("--linear-team names {} twice", team.key);
        }
        out.push(team);
    }
    if out.is_empty() {
        bail!("--linear-team takes the keys of the project's teams, like ENG or ENG,DES");
    }
    if out.len() > fctl_domain::tickets::MAX_TEAMS {
        bail!(
            "a project takes the tickets of {} Linear teams at most",
            fctl_domain::tickets::MAX_TEAMS
        );
    }
    Ok(out)
}

/// What `--linear-project` says: which of the `chosen` teams it narrows
/// (by their places there), and to which of its open Linear projects
/// (`None` for all of the team's issues). `DES:Website` names the team;
/// `Website` finds the team that has it; `all` alone is every team's.
fn linear_project(
    chosen: &[&fctl_proto::tickets::LinearTeam],
    arg: &str,
) -> Result<(Vec<usize>, Option<String>)> {
    let arg = arg.trim();
    let named = arg.split_once(':').and_then(|(key, name)| {
        let i = chosen
            .iter()
            .position(|t| t.key.eq_ignore_ascii_case(key.trim()))?;
        Some((i, name.trim()))
    });
    let find = |i: usize, name: &str| -> Result<Option<String>> {
        let team = chosen[i];
        if name.eq_ignore_ascii_case("all") {
            return Ok(None);
        }
        team.projects
            .iter()
            .find(|x| x.name.eq_ignore_ascii_case(name))
            .map(|x| Some(x.id.clone()))
            .with_context(|| format!("{} has no open project called {name}", team.key))
    };
    let having: Vec<usize> = (0..chosen.len())
        .filter(|&i| {
            chosen[i]
                .projects
                .iter()
                .any(|x| x.name.eq_ignore_ascii_case(arg))
        })
        .collect();
    if let Some((i, name)) = named {
        return match find(i, name) {
            Ok(found) => Ok((vec![i], found)),
            // A project's own name may hold a key and a colon ("ENG: Q3").
            Err(_) if !having.is_empty() => linear_project_named(chosen, &having, arg, &find),
            Err(e) => Err(e),
        };
    }
    if arg.eq_ignore_ascii_case("all") {
        return Ok(((0..chosen.len()).collect(), None));
    }
    linear_project_named(chosen, &having, arg, &find)
}

/// The team of `chosen` that has an open Linear project called `arg`, of
/// those `having` one, and that project.
fn linear_project_named(
    chosen: &[&fctl_proto::tickets::LinearTeam],
    having: &[usize],
    arg: &str,
    find: &dyn Fn(usize, &str) -> Result<Option<String>>,
) -> Result<(Vec<usize>, Option<String>)> {
    match having {
        [i] => Ok((vec![*i], find(*i, arg)?)),
        [] if chosen.len() == 1 => Ok((vec![0], find(0, arg)?)),
        [] => bail!("none of the project's teams has an open project called {arg}"),
        [first, ..] => bail!(
            "several of the project's teams have an open project called {arg}: name the team, like {}:{arg}",
            chosen[*first].key
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Fctl {
        #[command(subcommand)]
        projects: ProjectsCmd,
    }

    fn set(args: &[&str]) -> Option<ProjectsCmd> {
        Fctl::try_parse_from(["fctl", "set"].iter().chain(args).copied())
            .ok()
            .map(|f| f.projects)
    }

    fn clouds(args: &[&str]) -> Option<CloudFlags> {
        let Some(ProjectsCmd::Set {
            aws_role,
            aws_region,
            aws_session_tags,
            gcp_provider,
            gcp_service_account,
            azure_tenant,
            azure_client,
            ..
        }) = set(args)
        else {
            return None;
        };
        Some(CloudFlags {
            aws_role,
            aws_region,
            aws_session_tags,
            gcp_provider,
            gcp_service_account,
            azure_tenant,
            azure_client,
        })
    }

    #[test]
    fn clouds_are_added_changed_and_taken_away() {
        use fctl_proto::identity::CloudAccess;
        const PROVIDER: &str =
            "projects/1/locations/global/workloadIdentityPools/fctl/providers/acme";
        let mut c = CloudAccess::default();
        let Some(added) = clouds(&[
            "--aws-role",
            "arn:aws:iam::123456789012:role/agents",
            "--aws-region",
            "eu-north-1",
            "--gcp-provider",
            PROVIDER,
            "--azure-tenant",
            "72f988bf-86f1-41af-91ab-2d7cd011db47",
            "--azure-client",
            "00000000-1111-2222-3333-444444444444",
        ]) else {
            panic!("parses");
        };
        assert!(added.any());
        assert!(added.apply(&mut c, "web").is_ok());
        assert_eq!(
            c.aws.as_ref().and_then(|a| a.region.as_deref()),
            Some("eu-north-1")
        );
        assert_eq!(c.gcp.as_ref().map(|g| g.provider.as_str()), Some(PROVIDER));
        assert!(c.azure.is_some());
        // A setting of each changes it alone.
        let Some(tags) = clouds(&[
            "--aws-session-tags",
            "on",
            "--gcp-service-account",
            "a@b.iam.gserviceaccount.com",
        ]) else {
            panic!("parses");
        };
        assert!(tags.apply(&mut c, "web").is_ok());
        assert_eq!(c.aws.as_ref().map(|a| a.session_tags), Some(true));
        assert_eq!(
            c.aws.as_ref().map(|a| a.role_arn.as_str()),
            Some("arn:aws:iam::123456789012:role/agents")
        );
        assert!(c.gcp.as_ref().is_some_and(|g| g.service_account.is_some()));
        // Empty takes each away.
        let Some(none) = clouds(&["--aws-role", "", "--gcp-provider", "", "--azure-client", ""])
        else {
            panic!("parses");
        };
        assert!(none.apply(&mut c, "web").is_ok());
        assert!(!c.any());
        // What needs a cloud says so.
        for args in [
            &["--aws-region", "eu-north-1"][..],
            &["--gcp-service-account", "a@b.iam.gserviceaccount.com"],
            &["--azure-tenant", "72f988bf-86f1-41af-91ab-2d7cd011db47"],
        ] {
            let Some(flags) = clouds(args) else {
                panic!("parses");
            };
            assert!(flags.apply(&mut CloudAccess::default(), "web").is_err());
        }
    }

    #[test]
    fn icons_are_set_by_name_color_and_style() {
        let Some(ProjectsCmd::Set { icon, .. }) = set(&[
            "--icon",
            "store",
            "--icon-color",
            "yellow",
            "--icon-style",
            "duotone",
        ]) else {
            panic!("fctl projects set takes an icon");
        };
        let chosen = icon.apply(None).ok().flatten();
        assert_eq!(
            chosen,
            Some(ProjectIcon {
                name: "store".into(),
                color: WorkspaceColor::Yellow,
                style: IconStyle::Duotone,
                hex: None,
            })
        );
        // A color alone recolors the project's icon.
        let Some(ProjectsCmd::Set { icon, .. }) = set(&["--icon-color", "pink"]) else {
            panic!("a color is a change");
        };
        assert_eq!(
            icon.apply(chosen.as_ref()).ok().flatten(),
            Some(ProjectIcon {
                name: "store".into(),
                color: WorkspaceColor::Pink,
                style: IconStyle::Duotone,
                hex: None,
            })
        );
        // ...but needs an icon to color.
        assert!(icon.apply(None).is_err());
        // "" takes it away, and nothing goes with it.
        let Some(ProjectsCmd::Set { icon, .. }) = set(&["--icon", ""]) else {
            panic!("an empty icon is a change");
        };
        assert_eq!(
            icon.apply(chosen.as_ref()).ok().flatten().map(|i| i.name),
            Some(String::new())
        );
        let Some(ProjectsCmd::Set { icon, .. }) = set(&["--icon", "", "--icon-style", "solid"])
        else {
            panic!("parses");
        };
        assert!(icon.apply(chosen.as_ref()).is_err());
    }

    #[test]
    fn icons_take_colors_of_their_own() {
        let icon_of = |args: &[&str], current: Option<&ProjectIcon>| match set(args) {
            Some(ProjectsCmd::Set { icon, .. }) => icon.apply(current).ok().flatten(),
            _ => None,
        };
        // With the # or without it, as the shell leaves it when it isn't quoted.
        let own = icon_of(&["--icon", "rocket", "--icon-color", "#FF8800"], None);
        assert_eq!(
            own,
            Some(ProjectIcon {
                name: "rocket".into(),
                color: WorkspaceColor::Yellow,
                style: IconStyle::Outline,
                hex: Some("#ff8800".into()),
            })
        );
        assert_eq!(
            icon_of(&["--icon", "rocket", "--icon-color", "2a9d8f"], None).and_then(|i| i.hex),
            Some("#2a9d8f".into())
        );
        // A style or a name alone keeps it...
        let solid = icon_of(&["--icon-style", "solid"], own.as_ref());
        assert_eq!(
            solid.as_ref().and_then(|i| i.hex.as_deref()),
            Some("#ff8800")
        );
        assert_eq!(solid.as_ref().map(|i| i.style), Some(IconStyle::Solid));
        // ...and a workspace color takes its place.
        let blue = icon_of(&["--icon-color", "Blue"], own.as_ref());
        assert_eq!(
            blue.as_ref().map(|i| (i.color, i.hex.clone())),
            Some((WorkspaceColor::Blue, None))
        );
        assert!(set(&["--icon-color", "orange"]).is_none());
        assert!(set(&["--icon-color", "#ff88"]).is_none());
        assert_eq!(icon_line(own.as_ref()), "rocket (#ff8800, outline)");
        assert_eq!(icon_line(blue.as_ref()), "rocket (blue, outline)");
    }

    #[test]
    fn agents_settings_are_set_one_at_a_time() {
        let Some(ProjectsCmd::Set {
            model,
            effort,
            instructions,
            auto_pull_request,
            remote_control,
            connectors,
            credit_claude,
            ..
        }) = set(&[
            "--model",
            "opus",
            "--effort",
            "default",
            "--instructions",
            "",
            "--auto-pull-request",
            "off",
            "--remote-control",
            "on",
            "--connectors",
            "on",
        ])
        else {
            panic!("fctl projects set takes the agents' settings");
        };
        assert_eq!(model.as_deref().and_then(or_claudes), Some("opus".into()));
        assert_eq!(effort.as_deref().and_then(or_claudes), None);
        assert_eq!(instructions.as_deref(), Some(""));
        assert_eq!(auto_pull_request, Some(false));
        assert_eq!(remote_control, Some(true));
        assert_eq!(connectors, Some(true));
        // Settings left out stay as they are.
        assert_eq!(credit_claude, None);
        // Any one of them is a change.
        for flag in [
            "--model",
            "--effort",
            "--instructions",
            "--instructions-file",
            "--auto-pull-request",
            "--remote-control",
            "--connectors",
            "--compact-window",
        ] {
            let value = match flag {
                f if f.ends_with("-file") => "-",
                "--compact-window" => "default",
                _ => "on",
            };
            assert!(set(&[flag, value]).is_some(), "{flag}");
        }
        assert!(set(&[]).is_none());
        assert!(
            set(&[
                "--instructions",
                "Test first.",
                "--instructions-file",
                "a.md"
            ])
            .is_none()
        );
        assert!(set(&["--connectors", "maybe"]).is_none());
        // The context size Claude compacts near, as people write it.
        let window = |arg: &str| match set(&["--compact-window", arg]) {
            Some(ProjectsCmd::Set { compact_window, .. }) => compact_window.map(|OrDefault(t)| t),
            _ => None,
        };
        assert_eq!(window("400k"), Some(Some(400_000)));
        assert_eq!(window("1M"), Some(Some(1_000_000)));
        assert_eq!(window("250000"), Some(Some(250_000)));
        assert_eq!(window("default"), Some(None));
        for wrong in ["50k", "2m", "lots", ""] {
            assert!(set(&["--compact-window", wrong]).is_none(), "{wrong}");
        }
        assert_eq!(or_claudes(" Default "), None);
        assert_eq!(
            or_claudes("claude-opus-5-5"),
            Some("claude-opus-5-5".into())
        );
    }

    #[test]
    fn name_description_and_default_branch_are_changes_too() {
        let Some(ProjectsCmd::Set {
            name,
            description,
            default_branch,
            model,
            ..
        }) = set(&[
            "--name",
            "Web app",
            "--description",
            "",
            "--default-branch",
            "develop",
        ])
        else {
            panic!("fctl projects set takes a name, a description and a default branch");
        };
        assert_eq!(name.as_deref(), Some("Web app"));
        // Sent as it is: the control plane clears the description.
        assert_eq!(description.as_deref(), Some(""));
        assert_eq!(default_branch.as_deref(), Some("develop"));
        assert_eq!(model, None);
        for flag in ["--name", "--description", "--default-branch"] {
            assert!(set(&[flag, "x"]).is_some(), "{flag}");
        }
    }

    #[test]
    fn show_says_how_agents_work() {
        let said = |s: ProjectSettings| (model(&s), pull_requests(&s), claude_apps(&s));
        let (model, prs, apps) = said(ProjectSettings::default());
        assert_eq!(model, "Claude's default model and effort");
        assert_eq!(
            prs,
            "open one when they finish their task, and describe their pull requests in a short summary, with what's worth confirming"
        );
        assert_eq!(
            apps,
            "on a full Claude login, sessions show up in the Claude apps and agents use the claude.ai connectors of whoever starts them"
        );
        let (model, prs, apps) = said(ProjectSettings {
            model: Some("opus".into()),
            effort: Some("high".into()),
            auto_pull_request: false,
            pull_request_descriptions: Verbosity::Brief,
            remote_control: false,
            claude_ai_connectors: false,
            ..Default::default()
        });
        assert_eq!(model, "opus, at high effort");
        assert_eq!(
            prs,
            "open one when someone asks for it, and describe their pull requests in a few sentences"
        );
        assert_eq!(
            apps,
            "sessions stay out of the Claude apps, and agents use no claude.ai connectors"
        );
        let effort_only = ProjectSettings {
            effort: Some("max".into()),
            ..Default::default()
        };
        assert_eq!(
            super::model(&effort_only),
            "Claude's default model, at max effort"
        );
    }

    #[test]
    fn pull_request_descriptions_take_a_level() {
        let set =
            |level: &str| match Fctl::try_parse_from(["fctl", "set", "--pr-descriptions", level])
                .map(|f| f.projects)
            {
                Ok(ProjectsCmd::Set {
                    pr_descriptions, ..
                }) => pr_descriptions.map(Verbosity::from),
                _ => None,
            };
        assert_eq!(set("brief"), Some(Verbosity::Brief));
        assert_eq!(set("balanced"), Some(Verbosity::Balanced));
        assert_eq!(set("full"), Some(Verbosity::Full));
        assert_eq!(set("terse"), None);

        let said = |v: Verbosity| {
            descriptions(&ProjectSettings {
                pull_request_descriptions: v,
                ..Default::default()
            })
        };
        assert_eq!(
            said(Verbosity::default()),
            "describe their pull requests in a short summary, with what's worth confirming"
        );
        assert_eq!(
            said(Verbosity::Brief),
            "describe their pull requests in a few sentences"
        );
        assert_eq!(
            said(Verbosity::Full),
            "describe their pull requests in full"
        );
    }

    #[test]
    fn pull_request_instructions_are_fctls_the_projects_own_or_none() {
        // Either flag is a change, but not both.
        assert!(set(&["--pr-instructions", "default"]).is_some());
        assert!(set(&["--pr-instructions-file", "-"]).is_some());
        assert!(
            set(&[
                "--pr-instructions",
                "Open drafts.",
                "--pr-instructions-file",
                "prs.md"
            ])
            .is_none()
        );
        assert_eq!(own_rules(" Default "), None);
        assert_eq!(own_rules(""), Some(String::new()));
        assert_eq!(own_rules("Open drafts.\n"), Some("Open drafts.".into()));

        let said = |text: Option<&str>| {
            rules(&ProjectSettings {
                pull_request_instructions: text.map(str::to_owned),
                ..Default::default()
            })
        };
        assert_eq!(
            said(None),
            "follow fctl's rules for pull requests and issues"
        );
        assert_eq!(
            said(Some("Open drafts.\nWait for CI.")),
            "follow the project's rules for pull requests and issues: Open drafts. (and 1 more line)"
        );
        assert_eq!(
            said(Some("")),
            "are told no rules for pull requests and issues"
        );

        // `fctl projects show --pr-instructions` prints them alone.
        let shown = |args: &[&str]| match Fctl::try_parse_from(args.iter().copied()) {
            Ok(Fctl {
                projects:
                    ProjectsCmd::Show {
                        pr_instructions, ..
                    },
            }) => Some(pr_instructions),
            _ => None,
        };
        assert_eq!(
            shown(&["fctl", "show", "app", "--pr-instructions"]),
            Some(true)
        );
        assert_eq!(shown(&["fctl", "show", "app"]), Some(false));
    }

    #[test]
    fn follow_ups_take_a_list_all_or_none() {
        let on = |comments, checks, closed| FollowUps {
            comments,
            checks,
            closed,
            conflicts: false,
        };
        assert_eq!(follow_ups_arg("comments"), Ok(on(true, false, false)));
        assert_eq!(follow_ups_arg("Checks, closed"), Ok(on(false, true, true)));
        assert_eq!(
            follow_ups_arg("all"),
            Ok(FollowUps {
                conflicts: true,
                ..on(true, true, true)
            })
        );
        assert_eq!(
            follow_ups_arg("checks,conflicts"),
            Ok(FollowUps {
                conflicts: true,
                ..on(false, true, false)
            })
        );
        assert_eq!(follow_ups_arg("none"), Ok(on(false, false, false)));
        assert_eq!(follow_ups_arg(""), Ok(on(false, false, false)));
        assert!(follow_ups_arg("reviews").is_err());

        let said = |f: FollowUps| {
            follow_ups(&ProjectSettings {
                follow_ups: f,
                ..Default::default()
            })
        };
        assert_eq!(
            said(on(false, false, false)),
            "don't come back to their pull requests on their own"
        );
        assert_eq!(
            said(on(false, true, false)),
            "come back to their pull requests for failed checks"
        );
        assert_eq!(
            said(on(true, true, true)),
            "come back to their pull requests for comments that mention them, failed checks and being merged or closed"
        );
        assert_eq!(
            said(FollowUps {
                conflicts: true,
                ..on(false, true, true)
            }),
            "come back to their pull requests for failed checks, conflicts with their base branch and being merged or closed"
        );
    }

    fn team(
        id: &str,
        key: &str,
        name: &str,
        projects: &[(&str, &str)],
    ) -> fctl_proto::tickets::LinearTeam {
        fctl_proto::tickets::LinearTeam {
            id: id.into(),
            key: key.into(),
            name: name.into(),
            color: None,
            states: Vec::new(),
            start_state: None,
            review_state: None,
            done_state: None,
            projects: projects
                .iter()
                .map(|(id, name)| fctl_proto::tickets::LinearProject {
                    id: (*id).into(),
                    name: (*name).into(),
                })
                .collect(),
        }
    }

    #[test]
    fn linear_teams_are_named_by_their_keys_the_first_first() {
        let all = [
            team("t1", "ENG", "Engineering", &[("p1", "Website")]),
            team(
                "t2",
                "DES",
                "Design",
                &[("p2", "Website"), ("p3", "Posters")],
            ),
        ];
        let ids = |r: Result<Vec<&fctl_proto::tickets::LinearTeam>>| {
            r.map(|v| v.iter().map(|t| t.id.clone()).collect::<Vec<_>>())
                .map_err(|e| e.to_string())
        };
        assert_eq!(
            ids(linear_teams(&all, Some("des, eng"), &[], "Acme")),
            Ok(vec!["t2".into(), "t1".into()])
        );
        assert_eq!(
            ids(linear_teams(&all, Some("Engineering"), &[], "Acme")),
            Ok(vec!["t1".into()])
        );
        let twice = ids(linear_teams(&all, Some("ENG,eng"), &[], "Acme"));
        assert_eq!(twice, Err("--linear-team names ENG twice".into()));
        assert!(
            ids(linear_teams(&all, Some("OPS"), &[], "Acme"))
                .is_err_and(|e| e.contains("no team OPS in Acme"))
        );
        assert!(ids(linear_teams(&all, Some(" , "), &[], "Acme")).is_err());
        // Without the option, the project's teams as they are.
        let now = [fctl_proto::session::LinearTeamChoice {
            team: "t2".into(),
            team_key: Some("DES".into()),
            team_name: None,
            project: None,
            project_name: None,
        }];
        assert_eq!(
            ids(linear_teams(&all, None, &now, "Acme")),
            Ok(vec!["t2".into()])
        );
        assert!(ids(linear_teams(&all, None, &[], "Acme")).is_err());
    }

    #[test]
    fn linear_projects_narrow_the_team_that_has_them_or_the_one_named() {
        let eng = team("t1", "ENG", "Engineering", &[("p1", "Website")]);
        let des = team(
            "t2",
            "DES",
            "Design",
            &[("p2", "Website"), ("p3", "Posters")],
        );
        let chosen = [&eng, &des];
        let said = |arg: &str| linear_project(&chosen, arg).map_err(|e| e.to_string());
        assert_eq!(said("posters"), Ok((vec![1], Some("p3".into()))));
        assert_eq!(said("DES:Website"), Ok((vec![1], Some("p2".into()))));
        assert_eq!(said("eng:all"), Ok((vec![0], None)));
        assert_eq!(said("all"), Ok((vec![0, 1], None)));
        assert!(said("Website").is_err_and(|e| e.contains("like ENG:Website")));
        assert!(said("Mobile").is_err_and(|e| e.contains("none of the project's teams")));
        assert!(
            said("DES:Mobile").is_err_and(|e| e.contains("DES has no open project called Mobile"))
        );
        // A project whose own name holds a team's key and a colon.
        let q3 = team("t3", "OPS", "Operations", &[("p4", "ENG: Q3")]);
        let with_q3 = [&eng, &q3];
        assert_eq!(
            linear_project(&with_q3, "ENG: Q3").map_err(|e| e.to_string()),
            Ok((vec![1], Some("p4".into())))
        );
        // With one team, as it always was: a project of it, or all of it.
        let one = [&eng];
        assert_eq!(
            linear_project(&one, "Website").ok(),
            Some((vec![0], Some("p1".into())))
        );
        assert!(linear_project(&one, "Posters").is_err_and(|e| {
            e.to_string()
                .contains("ENG has no open project called Posters")
        }));
    }

    #[test]
    fn linear_projects_and_teams_go_on_the_command_line() {
        let Some(ProjectsCmd::Set {
            linear_team,
            linear_project,
            ..
        }) = set(&[
            "--linear-team",
            "ENG,DES",
            "--linear-project",
            "DES:Website",
            "--linear-project",
            "ENG:all",
        ])
        else {
            panic!("fctl projects set takes Linear's teams and projects");
        };
        assert_eq!(linear_team.as_deref(), Some("ENG,DES"));
        assert_eq!(linear_project, ["DES:Website", "ENG:all"]);
    }
}
