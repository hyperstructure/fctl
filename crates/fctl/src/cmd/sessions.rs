//! `fctl run`, `sessions`, `show`, `edit`, `logs`, `diff`, `send`, `interrupt`, `stop`,
//! `resume`, `follow`, `unfollow`, `share`, `unshare`, `archive`, `unarchive`, `open`.

use crate::config;
use crate::render::Renderer;
use crate::style;
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use clap::Args;
use fctl_client::Api;
use fctl_domain::{diffs, files, pulls, reviews};
use fctl_proto::agent::{SESSION_SOCKET_ENV, SessionReply, SessionRequest};
use fctl_proto::api::{
    CreateSessionRequest, CreateShareRequest, ReviewState, SessionShare, UpdateSessionRequest,
};
use fctl_proto::autopilot::AutopilotRole;
use fctl_proto::event::{EventBody, SessionEvent};
use fctl_proto::session::{
    GithubAccess, PullRequestRef, Session, SessionRole, SessionStats, SessionStatus,
};
use fctl_proto::{AttachmentId, SessionId};
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

#[derive(Args)]
pub struct RunArgs {
    /// What the agent should do (or pipe it in, or use --file).
    pub prompt: Vec<String>,
    /// The project (slug or id); default from `fctl projects use`.
    #[arg(short, long)]
    pub project: Option<String>,
    /// Read the prompt from a file.
    #[arg(short, long)]
    pub file: Option<std::path::PathBuf>,
    /// Session title (default: from the prompt).
    #[arg(long)]
    pub title: Option<String>,
    /// Branch to work on (default: fctl/<number>-<title>).
    #[arg(long)]
    pub branch: Option<String>,
    /// Branch to start from (default: the project's default branch). The
    /// session fails when the repository has commits but not this branch.
    #[arg(long)]
    pub base: Option<String>,
    /// Claude model (opus, sonnet, haiku, fable, or a full model name).
    #[arg(long)]
    pub model: Option<String>,
    /// Effort: low, medium, high, xhigh or max.
    #[arg(long)]
    pub effort: Option<String>,
    /// What its agent may do on GitHub: push, comment (review, comment and
    /// resolve review threads; push nothing), triage (label tickets and
    /// comment on them, nothing else) or read. Default: the most the
    /// project and your token allow.
    #[arg(long, value_enum)]
    pub github: Option<super::tokens::Github>,
    /// Let its agent reach the GitHub issues of the repositories it writes
    /// to, whatever the project's ticket tracker says: to move them into
    /// Linear, say. Only the project's maintainers may.
    #[arg(long)]
    pub github_issues: bool,
    /// Start it and return instead of following along.
    #[arg(short, long)]
    pub detach: bool,
    /// Send a file with the task (repeat for more, up to 10).
    #[arg(short, long = "attach", value_name = "FILE")]
    pub attach: Vec<PathBuf>,
}

#[derive(Args)]
#[command(group(
    clap::ArgGroup::new("change")
        .required(true)
        .multiple(true)
        .args(["title", "description", "model", "effort"])
))]
pub struct EditArgs {
    /// A session: its id (ses_…), its URL, or project#number. In an fctl
    /// sandbox, leave it out to edit the session the sandbox runs.
    pub session: Option<String>,
    /// The new title: what the work is, in at most 80 characters.
    #[arg(long)]
    pub title: Option<String>,
    /// What the session is about, in a sentence or two ("" clears it).
    #[arg(long)]
    pub description: Option<String>,
    /// The model its agent works on from now on: opus, sonnet, haiku, fable
    /// or a full model name. A running Claude switches at its next step and
    /// reads the whole conversation again without its prompt cache, which
    /// belongs to the model it leaves. Its owner's, not an agent's.
    #[arg(long)]
    pub model: Option<String>,
    /// The effort level its agent works at from now on: low, medium, high,
    /// xhigh or max. A running Claude changes it at its next step, and keeps
    /// its prompt cache where it sends the level with each turn. Its
    /// owner's, not an agent's.
    #[arg(long)]
    pub effort: Option<String>,
}

#[derive(Args)]
pub struct DiffArgs {
    /// A session: its id (ses_…), its URL, or project#number.
    pub session: String,
    /// Only these files, or the files in these directories.
    #[arg(value_name = "PATH")]
    pub paths: Vec<String>,
    /// Only the files of this repository of the project (owner/name), one
    /// the agent cloned beside the primary one.
    #[arg(long, value_name = "OWNER/NAME")]
    pub repo: Option<String>,
}

#[derive(Args)]
pub struct ListArgs {
    /// Only this project's sessions (slug or id).
    #[arg(short, long)]
    pub project: Option<String>,
    /// Only this workspace's sessions (slug or id).
    #[arg(short, long, conflicts_with = "project")]
    pub workspace: Option<String>,
    /// Only active sessions.
    #[arg(short, long)]
    pub active: bool,
    /// Only sessions at work in this long, like 1h or 2d: those that
    /// haven't ended, and those that ended in it.
    #[arg(long, value_name = "DURATION", value_parser = since_arg)]
    pub since: Option<Since>,
    /// The archived sessions too, which lists leave out.
    #[arg(long)]
    pub archived: bool,
    /// The sessions of schedules that keep theirs off lists too
    /// (fctl schedules edit --hide-sessions).
    #[arg(long)]
    pub hidden: bool,
    /// Only those you started; with a service account's token, those it
    /// started, for whomever (or for the person --on-behalf-of names).
    #[arg(long)]
    pub mine: bool,
    /// How many to show.
    #[arg(long, default_value_t = 30)]
    pub limit: u32,
}

/// How far back `fctl sessions --since` looks, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Since(i64);

/// `30m`, `1h`, `2d`, `1h30m`.
fn since_arg(s: &str) -> std::result::Result<Since, String> {
    super::schedules::duration_ms(s)
        .filter(|&ms| ms > 0)
        .map(Since)
        .ok_or_else(|| format!("{s:?} isn't a duration fctl reads: give one like 30m, 1h or 2d"))
}

#[derive(Args)]
pub struct ShareArgs {
    /// A session: its id (ses_…), its URL, or project#number.
    pub session: String,
    /// The address they are in the session's workspace as. Without it,
    /// lists who the session is shared with.
    pub email: Option<String>,
    /// What they may do in it. Sharing it again with them changes it.
    #[arg(long, value_enum, default_value_t = ShareRole::Editor, requires = "email")]
    pub role: ShareRole,
}

/// What someone may do in a session shared with them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum ShareRole {
    /// Reads its transcript.
    Viewer,
    /// Also messages and interrupts its agent.
    Editor,
    /// Also stops, resumes, archives and shares it. Only who started it,
    /// or an admin of its workspace, shares ownership.
    Owner,
}

impl From<ShareRole> for SessionRole {
    fn from(r: ShareRole) -> Self {
        match r {
            ShareRole::Viewer => Self::Viewer,
            ShareRole::Editor => Self::Editor,
            ShareRole::Owner => Self::Owner,
        }
    }
}

/// Finds a session by its id (`ses_…`), a URL ending in it, or
/// `project#12` ([`look_up`]).
pub async fn resolve(api: &Api, reference: &str) -> Result<Session> {
    let r = reference.trim();
    if let Some(id) = r.rsplit('/').next().filter(|s| s.starts_with("ses_")) {
        return Ok(look_up(api, || api.session(id)).await?);
    }
    if let Some((project, number)) = r.split_once('#') {
        let n: u32 = number
            .parse()
            .context("use project#number, like my-app#12")?;
        let list = look_up(api, || api.session_numbered(project, n)).await?;
        return numbered(list.sessions, project, n);
    }
    bail!("Refer to a session by id (ses_…) or as project#number")
}

/// Session `project#n` among `found`, which a control plane gives alone,
/// or among the project's latest 200 where it doesn't look sessions up by
/// number.
fn numbered(found: Vec<Session>, project: &str, n: u32) -> Result<Session> {
    let older = !found.is_empty();
    found.into_iter().find(|s| s.number == n).with_context(|| {
        if older {
            format!("{project} has no session #{n} (or it is older than the last 200)")
        } else {
            format!("{project} has no session #{n}")
        }
    })
}

/// Looks a session up with `read`, trying again while the error may pass
/// (`fctl_client::http::retrying`): it only reads. Through an autopilot's
/// relay it tries once, since the host tries reads again itself
/// (`fctl_host::session`'s `ask`).
async fn look_up<T, Fut>(api: &Api, mut read: impl FnMut() -> Fut) -> fctl_client::http::Result<T>
where
    Fut: std::future::Future<Output = fctl_client::http::Result<T>>,
{
    if api.is_relayed() {
        return read().await;
    }
    fctl_client::http::retrying(read, |e, wait| {
        trying_again("Looking the session up", e, wait)
    })
    .await
}

pub fn project_or_default(p: Option<String>) -> Result<String> {
    p.or_else(|| config::CliConfig::load().project).context(
        "Which project? Pass --project, or set a default with `fctl projects use <project>`.",
    )
}

/// Where files upload: a project (for a new session) or a session.
pub enum UploadTo<'a> {
    Project(&'a str),
    Session(&'a str),
}

/// Uploads files to send with a message; returns their ids.
pub async fn upload(api: &Api, to: UploadTo<'_>, paths: &[PathBuf]) -> Result<Vec<AttachmentId>> {
    upload_seen(api, to, paths, |_, _| {}).await
}

/// [`upload`], showing `seen` each file's name and bytes as it goes.
async fn upload_seen(
    api: &Api,
    to: UploadTo<'_>,
    paths: &[PathBuf],
    mut seen: impl FnMut(&str, &[u8]),
) -> Result<Vec<AttachmentId>> {
    if paths.len() > files::MAX_FILES_PER_MESSAGE {
        bail!(
            "Attach at most {} files to one message",
            files::MAX_FILES_PER_MESSAGE
        );
    }
    let mut ids = Vec::with_capacity(paths.len());
    for path in paths {
        let size = std::fs::metadata(path)
            .with_context(|| format!("reading {}", path.display()))?
            .len();
        if size > files::MAX_FILE_BYTES {
            bail!(
                "{} is {}; files can be at most {}",
                path.display(),
                files::human_size(size),
                files::human_size(files::MAX_FILE_BYTES)
            );
        }
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        seen(&name, &bytes);
        let media_type = Some(files::guess_media_type(&name));
        let att = match to {
            UploadTo::Project(p) => api.upload_attachment(p, &name, media_type, bytes).await,
            UploadTo::Session(s) => {
                api.upload_session_attachment(s, &name, media_type, bytes)
                    .await
            }
        }
        .with_context(|| format!("uploading {}", path.display()))?;
        ids.push(att.id);
    }
    Ok(ids)
}

pub async fn start(server: Option<&str>, args: RunArgs, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let project = project_or_default(args.project)?;
    let prompt = if let Some(f) = &args.file {
        std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?
    } else if !args.prompt.is_empty() {
        args.prompt.join(" ")
    } else if !std::io::stdin().is_terminal() {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s
    } else if !args.attach.is_empty() {
        String::new()
    } else {
        bail!("What should the agent do? `fctl run -p {project} \"Fix the flaky login test\"`");
    };
    let attachments = upload(&api, UploadTo::Project(&project), &args.attach).await?;
    let session = api
        .create_session(
            &project,
            &CreateSessionRequest {
                prompt,
                title: args.title,
                base_branch: args.base,
                branch: args.branch,
                model: args.model,
                effort: args.effort,
                attachments,
                github_access: args.github.map(Into::into),
                github_issues: args.github_issues.then_some(true),
            },
        )
        .await?;
    // A control plane from before GitHub access ignores it, and its agent
    // would push.
    if args
        .github
        .is_some_and(|g| g != super::tokens::Github::Push)
        && session.github_access.is_none()
    {
        let _ = api.stop(session.id.as_str()).await;
        bail!(
            "{} can't hold agents to less than pushing yet, so fctl stopped {}#{}. Update the instance, or start the session without --github.",
            api.base(),
            session.project_slug,
            session.number
        );
    }
    // Nor does one from before reaching GitHub's issues, and its agent
    // would set out on a task it can't do.
    if args.github_issues && session.github_issues != Some(true) {
        let _ = api.stop(session.id.as_str()).await;
        bail!(
            "{} can't let sessions reach GitHub issues yet, so fctl stopped {}#{}. Update the instance, or start the session without --github-issues.",
            api.base(),
            session.project_slug,
            session.number
        );
    }
    if json {
        return style::print_json(&session);
    }
    println!(
        "{} {} {}",
        style::accent("✓"),
        style::bold(&format!(
            "{}#{} {}",
            session.project_slug,
            session.number,
            style::plain(&session.title)
        )),
        style::dim(&format!("{}/s/{}", api.base(), session.id))
    );
    // An autopilot doesn't follow its sessions live: fctl wakes it when
    // they move on. Nor does a service account, which reads their events
    // instead: its token opens no live connection.
    let service_account = api
        .token()
        .is_some_and(|t| t.starts_with(fctl_domain::tokens::SecretKind::Service.prefix()));
    if service_account && !args.detach {
        eprintln!(
            "{}",
            style::dim(&format!(
                "Started for {}. Read what its agent does with `fctl logs {}#{}`.",
                style::plain(&session.created_by.name),
                session.project_slug,
                session.number
            ))
        );
    }
    if args.detach || api.is_relayed() || service_account {
        return Ok(());
    }
    crate::cmd::attach::follow(&api, &session.id.0, false).await
}

pub async fn list(server: Option<&str>, args: ListArgs, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let project = match &args.workspace {
        Some(_) => None,
        None => args.project.or_else(|| config::CliConfig::load().project),
    };
    let status = args.active.then_some("active");
    let since = args.since.map(|Since(ms)| style::now_ms() - ms);
    let mut list = api
        .sessions_in(
            args.workspace.as_deref(),
            project.as_deref(),
            status,
            since,
            args.archived,
            args.hidden,
            args.mine,
            args.limit,
        )
        .await?;
    // A control plane from before `active_since` lists the others too.
    if let Some(t) = since {
        list.sessions.retain(|s| active_since(s, t));
    }
    if json {
        return style::print_json(&list);
    }
    if list.sessions.is_empty() {
        println!("No sessions. Start one with `fctl run`.");
    }
    for s in &list.sessions {
        let mut when = style::ago(s.last_activity_at.unwrap_or(s.created_at));
        if s.archived {
            when.push_str(" · archived");
        }
        let reference = format!("{}#{}", s.project_slug, s.number);
        println!(
            "{:<20} {:<18} {:<44} {}",
            style::bold(&reference),
            style::status(s.status),
            truncate(&style::plain(&s.title), 44),
            style::dim(&when)
        );
        // What its agent asks, under it: it waits on someone.
        if let Some(q) = &s.question {
            println!(
                "{:<20} {} {}",
                "",
                style::accent("asks"),
                truncate(&style::plain(&q.text), 60)
            );
        }
    }
    Ok(())
}

/// Whether `s` was at work at some time since `t`: it hasn't ended, or
/// ended since.
fn active_since(s: &Session, t: i64) -> bool {
    !s.status.is_terminal() || s.ended_at.is_some_and(|e| e >= t)
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

/// `fctl show`'s lines for a session's pull requests, each with the name of
/// its repository, its state and its checks:
/// `pr:       fctl#120 open, checks passed <url>`. Control planes from
/// before `pull_requests` have the one, and leave its repository to its URL.
fn pull_request_lines(s: &Session, now: i64) -> Vec<String> {
    let prs: Vec<_> = if s.pull_requests.is_empty() {
        s.pull_request.iter().collect()
    } else {
        s.pull_requests.iter().collect()
    };
    let label = if prs.len() > 1 { "prs:" } else { "pr:" };
    prs.iter()
        .enumerate()
        .flat_map(|(i, pr)| {
            let repo = pr.repo.clone().or_else(|| pulls::repo_of(&pr.url));
            let name = repo.as_ref().map_or("", |r| r.name.as_str());
            let label = if i == 0 { label } else { "" };
            let state = pull_request_state(pr, now)
                .map(|st| format!(" {st}"))
                .unwrap_or_default();
            let line = format!(
                "{label:<10}{name}#{}{state} {}",
                pr.number,
                style::terminal_safe(&pr.url)
            );
            // Findings fctl held back from the agent, or sent to no
            // session, wait for a person.
            let review = pr.checks.as_ref().and_then(|c| c.review.as_ref());
            let pass_on = format!("fctl review pass-on {}#{}", s.project_slug, s.number);
            let held = review
                .and_then(|r| match r.held_after {
                    Some(n) => Some(format!(
                        "held back from the agent after {}: {pass_on} passes them on",
                        fctl_domain::reviews::reviews_in_a_row(n)
                    )),
                    None if r.unsent && !pulls::done(pr) => Some(format!(
                        "its findings went to no session: {pass_on} passes them on to this one"
                    )),
                    None => None,
                })
                .map(|hint| format!("{:<10}{}", "", style::amber(&hint)));
            std::iter::once(line).chain(held)
        })
        .collect()
}

/// A pull request's state as `fctl show` says it: `merged 2h ago`, `open,
/// checks passed`, `draft, 1 of 4 checks failed`, and how fctl's review
/// of it went: `open, checks passed, fctl's review agent found 2 issues`.
/// Nothing while nobody looked it up.
pub(crate) fn pull_request_state(pr: &PullRequestRef, now: i64) -> Option<String> {
    let state = style::terminal_safe(pr.state.as_deref()?);
    if matches!(state.as_ref(), "merged" | "closed") {
        let when = pr
            .state_changed_at
            .map(|t| format!(" {}", style::ago_from(t, now)));
        return Some(style::dim(&format!("{state}{}", when.unwrap_or_default())));
    }
    let mut said = vec![style::dim(&state)];
    if let Some(c) = pr
        .checks
        .as_ref()
        .filter(|c| c.passed + c.failed + c.pending > 0)
    {
        let total = c.passed + c.failed + c.pending;
        let some = |n: u32, what: &str| match n == total {
            true => style::count(n, &format!("check {what}"), &format!("checks {what}")),
            false => format!("{n} of {total} checks {what}"),
        };
        said.push(if c.failed > 0 {
            style::red(&some(c.failed, "failed"))
        } else if c.pending > 0 {
            style::amber(&some(c.pending, "pending"))
        } else {
            style::accent("checks passed")
        });
    }
    if let Some(r) = pr.checks.as_ref().and_then(|c| c.review.as_ref()) {
        let text = reviews::said(r);
        said.push(match r.state {
            ReviewState::Commented => style::blue(&text),
            ReviewState::Running | ReviewState::Passed => style::accent(&text),
            _ => style::dim(&text),
        });
    }
    Some(said.join(&format!("{} ", style::dim(","))))
}

pub async fn show(server: Option<&str>, reference: &str, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    if json {
        return style::print_json(&s);
    }
    println!(
        "{} {}",
        style::bold(&format!("{}#{}", s.project_slug, s.number)),
        style::plain(&s.title)
    );
    if let Some(d) = &s.description {
        println!("{}", style::dim(&style::plain(d)));
    }
    println!(
        "status:   {}{}",
        style::status(s.status),
        s.status_reason
            .as_deref()
            .map(|r| style::dim(&format!(" — {}", style::terminal_safe(r))))
            .unwrap_or_default()
    );
    // What its agent asks, and how to answer: first, as it waits on people.
    if let Some(q) = &s.question {
        println!(
            "{}  {}",
            style::accent("asks:"),
            style::bold(&style::terminal_safe(&q.text))
        );
        for o in &q.options {
            println!("          · {}", style::terminal_safe(o));
        }
        println!(
            "{}",
            style::dim(&format!(
                "          answer with: fctl send {}#{} \"…\"",
                s.project_slug, s.number
            ))
        );
    }
    if let Some(t) = &s.ticket {
        println!(
            "ticket:   {} {}{}",
            style::bold(&style::terminal_safe(&t.key)),
            style::terminal_safe(t.title.as_deref().unwrap_or_default()),
            style::dim(&format!(" · {}", style::terminal_safe(&t.url)))
        );
    }
    if let Some(review) = &s.review {
        // What came of it, as the project's reviews have it.
        let found = api
            .get_review(s.project_id.as_str(), s.id.as_str())
            .await
            .ok()
            .flatten();
        println!(
            "review:   {}#{} at {}{}",
            review.repo.full_name(),
            review.number,
            fctl_domain::reviews::short(&review.head_sha),
            found
                .map(|r| style::dim(&format!(" · {}", super::review::outcome(&r))))
                .unwrap_or_default()
        );
    }
    for line in started_lines(&s) {
        println!("{line}");
    }
    if let Some(snap) = &s.snapshot {
        println!("snapshot: {}", snapshot_line(snap));
    }
    if let Some(b) = &s.branch {
        println!(
            "branch:   {}{}",
            style::plain(b),
            s.base_branch
                .as_deref()
                .map(|x| style::dim(&format!(" (from {})", style::plain(x))))
                .unwrap_or_default()
        );
    }
    for line in pull_request_lines(&s, style::now_ms()) {
        println!("{line}");
    }
    if let Some(r) = &s.runner {
        println!("runner:   {}", style::plain(&r.name));
    }
    if let Some(m) = &s.model {
        println!("model:    {}", style::plain(m));
    }
    if let Some(e) = &s.effort {
        println!("effort:   {}", style::plain(e));
    }
    // Sessions that push, as all did before, say nothing.
    match s.github_access {
        Some(GithubAccess::Comment) => {
            println!("github:   reviews and comments, pushes nothing")
        }
        Some(GithubAccess::Triage) => {
            println!("github:   triages: labels tickets and comments on them, nothing else")
        }
        Some(GithubAccess::Read) => println!("github:   reads only"),
        _ => {}
    }
    if s.github_issues == Some(true) {
        println!("issues:   GitHub's too, whatever the project's tracker says");
    }
    if let Some(following) = s.following {
        println!("follow:   {}", if following { "yes" } else { "no" });
    }
    if s.archived {
        println!("archived: yes, so lists leave it out");
    }
    let st = &s.stats;
    println!(
        "work:     {} · {} · {} (+{} −{})",
        style::count(st.turns_taken(), "turn", "turns"),
        style::count(st.tool_calls, "tool call", "tool calls"),
        style::count(st.files_changed, "file", "files"),
        st.additions,
        st.deletions
    );
    if let Some(context) = context_line(st) {
        println!("context:  {context}");
    }
    if let Some(rc) = s
        .remote_control
        .as_ref()
        .and_then(|r| r.session_url.as_ref())
    {
        println!("claude:   {rc}");
    }
    println!("{}", style::dim(&format!("{}/s/{}", api.base(), s.id)));
    Ok(())
}

/// `fctl show`'s line for a session's last snapshot: `its conversation and
/// uncommitted work, 12 MB, saved 2h ago on aws-7; kept until 2026-12-23`.
fn snapshot_line(s: &fctl_proto::session::SessionSnapshot) -> String {
    let what = match (s.conversation, s.changes) {
        (true, true) => "its conversation and uncommitted work",
        (true, false) => "its conversation",
        (false, true) => "its uncommitted work",
        (false, false) => "nothing",
    };
    let on = s
        .saved_on
        .as_deref()
        .map(|r| format!(" on {}", style::plain(r)))
        .unwrap_or_default();
    let left = if s.left_out.is_empty() {
        String::new()
    } else {
        format!(", without its {}", s.left_out.join(" or "))
    };
    let until = s
        .expires_at
        .map(|t| {
            let iso = fctl_domain::account::iso8601(t);
            format!("; kept until {}", iso.get(..10).unwrap_or(&iso))
        })
        .unwrap_or_default();
    // In a bucket of its runner's own: which.
    let bucket = s
        .location
        .as_deref()
        .and_then(fctl_domain::snapshots::bucket_of)
        .map(|b| format!(" in the bucket {b}"))
        .unwrap_or_default();
    format!(
        "{what}, {}{left}, saved {}{on}{bucket}{until}",
        fctl_domain::snapshots::size_words(s.size),
        style::ago(s.saved_at)
    )
}

/// `fctl show`'s lines for who started a session, and for whom: a review
/// agent runs on its person's subscription, an autopilot's sessions say the
/// autopilot started them, for the person it acts as, and a schedule's
/// sessions name it.
fn started_lines(s: &Session) -> Vec<String> {
    let name = style::plain(&s.created_by.name);
    let by = match &s.autopilot {
        _ if s.review.is_some() => format!("runs on:  {name}"),
        Some(a) if a.role == AutopilotRole::Crew => format!(
            "by:       {}'s autopilot, for {name}",
            style::plain(&a.project_slug)
        ),
        Some(a) if a.role == AutopilotRole::Pilot => format!(
            "by:       fctl, as {}'s autopilot, for {name}",
            style::plain(&a.project_slug)
        ),
        _ => match &s.service_account {
            // A program of the workspace's started it for them.
            Some(sa) => format!(
                "by:       {name}, through {}",
                sa.name.as_deref().map_or_else(
                    || "a service account deleted since".to_owned(),
                    |n| { format!("the service account {}", style::plain(n)) }
                )
            ),
            None => format!("by:       {name}"),
        },
    };
    let mut lines = vec![by];
    if let Some(schedule) = &s.schedule {
        lines.push(format!(
            "schedule: {}",
            schedule
                .name
                .as_deref()
                .map_or_else(|| "one deleted since".to_owned(), style::plain)
        ));
    }
    lines
}

/// How full Claude's context is, for `fctl show`: `412.3k of 1M tokens
/// (41%) · compacts at 967k · compacted twice`. `None` before the session's
/// first call.
fn context_line(st: &SessionStats) -> Option<String> {
    let tokens = st.context_tokens?;
    let window = st.context_window.filter(|&w| w > 0);
    let mut line = match window {
        Some(w) => format!(
            "{} of {} tokens ({}%)",
            short(tokens),
            short(w),
            tokens.saturating_mul(100) / w
        ),
        None => format!("{} tokens", short(tokens)),
    };
    if let Some(at) = st.compact_at.filter(|&at| window.is_some_and(|w| at < w)) {
        line.push_str(&format!(" · compacts at {}", short(at)));
    }
    match st.compactions {
        0 => {}
        1 => line.push_str(" · compacted once"),
        2 => line.push_str(" · compacted twice"),
        n => line.push_str(&format!(" · compacted {n} times")),
    }
    Some(line)
}

/// A number of tokens in short: `950`, `18k`, `412.3k`, `1M`.
fn short(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    let (unit, suffix) = if n < 999_950 {
        (1_000, "k")
    } else {
        (1_000_000, "M")
    };
    let tenths = n.saturating_mul(10).saturating_add(unit / 2) / unit;
    match tenths % 10 {
        0 => format!("{}{suffix}", tenths / 10),
        t => format!("{}.{t}{suffix}", tenths / 10),
    }
}

/// `fctl edit`. In the sandbox of the session it edits (an agent naming its
/// own session) it asks fctl-agent over the session socket and needs no
/// sign-in; anywhere else it goes through the API as the signed-in person.
pub async fn edit(server: Option<&str>, args: EditArgs, json: bool) -> Result<()> {
    if let Some((socket, id)) = this_sandbox(args.session.as_deref()) {
        return edit_here(&socket, id, args, json).await;
    }
    let reference = args
        .session
        .as_deref()
        .context("Which session? `fctl edit my-app#12 --title \"Fix the flaky login test\"`")?;
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    let switched = args.model.is_some();
    let settings = switched || args.effort.is_some();
    let s = api
        .update_session(
            &s.id.0,
            &UpdateSessionRequest {
                title: args.title,
                description: args.description,
                archived: None,
                model: args.model,
                effort: args.effort,
            },
        )
        .await?;
    if json {
        return style::print_json(&s);
    }
    print_edited(
        &format!("{}#{}", s.project_slug, s.number),
        &s.title,
        s.description.as_deref(),
    );
    if settings {
        let shown = [
            ("model", s.model.as_deref()),
            ("effort", s.effort.as_deref()),
        ];
        for (k, v) in shown {
            if let Some(v) = v.filter(|v| !v.is_empty()) {
                println!("  {} {}", style::dim(&format!("{k:<7}")), style::plain(v));
            }
        }
        println!("  {}", style::dim(settings_note(s.status, switched)));
    }
    Ok(())
}

/// When a session's Claude works on the model and effort level just asked
/// for, which its status says.
fn settings_note(status: SessionStatus, switched: bool) -> &'static str {
    match (status.accepts_messages(), switched) {
        (true, true) => {
            "Claude switches at its next step, and reads the whole conversation again without its prompt cache."
        }
        (true, false) => "Claude works at it from its next step.",
        (false, _) => "The session starts on them when it resumes.",
    }
}

pub(crate) fn this_sandbox(reference: Option<&str>) -> Option<(PathBuf, String)> {
    sandbox_session(
        std::env::var_os(SESSION_SOCKET_ENV),
        std::env::var("FCTL_SESSION_ID").ok(),
        reference,
    )
}

/// The session socket and the session's id, when this runs in an fctl
/// sandbox and `reference` is that sandbox's session (or absent).
fn sandbox_session(
    socket: Option<std::ffi::OsString>,
    id: Option<String>,
    reference: Option<&str>,
) -> Option<(PathBuf, String)> {
    let socket = socket.filter(|s| !s.is_empty())?;
    let id = id.filter(|id| !id.is_empty())?;
    let here = reference.is_none_or(|r| r.trim().rsplit('/').next() == Some(id.as_str()));
    here.then(|| (PathBuf::from(socket), id))
}

async fn edit_here(socket: &Path, id: String, args: EditArgs, json: bool) -> Result<()> {
    if args.model.is_some() || args.effort.is_some() {
        bail!(
            "An agent doesn't change the model or the effort level it works at: the session's owner does, on its page or with `fctl edit` outside the sandbox."
        );
    }
    let request = SessionRequest::Edit {
        session_id: Some(SessionId(id)),
        title: args.title,
        description: args.description,
    };
    let reply = tokio::time::timeout(Duration::from_secs(15), ask_agent(socket, &request))
        .await
        .context("fctl-agent did not answer in time")??;
    match reply {
        SessionReply::Edited {
            ref project_slug,
            number,
            ref title,
            ref description,
            ..
        } => {
            if json {
                // The fields a session has, without the reply's tag.
                let mut v = serde_json::to_value(&reply)?;
                if let Some(o) = v.as_object_mut() {
                    o.remove("type");
                }
                return style::print_json(&v);
            }
            print_edited(
                &format!("{project_slug}#{number}"),
                title,
                description.as_deref(),
            );
            Ok(())
        }
        SessionReply::Error { error } => bail!("{}", error.message),
        SessionReply::Published { .. } | SessionReply::Answer { .. } => {
            bail!("fctl-agent answered another request")
        }
    }
}

/// In an autopilot's own session's sandbox (`FCTL_AUTOPILOT`), a client
/// whose requests fctl-agent hands to the control plane, which answers them
/// as the autopilot (`AgentCall::Api`): no token enters the sandbox.
pub(crate) fn autopilot_api() -> Option<fctl_client::Api> {
    std::env::var(fctl_proto::agent::AUTOPILOT_ENV)
        .ok()
        .filter(|p| !p.is_empty())?;
    let (socket, session) = this_sandbox(None)?;
    // Links name the instance the session runs on.
    let base = std::env::var("FCTL_SESSION_URL")
        .ok()
        .and_then(|u| fctl_client::http::origin(&u))
        .unwrap_or_else(|| "https://app.fctl.sh".to_owned());
    let files = files_relay(socket.clone(), session.clone());
    let relay: fctl_client::Relay = std::sync::Arc::new(move |method, path, body| {
        let socket = socket.clone();
        let session = session.clone();
        Box::pin(async move {
            let request = SessionRequest::Call {
                session_id: Some(SessionId(session)),
                call: fctl_proto::api::AgentCall::Api {
                    method: method.as_str().to_owned(),
                    path,
                    body,
                },
            };
            // fctl-agent waits up to two minutes for the control plane.
            let reply =
                tokio::time::timeout(Duration::from_secs(180), ask_agent(&socket, &request))
                    .await
                    .map_err(|_| fctl_client::Error::Timeout(Duration::from_secs(180)))?
                    .map_err(|e| fctl_client::Error::Other(format!("{e:#}")))?;
            match reply {
                SessionReply::Answer {
                    answer: fctl_proto::api::AgentAnswer::Api { status, body },
                } => Ok((status, body)),
                SessionReply::Error { error } => Err(fctl_client::Error::Api(error)),
                _ => Err(fctl_client::Error::Other(
                    "This sandbox's fctl-agent can't reach fctl for the autopilot: its runner needs a newer fctl (`fctl self update` there)".to_owned(),
                )),
            }
        })
    });
    Some(fctl_client::Api::relayed(&base, relay).with_files(files))
}

/// How an autopilot's files go to the control plane and back: as they are,
/// in base64 to fctl-agent (`AgentCall::ApiBytes`), which its host sends
/// on as bytes.
fn files_relay(socket: PathBuf, session: String) -> fctl_client::FilesRelay {
    std::sync::Arc::new(move |method, path, body| {
        let socket = socket.clone();
        let session = session.clone();
        Box::pin(async move {
            let (body, content_type) = match body {
                Some((bytes, t)) => (Some(STANDARD.encode(bytes)), Some(t)),
                None => (None, None),
            };
            let request = SessionRequest::Call {
                session_id: Some(SessionId(session)),
                call: fctl_proto::api::AgentCall::ApiBytes {
                    method: method.as_str().to_owned(),
                    path,
                    body,
                    content_type,
                },
            };
            let reply =
                tokio::time::timeout(Duration::from_secs(180), ask_agent(&socket, &request))
                    .await
                    .map_err(|_| fctl_client::Error::Timeout(Duration::from_secs(180)))?
                    .map_err(|e| fctl_client::Error::Other(format!("{e:#}")))?;
            match reply {
                SessionReply::Answer {
                    answer:
                        fctl_proto::api::AgentAnswer::ApiBytes {
                            status,
                            content_type,
                            body,
                        },
                } => {
                    let bytes = STANDARD.decode(body.as_bytes()).map_err(|e| {
                        fctl_client::Error::Decode(format!("the file's bytes: {e}"))
                    })?;
                    Ok((status, content_type, bytes))
                }
                // fctl-agent comes with its host, which may be older.
                SessionReply::Error { error } if older_agent(&error.message) => {
                    Err(fctl_client::Error::Other(OLD_AGENT_FILES.to_owned()))
                }
                SessionReply::Error { error } => Err(fctl_client::Error::Api(error)),
                _ => Err(fctl_client::Error::Other(OLD_AGENT_FILES.to_owned())),
            }
        })
    })
}

/// What an autopilot hears when its runner's fctl-agent carries no files.
const OLD_AGENT_FILES: &str = "This sandbox's fctl-agent can't carry files for the autopilot: its runner needs a newer fctl (`fctl self update` there). Meanwhile, publish a screenshot with `fctl publish` and send its link.";

/// Whether fctl-agent refused a request it doesn't know, or one larger
/// than it took before files (8 MiB).
pub(crate) fn older_agent(message: &str) -> bool {
    message.contains("did not understand the request")
        || message.contains("larger than fctl-agent takes")
}

pub(crate) async fn ask_agent(socket: &Path, request: &SessionRequest) -> Result<SessionReply> {
    refuse_subagent(std::env::var(fctl_proto::agent::SUBAGENT_ENV).ok(), request)?;
    let stream = UnixStream::connect(socket)
        .await
        .with_context(|| format!("fctl-agent is not answering on {}", socket.display()))?;
    let (read, mut write) = stream.into_split();
    let mut line = serde_json::to_string(request)?;
    line.push('\n');
    // fctl-agent may answer before it read it all, and close: one older
    // than files does for a request larger than it takes (8 MiB), which
    // fails the write. Its answer says why.
    let wrote = write.write_all(line.as_bytes()).await;
    let mut reply = String::new();
    let read = BufReader::new(read).read_line(&mut reply).await;
    if reply.trim().is_empty() {
        wrote?;
        read?;
    }
    serde_json::from_str(reply.trim()).context("reading fctl-agent's answer")
}

/// Refuses, in a subagent of the session's agent (`subagent`, from
/// [`fctl_proto::agent::SUBAGENT_ENV`]), what only the session's agent may
/// ask: a subagent that follows `~/AGENTS.md` would name the session after
/// its own task and record retrospectives of it.
fn refuse_subagent(subagent: Option<String>, request: &SessionRequest) -> Result<()> {
    match subagent.filter(|s| !s.is_empty()) {
        Some(_) if request.speaks_for_session() => bail!(
            "This runs in a subagent, and only the session's own agent names the session, records retrospectives and memory notes, asks people, publishes and posts for it. Leave it to the agent that started you: say in your report to it what you would have done."
        ),
        _ => Ok(()),
    }
}

fn print_edited(reference: &str, title: &str, description: Option<&str>) {
    println!(
        "{} {} {}",
        style::accent("✓"),
        style::bold(reference),
        style::plain(title)
    );
    if let Some(d) = description {
        println!("  {}", style::dim(&style::plain(d)));
    }
}

pub async fn logs(
    server: Option<&str>,
    reference: &str,
    follow: bool,
    last_turn: bool,
    json: bool,
) -> Result<()> {
    let api = config::api(server)?;
    // A service account opens no live connection (`attach::follow_after`):
    // with -f, it prints what there is and says so, rather than tell it to
    // run what it just ran.
    let service_account = api
        .token()
        .is_some_and(|t| t.starts_with(fctl_domain::tokens::SecretKind::Service.prefix()));
    let s = resolve(&api, reference).await?;
    let mut r = Renderer::default();
    r.json = json;
    let mut after = 0u64;
    if last_turn {
        for ev in &read_last_turn(&api, &s.id.0).await? {
            after = after.max(ev.seq);
            r.event(ev);
        }
    } else {
        loop {
            let page = api.events(&s.id.0, after, 1000).await?;
            for ev in &page.events {
                after = after.max(ev.seq);
                r.event(ev);
            }
            if !page.has_more {
                break;
            }
        }
    }
    if follow {
        if api.is_relayed() {
            bail!(
                "An autopilot doesn't follow sessions live: fctl wakes you when they move on, and fctl logs reads them then."
            );
        }
        if service_account {
            bail!(
                "A service account doesn't follow sessions live: what its agent did so far is above. For what comes next, run `fctl logs` again, or have a webhook post it as it happens (`fctl webhooks add URL --started-by service-accounts`)."
            );
        }
        return crate::cmd::attach::follow_after(&api, &s.id.0, true, Some(after), r).await;
    }
    Ok(())
}

/// A session's last turn: the last message to its agent and what followed,
/// read from the transcript's end, a page at a time, until that message.
/// All of it when nobody wrote to the agent.
async fn read_last_turn(api: &Api, session: &str) -> Result<Vec<SessionEvent>> {
    let mut later: Vec<SessionEvent> = Vec::new();
    let mut before = u64::MAX;
    loop {
        let page = api.events_before(session, before, 1000).await?;
        let Some(first) = page.events.first() else {
            return Ok(later);
        };
        before = first.seq;
        let mut events = page.events;
        if let Some(start) = turn_start(&events) {
            events.drain(..start);
            events.extend(later);
            return Ok(events);
        }
        events.extend(later);
        later = events;
        if !page.has_more {
            return Ok(later);
        }
    }
}

/// Where the last turn of `events` (oldest first) starts: its last message
/// to the agent.
fn turn_start(events: &[SessionEvent]) -> Option<usize> {
    events
        .iter()
        .rposition(|e| matches!(e.body, EventBody::UserMessage(_)))
}

/// The diffs of a session's changes, as its agent last read them: as git
/// prints them, which `git apply` takes, in color on a terminal.
pub async fn diff(server: Option<&str>, args: DiffArgs, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, &args.session).await?;
    let mut d = api.session_diff(&s.id.0).await?;
    let wanted = |path: &str| {
        args.paths.is_empty()
            || args.paths.iter().any(|p| {
                let p = p.trim_end_matches('/');
                path == p
                    || path
                        .strip_prefix(p)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
    };
    d.files
        .retain(|f| wanted(&f.path) && (args.repo.is_none() || f.repo == args.repo));
    if json {
        return style::print_json(&d);
    }
    if d.files.is_empty() {
        eprintln!(
            "{}",
            if d.updated_at.is_none() {
                "No diffs: the session's agent hasn't sent any. Its runner may run an older fctl, whose agents don't."
            } else {
                "No changes."
            }
        );
        return Ok(());
    }
    // On a terminal, colored and safe to show; through a pipe, as it is.
    let terminal = std::io::stdout().is_terminal();
    let several = d.files.iter().any(|f| f.repo.is_some());
    for f in &d.files {
        if several && let Some(repo) = &f.repo {
            eprintln!("{}", style::dim(&format!("# {repo}")));
        }
        if f.too_large {
            eprintln!(
                "{}",
                style::amber(&format!(
                    "{}: its diff is too large for the session to keep",
                    style::plain(&f.path)
                ))
            );
        }
        let patch = diffs::git_patch(f);
        if !terminal {
            print!("{patch}");
            continue;
        }
        for line in style::terminal_safe(&patch).lines() {
            let shown = match line.as_bytes().first() {
                _ if line.starts_with("diff --git ") => style::bold(line),
                Some(b'@') => style::blue(line),
                Some(b'+') if !line.starts_with("+++ ") => style::accent(line),
                Some(b'-') if !line.starts_with("--- ") => style::red(line),
                Some(b' ') | Some(b'\\') => line.to_owned(),
                _ => style::dim(line),
            };
            println!("{shown}");
        }
    }
    Ok(())
}

pub async fn send(
    server: Option<&str>,
    reference: &str,
    message: &str,
    attach: &[PathBuf],
    key: Option<&str>,
    wake: bool,
    json: bool,
) -> Result<()> {
    let given = key.map(send_key).transpose()?;
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    let text = if message.trim().is_empty() && !std::io::stdin().is_terminal() {
        let mut t = String::new();
        std::io::stdin().read_to_string(&mut t)?;
        t
    } else {
        message.to_owned()
    };
    let mut fingerprint = Fingerprint::new(&text);
    let attachments = upload_seen(&api, UploadTo::Session(&s.id.0), attach, |name, bytes| {
        fingerprint.file(name, bytes)
    })
    .await?;
    let key = given
        .clone()
        .unwrap_or_else(|| fctl_domain::ids::new_id("cli", style::now_ms()));
    let client_id = fingerprint.key(&key);
    let r = deliver(
        &api,
        &s.id.0,
        &text,
        attachments,
        client_id,
        wake,
        |e, wait| trying_again("Sending", e, wait),
    )
    .await
    .map_err(|n| {
        let session = format!("{}#{}", s.project_slug, s.number);
        anyhow::anyhow!(
            "{}\n  {}",
            style::terminal_safe(&why(&n.error)),
            not_sent(&n, &session, &key, given.is_some())
        )
    })?;
    if json {
        return style::print_json(&r);
    }
    // An autopilot's, to one of its sessions that rests at its limit.
    if let Some(held) = &r.held {
        let after = match held.ahead {
            0 => String::new(),
            1 => ", after the message held before it".to_owned(),
            n => format!(", after the {n} messages held before it"),
        };
        println!(
            "{} Held: it goes to {}#{} once one of your sessions ends its turn, stops or fails{after}. Don't send it again: take it back with fctl autopilot held --take-back {} should you change your mind.",
            style::accent("✓"),
            s.project_slug,
            s.number,
            held.id
        );
        return Ok(());
    }
    if r.woke_autopilot {
        println!(
            "{} Sent to {}#{}, and resumed its autopilot: it takes the message up as the autopilot, with what's new since it paused",
            style::accent("✓"),
            s.project_slug,
            s.number
        );
        return Ok(());
    }
    let resumes = if s.status.resumes_for_messages() {
        "; the session resumes for it"
    } else {
        ""
    };
    println!(
        "{} Sent to {}#{}{resumes}",
        style::accent("✓"),
        s.project_slug,
        s.number
    );
    // Sent, but its autopilot stays paused after all: its agent takes the
    // message up alone. Don't send it again.
    if let Some(why) = &r.not_woken {
        eprintln!(
            "{} Its autopilot is still paused: {}",
            style::amber("!"),
            style::terminal_safe(why)
        );
        return Ok(());
    }
    // To the session a paused autopilot works in, its agent takes the
    // message up alone: say so, and how to wake it next time.
    if !wake && let Some(why) = paused_pilot(&api, &s).await {
        eprintln!("{}", style::dim(&why));
    }
    Ok(())
}

/// What a message to `s` misses when it is the session a paused autopilot
/// works in: the autopilot doesn't take it up.
async fn paused_pilot(api: &Api, s: &fctl_proto::session::Session) -> Option<String> {
    use fctl_proto::autopilot::{AutopilotRole, AutopilotState};
    let home = s
        .autopilot
        .as_ref()
        .filter(|a| a.role == AutopilotRole::Pilot)?;
    let a = api.autopilot(&home.project_id.0).await.ok()?;
    let here = a.session.as_ref().is_some_and(|own| own.id == s.id);
    (a.state == AutopilotState::Paused && here).then(|| {
        format!(
            "Its autopilot is paused, so the session's agent takes this up alone: it can't start or steer sessions, or keep the plan. fctl send --wake {}#{} \"…\" resumes the autopilot with a message.",
            s.project_slug, s.number
        )
    })
}

/// What went wrong, as the server said it.
fn why(e: &fctl_client::Error) -> String {
    e.api().map_or_else(|| e.to_string(), |e| e.message.clone())
}

/// Tells on stderr that `doing` failed and goes again after `wait`.
fn trying_again(doing: &str, e: &fctl_client::Error, wait: Duration) {
    eprintln!(
        "{}",
        style::dim(&format!(
            "{doing} failed, trying again in {}s: {}",
            wait.as_secs(),
            style::plain(&why(e))
        ))
    );
}

/// A message [`deliver`] gave up on.
struct NotSent {
    /// What its last try answered.
    error: fctl_client::Error,
    /// Whether a try failed in a way that may have kept it: one whose
    /// answer was lost, or that failed after SessionDO kept the message,
    /// as its resume failed. A later try may then be refused for another
    /// reason (the session failed meanwhile) though the agent gets it.
    /// Only a refusal of the first try, from the control plane, is sure
    /// to have kept nothing ([`refused`]).
    maybe_kept: bool,
}

/// What a send that gave up says, after why: that the message wasn't
/// sent, or that it may have been, and how to send it again with its
/// `key` so that it goes at most once. A refusal keeps nothing of this
/// run's, but one with a key `given` may follow a run that sent it: the
/// control plane refuses a message to a session that failed before it
/// looks the key up.
fn not_sent(n: &NotSent, session: &str, key: &str, given: bool) -> String {
    match (n.maybe_kept, given) {
        (false, false) => format!("The message wasn't sent to {session}."),
        (false, true) => format!(
            "This try sent nothing to {session}, but an earlier one with --key {key} may have: read the transcript to see (`fctl logs {session}`)."
        ),
        (true, _) => format!(
            "The message may have reached {session} all the same. Run the same command again with --key {key}, and it goes only if it didn't; or read the transcript first (`fctl logs {session}`)."
        ),
    }
}

/// What a message says, its text and its files (each one's name and
/// bytes), for its `client_id` ([`Fingerprint::key`]).
struct Fingerprint(sha2::Sha256);

impl Fingerprint {
    fn new(text: &str) -> Self {
        use sha2::Digest;
        let mut f = Self(sha2::Sha256::new());
        f.part(text.as_bytes());
        f
    }

    fn file(&mut self, name: &str, bytes: &[u8]) {
        self.part(name.as_bytes());
        self.part(bytes);
    }

    /// Each part with its length first, so that no two messages run
    /// together into the same bytes.
    fn part(&mut self, bytes: &[u8]) {
        use sha2::Digest;
        self.0.update((bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }

    /// The `client_id` of the message sent with `key` (`fctl send --key`,
    /// or one of its own): the key with the fingerprint. The same command
    /// run again goes with the same one while its files are the same, so
    /// the session gets the message at most once; another message with the
    /// same key, or a changed file, is a message of its own, rather than
    /// one the session takes for the first and drops.
    fn key(self, key: &str) -> String {
        use sha2::Digest;
        format!("{key}:{}", hex::encode(&self.0.finalize()[..8]))
    }
}

/// Whether the control plane refused a request, which then changed
/// nothing: it answered with an error that doesn't pass by trying again
/// (`fctl_client::Error::is_transient`). Any other error may have come
/// after the request did its work: a lost answer, a relay that broke off,
/// an answer that couldn't be read.
fn refused(e: &fctl_client::Error) -> bool {
    match e {
        fctl_client::Error::Api(_) => !e.is_transient(),
        fctl_client::Error::Status { status, .. } => *status < 500 && *status != 429,
        _ => false,
    }
}

/// The key `fctl send --key` was given, as the message's `client_id`: what
/// a person or script can type, and short enough to keep.
fn send_key(key: &str) -> Result<String> {
    let key = key.trim();
    if key.is_empty() || key.chars().count() > SEND_KEY_CHARS {
        anyhow::bail!("Give --key from 1 to {SEND_KEY_CHARS} characters");
    }
    if key.chars().any(|c| c.is_control() || c.is_whitespace()) {
        anyhow::bail!("Give --key without spaces or control characters");
    }
    Ok(key.to_owned())
}

/// The longest `fctl send --key`.
const SEND_KEY_CHARS: usize = 100;

/// Sends a message, trying again while the error may pass
/// (`fctl_client::http::retrying`): with its `client_id` ([`message_key`]),
/// which the session's SessionDO (or the autopilot's held messages)
/// answers again with the first delivery for a day, so that a try whose
/// answer was lost, or that failed after the message was kept, doesn't
/// deliver it twice. `retried` hears of each error tried again.
#[allow(clippy::too_many_arguments)]
async fn deliver(
    api: &Api,
    session: &str,
    text: &str,
    attachments: Vec<AttachmentId>,
    client_id: String,
    wake: bool,
    mut retried: impl FnMut(&fctl_client::Error, Duration),
) -> std::result::Result<fctl_proto::api::SendMessageResponse, NotSent> {
    let mut maybe_kept = false;
    fctl_client::http::retrying(
        || {
            api.send_message(
                session,
                text,
                Some(client_id.clone()),
                attachments.clone(),
                wake,
            )
        },
        |e, wait| {
            maybe_kept = true;
            retried(e, wait);
        },
    )
    .await
    .map_err(|error| NotSent {
        maybe_kept: maybe_kept || !refused(&error),
        error,
    })
}

pub async fn interrupt(server: Option<&str>, reference: &str) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    api.interrupt(&s.id.0).await?;
    println!("Interrupted {}#{}", s.project_slug, s.number);
    Ok(())
}

pub async fn dismiss(server: Option<&str>, reference: &str, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    let Some(q) = s.question.clone() else {
        if json {
            return style::print_json(&s);
        }
        println!("{}#{} asks nothing", s.project_slug, s.number);
        return Ok(());
    };
    // Only the question just read: one the agent asked since stays.
    let s = api.dismiss_question(&s.id.0, Some(q.asked_at)).await?;
    if json {
        return style::print_json(&s);
    }
    println!(
        "Dismissed the question {}#{} asked: {}",
        s.project_slug, s.number, q.text
    );
    Ok(())
}

pub async fn stop(server: Option<&str>, reference: &str, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    let s = api.stop(&s.id.0).await?;
    if json {
        return style::print_json(&s);
    }
    println!(
        "{} {}#{}",
        style::status(s.status),
        s.project_slug,
        s.number
    );
    Ok(())
}

pub async fn move_off(server: Option<&str>, reference: &str, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    let from = s
        .runner
        .as_ref()
        .map_or_else(|| "its runner".to_owned(), |r| format!("runner {}", r.name));
    let s = api.move_off(&s.id.0).await?;
    if json {
        return style::print_json(&s);
    }
    println!(
        "{} Moving {}#{} off {from}, to another runner",
        style::accent("✓"),
        s.project_slug,
        s.number
    );
    Ok(())
}

pub async fn resume(
    server: Option<&str>,
    reference: &str,
    message: &str,
    attach: &[PathBuf],
    json: bool,
) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    let prompt = (!message.trim().is_empty()).then(|| message.to_owned());
    let attachments = upload(&api, UploadTo::Session(&s.id.0), attach).await?;
    let s = api.resume(&s.id.0, prompt, attachments).await?;
    if json {
        return style::print_json(&s);
    }
    println!(
        "{} Resuming {}#{}",
        style::accent("✓"),
        s.project_slug,
        s.number
    );
    Ok(())
}

/// `fctl take-over`: the session continues on your Claude subscription.
pub async fn take_over(server: Option<&str>, reference: &str, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    let s = api.take_over(&s.id.0).await?;
    if json {
        return style::print_json(&s);
    }
    println!(
        "{} {}#{} continues on your Claude subscription",
        style::accent("✓"),
        s.project_slug,
        s.number
    );
    Ok(())
}

/// `fctl follow` (`follow`) and `fctl unfollow`.
pub async fn follow(server: Option<&str>, reference: &str, follow: bool, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    let s = if follow {
        api.follow(&s.id.0).await?
    } else {
        api.unfollow(&s.id.0).await?
    };
    if json {
        return style::print_json(&s);
    }
    let name = format!("{}#{}", s.project_slug, s.number);
    if follow {
        println!(
            "{} Following {name}: you get a notification when it waits for your reply, pauses on a usage limit or fails",
            style::accent("✓")
        );
        let devices = api
            .notifications()
            .await
            .map(|n| n.devices.len())
            .unwrap_or(1);
        if devices == 0 {
            println!(
                "{}",
                style::dim(&format!(
                    "No browser gets your notifications yet. Turn them on in Settings: {}/settings?tab=notifications",
                    api.base()
                ))
            );
        }
    } else {
        println!("{} Not following {name} any more", style::accent("✓"));
    }
    Ok(())
}

/// What someone a session is shared with may do, in a few words.
fn may(role: SessionRole) -> &'static str {
    match role {
        SessionRole::Viewer => "can view",
        SessionRole::Editor => "can message",
        SessionRole::Owner => "owner",
    }
}

/// The share of `who`: their address in the session's workspace, or
/// their user id.
fn shared_with<'a>(shares: &'a [SessionShare], who: &str) -> Option<&'a SessionShare> {
    let who = who.trim();
    shares
        .iter()
        .find(|sh| sh.user.id.as_str() == who || sh.email.eq_ignore_ascii_case(who))
}

/// `fctl share`: shares a session with someone, or lists who it is shared
/// with.
pub async fn share(server: Option<&str>, args: ShareArgs, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, &args.session).await?;
    let name = format!("{}#{}", s.project_slug, s.number);
    let Some(email) = args.email else {
        let list = api.shares(&s.id.0).await?;
        if json {
            return style::print_json(&list);
        }
        if list.shares.is_empty() {
            println!(
                "{name} isn't shared with anyone outside its project. Share it with `fctl share {name} <email>`."
            );
        }
        for sh in &list.shares {
            println!(
                "{:<28} {:<36} {}",
                style::bold(&sh.user.name),
                sh.email,
                style::dim(may(sh.role))
            );
        }
        return Ok(());
    };
    let role = SessionRole::from(args.role);
    let list = api
        .share(
            &s.id.0,
            &CreateShareRequest {
                email: email.trim().to_owned(),
                role,
            },
        )
        .await?;
    if json {
        return style::print_json(&list);
    }
    let who = shared_with(&list.shares, &email).map_or(email.trim(), |sh| sh.user.name.as_str());
    println!(
        "{} Shared {name} with {who}: {}",
        style::accent("✓"),
        match role {
            SessionRole::Viewer => "they can view it",
            SessionRole::Editor => "they can view it and message its agent",
            SessionRole::Owner => "they own it too",
        }
    );
    Ok(())
}

/// `fctl unshare`.
pub async fn unshare(server: Option<&str>, reference: &str, who: &str, json: bool) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    let name = format!("{}#{}", s.project_slug, s.number);
    let shares = api.shares(&s.id.0).await?.shares;
    let sh = shared_with(&shares, who).with_context(|| {
        format!("{name} isn't shared with {who}. `fctl share {name}` lists who it is.")
    })?;
    let list = api.unshare(&s.id.0, sh.user.id.as_str()).await?;
    if json {
        return style::print_json(&list);
    }
    println!(
        "{} Stopped sharing {name} with {}",
        style::accent("✓"),
        sh.user.name
    );
    Ok(())
}

/// `fctl archive` (`archived`) and `fctl unarchive`.
pub async fn archive(
    server: Option<&str>,
    reference: &str,
    archived: bool,
    json: bool,
) -> Result<()> {
    let api = config::api(server)?;
    let s = resolve(&api, reference).await?;
    let s = api
        .update_session(
            &s.id.0,
            &UpdateSessionRequest {
                title: None,
                description: None,
                archived: Some(archived),
                model: None,
                effort: None,
            },
        )
        .await?;
    if json {
        return style::print_json(&s);
    }
    let name = format!("{}#{}", s.project_slug, s.number);
    if archived {
        println!(
            "{} Archived {name}: lists leave it out, and nothing that happens to its pull requests reaches its agent",
            style::accent("✓")
        );
        println!(
            "{}",
            style::dim(&format!(
                "`fctl sessions --archived` lists it, and `fctl unarchive {name}` brings it back."
            ))
        );
    } else {
        println!(
            "{} Unarchived {name}: lists show it again",
            style::accent("✓")
        );
    }
    Ok(())
}

pub async fn open(server: Option<&str>, target: Option<&str>, claude: bool) -> Result<()> {
    let api = config::api(server)?;
    let url = match target {
        None => api.base().to_owned(),
        Some(t) if t.starts_with("ses_") || t.contains('#') => {
            let s = resolve(&api, t).await?;
            if claude {
                let url = s.remote_control.and_then(|r| r.session_url).context(
                    "This session has no Remote Control link (it needs a full Claude login)",
                )?;
                // Agents report it: nothing but a claude.ai page is opened.
                if !fctl_domain::remote_control::is_session_url(&url) {
                    bail!("This session's Remote Control link isn't a claude.ai page");
                }
                // The Claude app opens the session itself; without one, the browser does.
                if let Some(app) = fctl_domain::remote_control::claude_app_url(&url)
                    && crate::cmd::auth::open_claude_app(&app)
                {
                    return Ok(());
                }
                url
            } else {
                format!("{}/s/{}", api.base(), s.id)
            }
        }
        Some(p) => {
            let p = api.project(p).await?;
            format!("{}/p/{}", api.base(), p.slug)
        }
    };
    if !crate::cmd::auth::open_browser(&url) {
        println!("{url}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hears_why_fctl_agent_refused_a_request_it_read_only_part_of() -> anyhow::Result<()> {
        use tokio::io::AsyncReadExt;
        let dir = tempfile::tempdir()?;
        let socket = dir.path().join("agent.session.sock");
        let listener = tokio::net::UnixListener::bind(&socket)?;
        // An fctl-agent from before files: it reads so much, answers, and
        // closes with the rest unread.
        let agent = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let (read, mut write) = stream.into_split();
            let mut head = vec![0u8; 64 * 1024];
            read.take(64 * 1024).read_exact(&mut head).await?;
            write
                .write_all(b"{\"type\":\"error\",\"error\":{\"code\":\"bad_request\",\"message\":\"The request is larger than fctl-agent takes (8 MiB)\"}}\n")
                .await?;
            write.shutdown().await?;
            anyhow::Ok(())
        });
        let request = SessionRequest::Call {
            session_id: None,
            call: fctl_proto::api::AgentCall::ApiBytes {
                method: "POST".into(),
                path: "/api/v1/sessions/ses_1/attachments?name=big.stl".into(),
                body: Some("A".repeat(4 * 1024 * 1024)),
                content_type: None,
            },
        };
        let reply = ask_agent(&socket, &request).await?;
        agent.await??;
        assert!(
            matches!(reply, SessionReply::Error { ref error } if older_agent(&error.message)),
            "{reply:?}"
        );
        Ok(())
    }

    /// What a stand-in for an autopilot's relay got: each request's
    /// method, path and body.
    type Got = std::sync::Arc<std::sync::Mutex<Vec<(String, String, serde_json::Value)>>>;

    /// A client whose requests go to a stand-in for the relay, which answers
    /// them with `answers` in turn, and then delivers: an `ErrorCode` for
    /// an error with its message, or `None` for a delivery.
    fn relayed(answers: Vec<Option<fctl_proto::ErrorCode>>) -> (Api, Got) {
        use std::sync::{Arc, Mutex};
        let got: Got = Arc::default();
        let answers = Arc::new(Mutex::new(answers.into_iter()));
        let seen = got.clone();
        let relay: fctl_client::Relay = Arc::new(move |method, path, body| {
            let (seen, answers) = (seen.clone(), answers.clone());
            Box::pin(async move {
                let lost = |e: String| fctl_client::Error::Other(e);
                seen.lock().map_err(|e| lost(e.to_string()))?.push((
                    method.to_string(),
                    path,
                    body.unwrap_or_default(),
                ));
                let next = answers.lock().map_err(|e| lost(e.to_string()))?.next();
                Ok(match next.flatten() {
                    Some(code) => {
                        let e = fctl_proto::ApiError::new(code, "Something went wrong");
                        (
                            code.http_status(),
                            serde_json::to_value(e).unwrap_or_default(),
                        )
                    }
                    None => (200, serde_json::json!({ "delivery_id": "dlv_01XYZ" })),
                })
            })
        });
        (Api::relayed("https://app.fctl.sh", relay), got)
    }

    fn got(got: &Got) -> Vec<(String, String, serde_json::Value)> {
        got.lock().map(|g| g.clone()).unwrap_or_default()
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_tried_again_keeps_its_client_id() {
        use fctl_proto::ErrorCode::Internal;
        // It fails twice as D1 might, then delivers.
        let (api, sent) = relayed(vec![Some(Internal), Some(Internal)]);
        let mut retried = Vec::new();
        let r = deliver(
            &api,
            "ses_01ABC",
            "Also add a test",
            Vec::new(),
            "cli_01ABC:5e1f".into(),
            false,
            |e, wait| {
                retried.push((e.api().map(|e| e.code), wait));
            },
        )
        .await;
        assert_eq!(r.ok().map(|r| r.delivery_id.0), Some("dlv_01XYZ".into()));
        assert_eq!(
            retried,
            [1, 3].map(|s| (Some(Internal), Duration::from_secs(s)))
        );
        let first = got(&sent);
        assert_eq!(first.len(), 3);
        assert!(first.iter().all(|(method, path, b)| method == "POST"
            && path == "/api/v1/sessions/ses_01ABC/messages"
            && b["client_id"] == "cli_01ABC:5e1f"
            && b["text"] == "Also add a test"
            && b.get("wake_autopilot").is_none()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_that_wakes_its_autopilot_says_so_each_try() {
        use fctl_proto::ErrorCode::Internal;
        let (api, sent) = relayed(vec![Some(Internal)]);
        let r = deliver(
            &api,
            "ses_01ABC",
            "The keys are in the project's secrets now",
            Vec::new(),
            "cli_01ABC:77aa".into(),
            true,
            |_, _| {},
        )
        .await;
        assert!(r.is_ok());
        let tries = got(&sent);
        assert_eq!(tries.len(), 2);
        assert!(
            tries
                .iter()
                .all(|(_, _, b)| b["wake_autopilot"] == true && b["client_id"] == "cli_01ABC:77aa")
        );
    }

    #[test]
    fn a_message_key_is_its_key_and_what_it_says() {
        let key = |key: &str, text: &str, files: &[(&str, &str)]| {
            let mut f = Fingerprint::new(text);
            for (name, bytes) in files {
                f.file(name, bytes.as_bytes());
            }
            f.key(key)
        };
        let log = [("ci.log", "failed")];
        let first = key("deploy-1", "It's live", &log);
        assert!(first.starts_with("deploy-1:"), "{first}");
        assert_eq!(first.len(), "deploy-1:".len() + 16);
        // The same command again, with the same file: the same.
        assert_eq!(first, key("deploy-1", "It's live", &log));
        // Another message, another file, the file changed, or another key:
        // its own.
        assert_ne!(first, key("deploy-1", "It's live!", &log));
        assert_ne!(first, key("deploy-1", "It's live", &[]));
        assert_ne!(first, key("deploy-1", "It's live", &[("ci.log", "passed")]));
        assert_ne!(first, key("deploy-1", "It's live", &[("cd.log", "failed")]));
        assert_ne!(
            first,
            key("deploy-1", "It's live", &[("ci.log", "failed"), ("b", "")])
        );
        assert_ne!(first, key("deploy-2", "It's live", &log));
        // Parts don't run together: text that holds what a file would.
        assert_ne!(key("k", "x", &[("y", "")]), key("k", "x\0y", &[]));
        assert_ne!(key("k", "x", &[("y", "z")]), key("k", "x", &[("yz", "")]));
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_may_have_arrived_after_a_try_that_failed_for_a_moment() {
        use fctl_proto::ErrorCode::{Conflict, Internal, Unavailable};
        let not_sent = |answers| async move {
            let (api, sent) = relayed(answers);
            let r = deliver(
                &api,
                "ses_01ABC",
                "Also add a test",
                Vec::new(),
                "cli_01ABC:5e1f".into(),
                false,
                |_, _| {},
            )
            .await;
            let tries = got(&sent).len();
            r.err()
                .map(|n| (n.error.api().map(|e| e.code), n.maybe_kept, tries))
        };
        // A refusal at once: nothing was kept.
        assert_eq!(
            not_sent(vec![Some(Conflict)]).await,
            Some((Some(Conflict), false, 1))
        );
        // A refusal after a try that may have kept it (the session failed
        // meanwhile, say).
        assert_eq!(
            not_sent(vec![Some(Internal), Some(Conflict)]).await,
            Some((Some(Conflict), true, 2))
        );
        // Every try failed for a moment.
        assert_eq!(
            not_sent(vec![Some(Unavailable); 4]).await,
            Some((Some(Unavailable), true, 4))
        );
    }

    #[test]
    fn only_a_refusal_keeps_nothing() {
        use fctl_client::Error;
        let api = |code| Error::Api(fctl_proto::ApiError::new(code, "No"));
        let status = |status| Error::Status {
            status,
            body: String::new(),
        };
        assert!(refused(&api(fctl_proto::ErrorCode::Conflict)));
        assert!(refused(&status(404)));
        // It may have done its work before it failed, or answered in a way
        // that couldn't be read.
        assert!(!refused(&api(fctl_proto::ErrorCode::Internal)));
        assert!(!refused(&status(502)));
        assert!(!refused(&status(429)));
        assert!(!refused(&Error::Decode("expected a value".into())));
        assert!(!refused(&Error::Other("fctl-agent hung up".into())));
        assert!(!refused(&Error::Timeout(Duration::from_secs(30))));
    }

    #[test]
    fn a_send_that_gave_up_says_whether_it_went() {
        let n = |maybe_kept| NotSent {
            error: fctl_client::Error::Other("lost".into()),
            maybe_kept,
        };
        assert_eq!(
            not_sent(&n(false), "shop#12", "cli_01ABC", false),
            "The message wasn't sent to shop#12."
        );
        let again = "The message may have reached shop#12 all the same. Run the same command again with --key cli_01ABC, and it goes only if it didn't; or read the transcript first (`fctl logs shop#12`).";
        assert_eq!(not_sent(&n(true), "shop#12", "cli_01ABC", false), again);
        assert_eq!(not_sent(&n(true), "shop#12", "cli_01ABC", true), again);
        // With a key given, an earlier run may have sent it: a session that
        // failed since refuses the run that comes again.
        assert_eq!(
            not_sent(&n(false), "shop#12", "deploy-1", true),
            "This try sent nothing to shop#12, but an earlier one with --key deploy-1 may have: read the transcript to see (`fctl logs shop#12`)."
        );
    }

    #[test]
    fn checks_a_send_key() {
        assert_eq!(send_key(" deploy-ok ").ok().as_deref(), Some("deploy-ok"));
        assert!(send_key("cli_01M7J3ZVE7S7N9XVFJK5KSYJS7").is_ok());
        assert!(send_key(&"k".repeat(SEND_KEY_CHARS)).is_ok());
        assert!(send_key(&"k".repeat(SEND_KEY_CHARS + 1)).is_err());
        assert!(send_key("  ").is_err());
        assert!(send_key("two words").is_err());
        assert!(send_key("tab\there").is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn lookups_through_the_relay_are_tried_once() {
        use fctl_proto::ErrorCode::Internal;
        // Its host tries them again itself.
        let (api, asked) = relayed(vec![Some(Internal), Some(Internal)]);
        let r = resolve(&api, "ses_01ABC").await;
        assert!(r.is_err());
        assert_eq!(
            got(&asked)
                .into_iter()
                .map(|(method, path, _)| (method, path))
                .collect::<Vec<_>>(),
            [("GET".to_owned(), "/api/v1/sessions/ses_01ABC".to_owned())]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn finds_a_session_by_its_number_however_old() {
        let (api, asked) = relayed(vec![Some(fctl_proto::ErrorCode::Internal)]);
        let _ = resolve(&api, "shop#12").await;
        assert_eq!(
            got(&asked)
                .into_iter()
                .map(|(method, path, _)| (method, path))
                .collect::<Vec<_>>(),
            [(
                "GET".to_owned(),
                "/api/v1/sessions?limit=200&project=shop&number=12&reviews=1&archived=1&hidden=1"
                    .to_owned()
            )]
        );
        let session = |number: u32| -> Session {
            serde_json::from_value(serde_json::json!({
                "id": format!("ses_{number}"), "project_id": "prj_1", "project_slug": "shop",
                "number": number, "title": "T", "status": "stopped",
                "created_by": { "id": "usr_1", "name": "Ada" },
                "created_at": 0, "updated_at": 0, "stats": {}, "archived": false
            }))
            .unwrap_or_else(|e| panic!("session: {e}"))
        };
        let found = numbered(vec![session(12)], "shop", 12);
        assert_eq!(found.ok().map(|s| s.id.0), Some("ses_12".into()));
        let none = numbered(Vec::new(), "shop", 12);
        assert_eq!(
            none.err().map(|e| e.to_string()),
            Some("shop has no session #12".into())
        );
        // A control plane that doesn't look sessions up by number gives its
        // latest 200, among which it may not be.
        let older = numbered(vec![session(400), session(399)], "shop", 12);
        assert_eq!(
            older.err().map(|e| e.to_string()),
            Some("shop has no session #12 (or it is older than the last 200)".into())
        );
    }

    #[test]
    fn the_last_turn_starts_at_the_last_message_to_the_agent() {
        let event = |seq: u64, kind: &str, data: serde_json::Value| {
            serde_json::from_value::<SessionEvent>(serde_json::json!({
                "seq": seq, "ts": 0, "kind": kind, "data": data,
            }))
            .ok()
        };
        let message = |seq| {
            event(
                seq,
                "user_message",
                serde_json::json!({"id": format!("dlv_{seq}"), "text": "Go on", "source": "cli"}),
            )
        };
        let said = |seq| {
            event(
                seq,
                "claude",
                serde_json::json!({"type": "result", "result": "Done"}),
            )
        };
        let events: Vec<SessionEvent> = [message(1), said(2), message(3), said(4), said(5)]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(events.len(), 5);
        assert_eq!(turn_start(&events), Some(2));
        assert_eq!(turn_start(&events[3..]), None);
        assert_eq!(turn_start(&[]), None);
    }

    #[test]
    fn edits_go_to_fctl_agent_only_for_its_own_session() {
        let here = |reference: Option<&str>| {
            sandbox_session(
                Some("/home/agent/.fctl/agent.session.sock".into()),
                Some("ses_01ABC".into()),
                reference,
            )
            .map(|(socket, id)| (socket.display().to_string(), id))
        };
        let socket = "/home/agent/.fctl/agent.session.sock".to_owned();
        assert_eq!(here(None), Some((socket.clone(), "ses_01ABC".into())));
        assert_eq!(
            here(Some("ses_01ABC")),
            Some((socket.clone(), "ses_01ABC".into()))
        );
        assert_eq!(
            here(Some("https://app.fctl.sh/s/ses_01ABC")),
            Some((socket, "ses_01ABC".into()))
        );
        assert_eq!(here(Some("my-app#12")), None);
        assert_eq!(here(Some("ses_01XYZ")), None);
        // Outside a sandbox, or with half of its environment.
        assert_eq!(sandbox_session(None, Some("ses_01ABC".into()), None), None);
        assert_eq!(
            sandbox_session(Some("/s.sock".into()), Some(String::new()), None),
            None
        );
    }

    #[test]
    fn subagents_leave_the_session_to_its_agent() {
        let edit = SessionRequest::Edit {
            session_id: None,
            title: Some("Build a task tracker API (agent trial)".into()),
            description: None,
        };
        let memories = SessionRequest::Call {
            session_id: None,
            call: fctl_proto::api::AgentCall::Memories { stale: false },
        };
        let subagent = || Some("af7edac778d315e1b".to_owned());
        let refused = refuse_subagent(subagent(), &edit).map_err(|e| e.to_string());
        assert!(refused.is_err_and(|e| e.contains("only the session's own agent")));
        assert!(refuse_subagent(subagent(), &memories).is_ok());
        // The session's own agent, and a shell that set it empty.
        assert!(refuse_subagent(None, &edit).is_ok());
        assert!(refuse_subagent(Some(String::new()), &edit).is_ok());
    }

    #[test]
    fn sessions_are_shared_for_messages_unless_a_role_is_given() {
        use clap::Parser;
        #[derive(Parser)]
        struct Fctl {
            #[command(flatten)]
            share: ShareArgs,
        }
        let share = |args: &[&str]| {
            Fctl::try_parse_from(std::iter::once("share").chain(args.iter().copied()))
                .ok()
                .map(|f| (f.share.email, SessionRole::from(f.share.role)))
        };
        // Without anyone, it lists the shares.
        assert_eq!(share(&["my-app#12"]), Some((None, SessionRole::Editor)));
        assert_eq!(
            share(&["my-app#12", "grace@example.com"]),
            Some((Some("grace@example.com".into()), SessionRole::Editor))
        );
        assert_eq!(
            share(&["ses_01ABC", "grace@example.com", "--role", "viewer"]),
            Some((Some("grace@example.com".into()), SessionRole::Viewer))
        );
        assert_eq!(
            share(&["my-app#12", "grace@example.com", "--role", "owner"]),
            Some((Some("grace@example.com".into()), SessionRole::Owner))
        );
        assert_eq!(
            share(&["my-app#12", "grace@example.com", "--role", "admin"]),
            None
        );
        assert_eq!(share(&[]), None);
        // A role without anyone to give it to says so.
        assert_eq!(share(&["my-app#12", "--role", "viewer"]), None);
    }

    #[test]
    fn shares_are_found_by_address_or_id() -> Result<()> {
        let shares: Vec<SessionShare> = serde_json::from_value(serde_json::json!([
            { "user": { "id": "usr_1", "name": "Ada" }, "email": "ada@example.com",
              "role": "viewer", "created_at": 1 },
            { "user": { "id": "usr_2", "name": "Grace" }, "email": "grace@example.com",
              "role": "owner", "created_at": 2 }
        ]))?;
        let name = |who: &str| shared_with(&shares, who).map(|sh| sh.user.name.as_str());
        assert_eq!(name("GRACE@example.com "), Some("Grace"));
        assert_eq!(name("usr_1"), Some("Ada"));
        assert_eq!(name("Grace"), None);
        assert_eq!(
            [SessionRole::Viewer, SessionRole::Editor, SessionRole::Owner].map(may),
            ["can view", "can message", "owner"]
        );
        Ok(())
    }

    #[test]
    fn show_says_how_full_claudes_context_is() {
        let mut st = SessionStats::default();
        assert_eq!(context_line(&st), None);
        // From agents that don't say which window Claude works in.
        st.context_tokens = Some(41_250);
        assert_eq!(context_line(&st).as_deref(), Some("41.3k tokens"));
        st.context_window = Some(1_000_000);
        st.compact_at = Some(967_000);
        st.context_tokens = Some(412_345);
        assert_eq!(
            context_line(&st).as_deref(),
            Some("412.3k of 1M tokens (41%) · compacts at 967k")
        );
        st.compact_at = None;
        st.compactions = 2;
        assert_eq!(
            context_line(&st).as_deref(),
            Some("412.3k of 1M tokens (41%) · compacted twice")
        );
        assert_eq!(
            [950, 18_000, 999_949, 999_950, 1_500_000].map(short),
            ["950", "18k", "999.9k", "1M", "1.5M"]
        );
    }

    #[test]
    fn show_lists_every_pull_request_with_its_repository() -> Result<()> {
        let mut s: Session = serde_json::from_value(serde_json::json!({
            "id": "ses_1", "project_id": "prj_1", "project_slug": "app", "number": 1,
            "title": "Fix it", "status": "stopped",
            "created_by": { "id": "usr_1", "name": "Ada" },
            "created_at": 1, "updated_at": 1, "stats": {}, "archived": false,
            "pull_request": { "number": 12, "url": "https://github.com/acme/app/pull/12" }
        }))?;
        // From a control plane before `pull_requests`.
        assert_eq!(
            pull_request_lines(&s, 0),
            ["pr:       app#12 https://github.com/acme/app/pull/12"]
        );
        s.pull_requests = serde_json::from_value(serde_json::json!([
            { "number": 12, "url": "https://github.com/acme/app/pull/12",
              "repo": { "owner": "acme", "name": "app" } },
            { "number": 3, "url": "https://github.com/acme/lib/pull/3",
              "repo": { "owner": "acme", "name": "lib" } }
        ]))?;
        assert_eq!(
            pull_request_lines(&s, 0),
            [
                "prs:      app#12 https://github.com/acme/app/pull/12",
                "          lib#3 https://github.com/acme/lib/pull/3"
            ]
        );
        // Findings fctl held back from the agent, under their pull request.
        s.pull_requests[0].state = Some("open".into());
        s.pull_requests[0].checks = serde_json::from_value(serde_json::json!({
            "passed": 0, "failed": 0, "pending": 0, "at": 1,
            "review": { "state": "commented", "findings": 2, "still_open": 0,
              "session_id": "ses_2", "held_after": 5 }
        }))?;
        assert_eq!(
            pull_request_lines(&s, 0),
            [
                "prs:      app#12 open, fctl's review agent found 2 issues https://github.com/acme/app/pull/12",
                "          held back from the agent after 5 reviews in a row: fctl review pass-on app#1 passes them on",
                "          lib#3 https://github.com/acme/lib/pull/3"
            ]
        );
        // After one review, where the project passes on one at a time.
        if let Some(r) = s.pull_requests[0]
            .checks
            .as_mut()
            .and_then(|c| c.review.as_mut())
        {
            r.held_after = Some(1);
        }
        assert_eq!(
            pull_request_lines(&s, 0)[1],
            "          held back from the agent after 1 review: fctl review pass-on app#1 passes them on"
        );
        // Findings that went to no session.
        if let Some(r) = s.pull_requests[0]
            .checks
            .as_mut()
            .and_then(|c| c.review.as_mut())
        {
            r.held_after = None;
            r.unsent = true;
        }
        assert_eq!(
            pull_request_lines(&s, 0)[1],
            "          its findings went to no session: fctl review pass-on app#1 passes them on to this one"
        );
        // Not once the pull request merged or closed.
        s.pull_requests[0].state = Some("merged".into());
        assert_eq!(
            pull_request_lines(&s, 0)[1],
            "          lib#3 https://github.com/acme/lib/pull/3"
        );
        s.pull_request = None;
        s.pull_requests.clear();
        assert!(pull_request_lines(&s, 0).is_empty());
        Ok(())
    }

    #[test]
    fn show_says_the_state_and_checks_of_each_pull_request() -> Result<()> {
        let hour = 3_600_000;
        let prs: Vec<PullRequestRef> = serde_json::from_value(serde_json::json!([
            { "number": 1, "url": "u1", "state": "merged", "state_changed_at": 0 },
            { "number": 2, "url": "u2", "state": "closed" },
            { "number": 3, "url": "u3", "state": "open",
              "checks": { "passed": 5, "failed": 0, "pending": 0, "at": 1 } },
            { "number": 4, "url": "u4", "state": "draft",
              "checks": { "passed": 2, "failed": 1, "pending": 1, "at": 1 } },
            { "number": 5, "url": "u5", "state": "queued",
              "checks": { "passed": 0, "failed": 0, "pending": 1, "at": 1 } },
            { "number": 6, "url": "u6", "state": "open",
              "checks": { "passed": 0, "failed": 0, "pending": 0, "at": 1 } },
            { "number": 7, "url": "u7" },
            { "number": 8, "url": "u8", "state": "open",
              "checks": { "passed": 9, "failed": 0, "pending": 0, "at": 1,
                "review": { "state": "commented", "findings": 2, "still_open": 0 } } },
            { "number": 9, "url": "u9", "state": "draft",
              "checks": { "passed": 0, "failed": 0, "pending": 0, "at": 1,
                "review": { "state": "running", "findings": 0, "still_open": 0 } } }
        ]))?;
        let said: Vec<_> = prs
            .iter()
            .map(|p| pull_request_state(p, 2 * hour))
            .collect();
        let at = |s: &str| Some(s.to_owned());
        assert_eq!(
            said,
            [
                at("merged 2h ago"),
                at("closed"),
                at("open, checks passed"),
                at("draft, 1 of 4 checks failed"),
                at("queued, 1 check pending"),
                at("open"),
                None,
                at("open, checks passed, fctl's review agent found 2 issues"),
                at("draft, fctl's review agent is reviewing it"),
            ]
        );
        Ok(())
    }

    #[test]
    fn show_says_an_autopilot_started_its_sessions() -> Result<()> {
        let session = |extra: serde_json::Value| -> Result<Session> {
            let mut v = serde_json::json!({
                "id": "ses_1", "project_id": "prj_1", "project_slug": "app", "number": 1,
                "title": "Fix it", "status": "stopped",
                "created_by": { "id": "usr_1", "name": "Carl Oscar Aaro" },
                "created_at": 1, "updated_at": 1, "stats": {}, "archived": false
            });
            if let (Some(v), Some(extra)) = (v.as_object_mut(), extra.as_object()) {
                v.extend(extra.clone());
            }
            Ok(serde_json::from_value(v)?)
        };
        assert_eq!(
            started_lines(&session(serde_json::json!({}))?),
            ["by:       Carl Oscar Aaro"]
        );
        let autopilot = |role: &str| {
            serde_json::json!({
                "autopilot": { "role": role, "project_id": "prj_1", "project_slug": "spaghetti" }
            })
        };
        assert_eq!(
            started_lines(&session(autopilot("crew"))?),
            ["by:       spaghetti's autopilot, for Carl Oscar Aaro"]
        );
        assert_eq!(
            started_lines(&session(autopilot("pilot"))?),
            ["by:       fctl, as spaghetti's autopilot, for Carl Oscar Aaro"]
        );
        assert_eq!(
            started_lines(&session(serde_json::json!({
                "schedule": { "id": "sch_1", "name": "Ship main" }
            }))?),
            ["by:       Carl Oscar Aaro", "schedule: Ship main"]
        );
        assert_eq!(
            started_lines(&session(
                serde_json::json!({ "schedule": { "id": "sch_1" } })
            )?),
            ["by:       Carl Oscar Aaro", "schedule: one deleted since"]
        );
        assert_eq!(
            started_lines(&session(serde_json::json!({
                "service_account": { "id": "sva_1", "name": "Acme portal" }
            }))?),
            ["by:       Carl Oscar Aaro, through the service account Acme portal"]
        );
        assert_eq!(
            started_lines(&session(
                serde_json::json!({ "service_account": { "id": "sva_1" } })
            )?),
            ["by:       Carl Oscar Aaro, through a service account deleted since"]
        );
        Ok(())
    }

    #[test]
    fn since_keeps_the_sessions_at_work_in_that_time() -> Result<()> {
        let session = |status: &str, ended_at: Option<i64>| -> Result<Session> {
            Ok(serde_json::from_value(serde_json::json!({
                "id": "ses_1", "project_id": "prj_1", "project_slug": "app", "number": 1,
                "title": "Fix it", "status": status, "ended_at": ended_at,
                "created_by": { "id": "usr_1", "name": "Ada" },
                "created_at": 1, "updated_at": 1, "stats": {}, "archived": false
            }))?)
        };
        assert!(active_since(&session("running", None)?, 1_000));
        assert!(active_since(&session("idle", None)?, 1_000));
        assert!(active_since(&session("stopped", Some(1_000))?, 1_000));
        assert!(active_since(&session("failed", Some(2_000))?, 1_000));
        assert!(!active_since(&session("stopped", Some(999))?, 1_000));
        assert!(!active_since(&session("stopped", None)?, 1_000));
        assert_eq!(since_arg("1h"), Ok(Since(3_600_000)));
        assert_eq!(since_arg("1h30m"), Ok(Since(5_400_000)));
        assert!(since_arg("0m").is_err());
        assert!(since_arg("an hour").is_err());
        Ok(())
    }
}
