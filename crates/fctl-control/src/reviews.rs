//! Review agents (`fctl_domain::reviews`): a project's settings for them,
//! the review that GitHub's webhook starts when a pull request gets a new
//! commit, its session and its check on the commit, and what the control
//! plane posts for its agent, whose own GitHub token only reads.
//!
//! A review runs as a session of its project, on the Claude subscription of
//! the person the project's review agents run for (its operator). It takes
//! no messages; its agent reviews the pull request at one commit and hands
//! what it found to the control plane (`fctl review submit`, an agent
//! call), which posts it, a summary followed by one review, marks the
//! earlier findings it fixed, says so atop earlier reviews' summaries and
//! completes the check. A new commit stops a review of the pull request
//! that is still under way.
//!
//! Where the instance has an app for review agents (`fctl-review`,
//! `Config::github_review`) and it's installed on the reviewed repository,
//! that app writes the review, so that people tell it apart from what the
//! instance's agents write as its GitHub App; elsewhere the GitHub App
//! does. Which one is settled as the review starts ([`Writer`]): only the
//! app that created a check may change it.

use crate::access;
use crate::config::Config;
use crate::ctx::{Ctx, now_ms};
use crate::db::{int, int_bool, n, opt_int, os, q, s};
use crate::error::{AppError, AppResult, conflict, forbidden, not_found};
use crate::github::{self, Github};
use crate::internal::{self, InitSession, Schedule, Stop};
use crate::model::{CredentialRow, PROJECT_SELECT, ProjectRow, UserRow, user_columns};
use crate::workspaces::ConnectionRow;
use fctl_domain::hooks::Kind as HookKind;
use fctl_domain::reviews::{self as rv, Links, PullRequest};
use fctl_proto::api::{
    FindingThread, PostedReview, PullRequestSummary, Review, ReviewBot, ReviewState,
    SummarizedPullRequest,
};
use fctl_proto::event::{MessageSource, UserMessage};
use fctl_proto::hooks::{HookPerson, HookPullRequest, HookReview};
use fctl_proto::runner::{GithubCredential, StopReason};
use fctl_proto::session::{PullRequestRef, RepoAccess, RepoRef, SessionRef, SessionStats, UserRef};
use fctl_proto::{ApiError, ErrorCode, ProjectId, SessionId, UserId};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use worker::{D1Database, Env};

/// A project's review agents, as D1 keeps them (`project_reviews`).
#[derive(Clone, Debug, Deserialize)]
pub struct SettingsRow {
    #[serde(deserialize_with = "int_bool")]
    pub enabled: bool,
    pub operator_id: Option<String>,
    pub operator_name: Option<String>,
    pub operator_avatar: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub instructions: Option<String>,
    /// The apps whose pull requests start reviews by themselves, as JSON.
    #[serde(default)]
    pub bots: Option<String>,
    /// The repositories whose pull requests they don't review, as JSON.
    #[serde(default)]
    pub skipped_repos: Option<String>,
    /// Each new commit of a draft starts a review; false: drafts wait
    /// until they are marked ready for review.
    #[serde(deserialize_with = "int_bool", default = "yes")]
    pub drafts: bool,
    /// Their agents sum each pull request up at the end of its description
    /// before they review it in depth.
    #[serde(deserialize_with = "int_bool", default)]
    pub description_summary: bool,
    /// The reviews in a row whose findings go to the session that opened
    /// the pull request while nobody messages its agent ([`rounds`]).
    #[serde(deserialize_with = "opt_int", default)]
    pub rounds: Option<i64>,
    pub updated_by: Option<String>,
    pub updater_name: Option<String>,
    pub updater_avatar: Option<String>,
    #[serde(deserialize_with = "int")]
    pub updated_at: i64,
}

impl SettingsRow {
    pub fn operator(&self) -> Option<UserRef> {
        Some(UserRef {
            id: UserId(self.operator_id.clone()?),
            name: self.operator_name.clone().unwrap_or_default(),
            avatar_url: self.operator_avatar.clone(),
        })
    }

    pub fn updater(&self) -> Option<UserRef> {
        Some(UserRef {
            id: UserId(self.updated_by.clone()?),
            name: self.updater_name.clone().unwrap_or_default(),
            avatar_url: self.updater_avatar.clone(),
        })
    }
}

fn yes() -> bool {
    true
}

/// Whether each new commit of a draft starts a review in a project with
/// these settings (`None`: none yet), as of other pull requests.
pub fn drafts(conf: Option<&SettingsRow>) -> bool {
    conf.is_none_or(|c| c.drafts)
}

/// The reviews in a row whose findings go to the session that opened the
/// pull request while nobody messages its agent, in a project with these
/// settings (`None`: none yet).
pub fn rounds(conf: Option<&SettingsRow>) -> u32 {
    rv::stored_rounds(conf.and_then(|c| c.rounds))
}

/// The apps whose pull requests start reviews by themselves in a project
/// with these settings (`None`: none yet), as their bots are named.
pub fn bots(conf: Option<&SettingsRow>) -> Vec<String> {
    match conf {
        Some(c) => rv::stored_bots(c.bots.as_deref()),
        None => rv::default_bots(),
    }
}

/// A project's review agents; `None` until someone set them.
pub async fn settings(db: &D1Database, project_id: &str) -> AppResult<Option<SettingsRow>> {
    q(
        db,
        "SELECT r.enabled, r.operator_id, ou.name AS operator_name, ou.avatar_url AS operator_avatar, \
         r.model, r.effort, r.instructions, r.bots, r.skipped_repos, r.drafts, r.description_summary, r.rounds, r.updated_by, \
         uu.name AS updater_name, \
         uu.avatar_url AS updater_avatar, r.updated_at FROM project_reviews r \
         LEFT JOIN users ou ON ou.id = r.operator_id LEFT JOIN users uu ON uu.id = r.updated_by \
         WHERE r.project_id = ?",
        &[s(project_id)],
    )?
    .first()
    .await
}

/// What D1 says of a review while fctl posts it (`submit`), which the API
/// shows as under way.
const POSTING: &str = "posting";

/// A review, with its session (`reviews` and `sessions`).
#[derive(Clone, Debug, Deserialize)]
pub struct ReviewRow {
    pub session_id: String,
    pub project_id: String,
    pub repo: String,
    #[serde(deserialize_with = "int")]
    pub number: i64,
    pub head_sha: String,
    pub url: String,
    pub title: Option<String>,
    pub author: Option<String>,
    #[serde(deserialize_with = "int_bool", default)]
    pub draft: bool,
    #[serde(deserialize_with = "int_bool", default)]
    pub fork: bool,
    #[serde(deserialize_with = "int_bool", default)]
    pub trusted: bool,
    pub previous_sha: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub installation_id: Option<i64>,
    /// The review app's installation that writes its check and comments,
    /// where that app reached the repository as it started.
    #[serde(deserialize_with = "opt_int", default)]
    pub review_installation_id: Option<i64>,
    #[serde(deserialize_with = "opt_int", default)]
    pub check_run_id: Option<i64>,
    pub check_error: Option<String>,
    pub state: String,
    pub reason: Option<String>,
    #[serde(deserialize_with = "int", default)]
    pub findings: i64,
    #[serde(deserialize_with = "int", default)]
    pub resolved: i64,
    #[serde(deserialize_with = "int", default)]
    pub still_open: i64,
    pub review_url: Option<String>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    #[serde(deserialize_with = "opt_int", default)]
    pub finished_at: Option<i64>,
    #[serde(deserialize_with = "int", default)]
    pub session_number: i64,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub stats: Option<String>,
    pub operator_id: String,
    pub operator_name: Option<String>,
    pub operator_avatar: Option<String>,
    /// The pull request's branch, which its session is named after.
    #[serde(default)]
    pub head_ref: Option<String>,
    /// The summary it put in the pull request's description, as JSON.
    #[serde(default)]
    pub pull_request_summary: Option<String>,
    /// Its findings went to no session (`unsent_findings`).
    #[serde(deserialize_with = "int_bool", default)]
    pub unsent: bool,
}

/// SELECT for [`ReviewRow`]; `WHERE` and `ORDER BY` follow.
const REVIEW_SELECT: &str = "SELECT rv.session_id, rv.project_id, rv.repo, rv.number, rv.head_sha, rv.url, \
    rv.title, rv.author, rv.draft, rv.fork, rv.trusted, rv.previous_sha, rv.installation_id, rv.review_installation_id, \
    rv.check_run_id, rv.check_error, rv.state, \
    rv.reason, rv.findings, rv.resolved, rv.still_open, rv.review_url, rv.created_at, rv.finished_at, \
    rv.pull_request_summary, rv.unsent_findings IS NOT NULL AS unsent, \
    s.number AS session_number, s.status AS status, s.stats AS stats, s.created_by AS operator_id, \
    u.name AS operator_name, u.avatar_url AS operator_avatar, s.branch AS head_ref \
    FROM reviews rv JOIN sessions s ON s.id = rv.session_id LEFT JOIN users u ON u.id = s.created_by";

impl ReviewRow {
    pub fn repo(&self) -> Option<RepoRef> {
        RepoRef::parse(&self.repo)
    }

    pub fn state(&self) -> ReviewState {
        if self.state == POSTING {
            return ReviewState::Running;
        }
        ReviewState::parse(&self.state)
    }

    pub fn number(&self) -> u64 {
        u64::try_from(self.number).unwrap_or_default()
    }

    /// The summary it put in the pull request's description, where it did.
    pub fn summary(&self) -> Option<PullRequestSummary> {
        self.pull_request_summary
            .as_deref()
            .and_then(|j| serde_json::from_str(j).ok())
    }

    pub fn to_review(&self) -> Option<Review> {
        let stats: SessionStats = self
            .stats
            .as_deref()
            .and_then(|j| serde_json::from_str(j).ok())
            .unwrap_or_default();
        Some(Review {
            session_id: SessionId(self.session_id.clone()),
            session_number: u32::try_from(self.session_number).unwrap_or_default(),
            status: self
                .status
                .as_deref()
                .and_then(fctl_proto::session::SessionStatus::parse)
                .unwrap_or(fctl_proto::session::SessionStatus::Failed),
            state: self.state(),
            reason: self.reason.clone(),
            repo: self.repo()?,
            number: self.number(),
            url: self.url.clone(),
            title: self.title.clone(),
            author: self.author.clone(),
            draft: self.draft,
            head_sha: self.head_sha.clone(),
            findings: count(self.findings),
            resolved: count(self.resolved),
            still_open: count(self.still_open),
            review_url: self.review_url.clone(),
            check_error: self.check_error.clone(),
            operator: UserRef {
                id: UserId(self.operator_id.clone()),
                name: self.operator_name.clone().unwrap_or_default(),
                avatar_url: self.operator_avatar.clone(),
            },
            created_at: self.created_at,
            finished_at: self.finished_at,
            busy_ms: stats.busy_ms,
            opened_by: None,
            pull_request_summary: self.summary(),
            unsent: self.unsent,
        })
    }
}

fn count(n: i64) -> u32 {
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

/// The review of a review agent's session.
pub async fn of_session(db: &D1Database, session_id: &str) -> AppResult<Option<ReviewRow>> {
    q(
        db,
        &format!("{REVIEW_SELECT} WHERE rv.session_id = ?"),
        &[s(session_id)],
    )?
    .first()
    .await
}

/// The reviews in a row whose findings go to the session that opened the
/// pull request while nobody messages its agent, as the review agents of
/// the project that review `review` (its session) is of pass them on now:
/// the default where fctl kept no record of it.
pub async fn rounds_of(db: &D1Database, review: &str) -> AppResult<u32> {
    let Some(row) = of_session(db, review).await? else {
        return Ok(rv::DEFAULT_ROUNDS);
    };
    Ok(rounds(settings(db, &row.project_id).await?.as_ref()))
}

/// What D1 keeps of the reviews of sessions `ids`, by session: the
/// project, the pull request and commit each reviews, how it went and what
/// it found, which sessions' pull requests show with their checks
/// (`crate::pull_requests`).
pub async fn kept(db: &D1Database, ids: &[&str]) -> AppResult<BTreeMap<String, rv::Kept>> {
    #[derive(Deserialize)]
    struct Row {
        session_id: String,
        project_id: String,
        repo: String,
        #[serde(deserialize_with = "int")]
        number: i64,
        head_sha: String,
        state: String,
        #[serde(deserialize_with = "int", default)]
        findings: i64,
        #[serde(deserialize_with = "int", default)]
        still_open: i64,
        review_url: Option<String>,
        #[serde(deserialize_with = "int_bool", default)]
        unsent: bool,
    }
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows: Vec<Row> = q(
        db,
        "SELECT session_id, project_id, repo, number, head_sha, state, findings, still_open, review_url, \
         unsent_findings IS NOT NULL AS unsent FROM reviews WHERE session_id IN (SELECT value FROM json_each(?1))",
        &[s(&json!(ids).to_string())],
    )?
    .all()
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let state = if r.state == POSTING {
                ReviewState::Running
            } else {
                ReviewState::parse(&r.state)
            };
            let kept = rv::Kept {
                project_id: ProjectId(r.project_id),
                repo: RepoRef::parse(&r.repo)?,
                number: u64::try_from(r.number).ok()?,
                head_sha: r.head_sha,
                state,
                findings: count(r.findings),
                still_open: count(r.still_open),
                review_url: r.review_url.as_deref().and_then(rv::posted_link),
                unsent: r.unsent,
            };
            Some((r.session_id, kept))
        })
        .collect())
}

/// The sessions whose agents opened the pull requests of reviews `rows`,
/// by review, as [`pass_on`] picks the one it sends findings to: where
/// fctl's GitHub App opened one, of the first 20 sessions to list it, in
/// the order they started, in workspaces connected to the account the
/// review answered for ([`answered_for`]), the one on its branch, else the
/// first (`rv::opener`). Only those in their review's project.
pub async fn openers(
    db: &D1Database,
    cfg: &Config,
    rows: &[ReviewRow],
) -> AppResult<BTreeMap<String, SessionRef>> {
    /// A session that lists one of the pull requests, by its place among
    /// them.
    #[derive(Deserialize)]
    struct Lister {
        #[serde(deserialize_with = "int")]
        pull: i64,
        session_id: String,
        project_id: String,
        #[serde(deserialize_with = "int")]
        session_number: i64,
        title: String,
        branch: Option<String>,
    }
    /// A pull request, as `pull_request_sessions` names it, with GitHub's
    /// ids of the account and installation its review answered for, which
    /// hold the sessions that list it.
    type Pull = (String, i64, Option<(u64, u64)>);
    let app = app_login(cfg);
    // The connections of each review's workspace: those of a project's
    // reviews are its own.
    let mut connections: BTreeMap<&str, Vec<ConnectionRow>> = BTreeMap::new();
    let mut pulls: Vec<Pull> = Vec::new();
    let mut asked: Vec<(&ReviewRow, usize)> = Vec::new();
    for r in rows {
        let Some(repo) = r.repo() else {
            continue;
        };
        if !rv::by_app(r.author.as_deref(), app.as_deref()) {
            continue;
        }
        if !connections.contains_key(r.project_id.as_str()) {
            let of_workspace = match crate::spec::project_row(db, &r.project_id).await? {
                Some(p) => crate::workspaces::connections(db, p.workspace_id()).await?,
                None => Vec::new(),
            };
            connections.insert(&r.project_id, of_workspace);
        }
        let answered = connections
            .get(r.project_id.as_str())
            .and_then(|c| answered_in(c, r, &repo));
        let pull = (crate::pull_requests::key(&repo), r.number, answered);
        let at = match pulls.iter().position(|p| *p == pull) {
            Some(at) => at,
            None => {
                pulls.push(pull);
                pulls.len() - 1
            }
        };
        asked.push((r, at));
    }
    if asked.is_empty() {
        return Ok(BTreeMap::new());
    }
    let pulls: Vec<Value> = pulls
        .iter()
        .map(|(repo, number, answered)| {
            json!([repo, number, answered.map(|a| a.0), answered.map(|a| a.1)])
        })
        .collect();
    // As `crate::pull_requests::listed_by` lists them for one pull request.
    let listed: Vec<Lister> = q(
        db,
        &format!(
            "SELECT pull, session_id, project_id, session_number, title, branch FROM ( \
             SELECT j.key AS pull, l.session_id AS session_id, s.project_id AS project_id, \
             s.number AS session_number, s.title AS title, s.branch AS branch, \
             ROW_NUMBER() OVER (PARTITION BY j.key ORDER BY s.created_at, s.id) AS place \
             FROM json_each(?1) j \
             JOIN pull_request_sessions l ON l.repo = json_extract(j.value, '$[0]') \
             AND l.number = json_extract(j.value, '$[1]') \
             JOIN sessions s ON s.id = l.session_id \
             WHERE NOT EXISTS (SELECT 1 FROM reviews rv WHERE rv.session_id = l.session_id) \
             AND CASE WHEN json_extract(j.value, '$[2]') IS NULL THEN {} ELSE {} END) \
             WHERE place <= 20 ORDER BY place",
            crate::pull_requests::in_reach(None),
            crate::pull_requests::in_reach(Some((
                "json_extract(j.value, '$[2]')",
                "json_extract(j.value, '$[3]')"
            ))),
        ),
        &[s(&json!(pulls).to_string())],
    )?
    .all()
    .await?;
    let mut by_pull: BTreeMap<i64, Vec<&Lister>> = BTreeMap::new();
    for l in &listed {
        by_pull.entry(l.pull).or_default().push(l);
    }
    Ok(asked
        .into_iter()
        .filter_map(|(r, at)| {
            let listing = by_pull.get(&i64::try_from(at).ok()?)?;
            let branches: Vec<Option<&str>> = listing.iter().map(|l| l.branch.as_deref()).collect();
            let opener = listing.get(rv::opener(&branches, r.head_ref.as_deref())?)?;
            (opener.project_id == r.project_id).then(|| {
                let session = SessionRef {
                    id: SessionId(opener.session_id.clone()),
                    number: count(opener.session_number),
                    title: opener.title.clone(),
                };
                (r.session_id.clone(), session)
            })
        })
        .collect())
}

/// A project's reviews, newest first: before `before`, at most `limit`.
pub async fn list(
    db: &D1Database,
    project_id: &str,
    before: Option<i64>,
    limit: i64,
) -> AppResult<Vec<ReviewRow>> {
    q(
        db,
        &format!(
            "{REVIEW_SELECT} WHERE rv.project_id = ?1 AND (?2 IS NULL OR rv.created_at < ?2) \
             ORDER BY rv.created_at DESC LIMIT ?3"
        ),
        &[s(project_id), crate::db::on(before), n(limit)],
    )?
    .all()
    .await
}

// ───────────────────────────── who runs them ─────────────────────────────

/// What a review runs as: the operator and their Claude connection.
pub struct Operator {
    pub user: UserRow,
    pub credential: CredentialRow,
}

/// The person a project's reviews run for and their Claude connection, or
/// why no review can run on their subscription now: there is nobody, or
/// they can no longer start sessions in the project (they left it or its
/// workspace, or were disabled), or they have no Claude connection.
pub async fn operator(
    db: &D1Database,
    project: &ProjectRow,
    conf: &SettingsRow,
) -> AppResult<Result<Operator, String>> {
    let Some(id) = conf.operator_id.as_deref() else {
        return Ok(Err(
            "Nobody runs them: turning them on runs them on your Claude subscription.".into(),
        ));
    };
    let user: Option<UserRow> = q(
        db,
        &format!("SELECT {} FROM users u WHERE u.id = ?", user_columns("u")),
        &[s(id)],
    )?
    .first()
    .await?;
    let name = conf
        .operator_name
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "The person they ran for".into());
    let Some(user) = user.filter(UserRow::is_active) else {
        return Ok(Err(format!(
            "They run on {name}'s Claude subscription, and {name}'s account is gone or disabled. A project owner runs them on theirs."
        )));
    };
    let row: Option<ProjectRow> = q(
        db,
        &format!("{PROJECT_SELECT} WHERE p.id = ?2"),
        &[s(&user.id), s(&project.id)],
    )?
    .first()
    .await?;
    let settings = crate::instance::settings(db).await?;
    let role = row.and_then(|r| access::project_role(&user, &settings, None, &r));
    if !fctl_domain::perm::can_start_sessions(role) {
        return Ok(Err(format!(
            "They run on {name}'s Claude subscription, and {name} can no longer start sessions in this project. A project owner runs them on theirs."
        )));
    }
    let credential =
        crate::api::sessions::credential_for(db, &user, project.workspace_id()).await?;
    let Some(credential) = credential else {
        return Ok(Err(format!(
            "They run on {name}'s Claude subscription, and {name} has no Claude connection. They connect one under Settings → Claude, or a project owner runs reviews on theirs."
        )));
    };
    Ok(Ok(Operator { user, credential }))
}

/// The repositories a project's agents may write to: its primary
/// repository and those it lists as read and write. Its review agents
/// review their pull requests, but those its owners skip ([`repos`]).
pub async fn writable(db: &D1Database, project: &ProjectRow) -> AppResult<Vec<RepoRef>> {
    let mut repos: Vec<RepoRef> = project.repo().into_iter().collect();
    for g in crate::spec::grants(db, &project.id).await? {
        if g.access == RepoAccess::Write
            && let Some(r) = g.repo()
            && !repos.iter().any(|x| x.same(&r))
        {
            repos.push(r);
        }
    }
    Ok(repos)
}

/// The repositories a project's agents may write to, as its review agents
/// take them: the primary repository first.
pub struct Repos {
    /// Those whose pull requests they review.
    pub reviewed: Vec<RepoRef>,
    /// Those whose pull requests they don't, as the project's owners chose.
    pub skipped: Vec<RepoRef>,
}

/// The repositories whose pull requests a project's review agents review
/// with these settings (`None`: none yet), and those they skip.
pub async fn repos(
    db: &D1Database,
    project: &ProjectRow,
    conf: Option<&SettingsRow>,
) -> AppResult<Repos> {
    let skipped = rv::stored_skipped(conf.and_then(|c| c.skipped_repos.as_deref()));
    let (reviewed, skipped) = rv::split_repos(&writable(db, project).await?, &skipped);
    Ok(Repos { reviewed, skipped })
}

/// Takes `repo` off the repositories a project's review agents skip, as it
/// stops being one its agents may write to (removed from the project, made
/// read only, or no longer its primary repository): linked again, it is
/// reviewed, as a new one is. For a batch with that change.
pub fn unskip(db: &D1Database, project_id: &str, repo: &RepoRef) -> AppResult<crate::db::Query> {
    q(
        db,
        "UPDATE project_reviews SET skipped_repos = (SELECT json_group_array(k.value) \
         FROM json_each(project_reviews.skipped_repos) k WHERE lower(k.value) != ?2) \
         WHERE project_id = ?1 AND EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid(project_reviews.skipped_repos) \
         THEN project_reviews.skipped_repos END) k WHERE lower(k.value) = ?2)",
        &[s(project_id), s(&repo.full_name().to_ascii_lowercase())],
    )
}

// ───────────────────────────── apps that start reviews ─────────────────────────────

/// The apps that opened the newest pull requests in the repositories the
/// project's review agents review, from their branches (`rv::bots_query`),
/// through the installations its workspace connected; repositories it
/// can't reach are left out.
pub async fn seen_bots(ctx: &Ctx, project: &ProjectRow) -> AppResult<Vec<ReviewBot>> {
    let gh = github::from_config(&ctx.cfg, ctx.now)?;
    let conf = settings(&ctx.db, &project.id).await?;
    let mut by_installation: Vec<(u64, Vec<RepoRef>)> = Vec::new();
    for repo in repos(&ctx.db, project, conf.as_ref())
        .await?
        .reviewed
        .into_iter()
        .take(rv::MAX_BOTS_REPOS)
    {
        let inst = match connected(ctx, project, &repo).await {
            Ok(inst) => inst,
            Err(e) => {
                worker::console_log!(
                    "not reading the pull requests of {}: {}",
                    repo.full_name(),
                    e.0.message
                );
                continue;
            }
        };
        match by_installation.iter_mut().find(|(i, _)| *i == inst) {
            Some((_, list)) => list.push(repo),
            None => by_installation.push((inst, vec![repo])),
        }
    }
    let mut answers = Vec::new();
    for (inst, list) in by_installation {
        answers.push(gh.lookup(inst, rv::bots_query(&list)).await?);
    }
    Ok(rv::bots_seen(&answers, app_login(&ctx.cfg).as_deref()))
}

/// The app someone names (`rv::bot_login`), as GitHub shows it through an
/// installation of the project's: `None` where it shows none by that name,
/// as it shows no other account's private apps.
pub async fn find_bot(ctx: &Ctx, project: &ProjectRow, name: &str) -> AppResult<Option<ReviewBot>> {
    let Some(login) = rv::bot_login(name) else {
        return Err(AppError(ApiError::validation(
            "bots",
            "Name a GitHub App as renovate, renovate[bot] or https://github.com/apps/renovate",
        )));
    };
    let gh = github::from_config(&ctx.cfg, ctx.now)?;
    let mut why = None;
    // Any installation of the project's shows it, skipped repositories' too.
    for repo in writable(&ctx.db, project).await? {
        match connected(ctx, project, &repo).await {
            Ok(inst) => {
                let slug = login.trim_end_matches("[bot]");
                return Ok(gh.app(inst, slug).await?.as_ref().and_then(rv::app_found));
            }
            Err(e) => why = Some(e),
        }
    }
    Err(why.unwrap_or_else(|| {
        AppError(ApiError::validation(
            "bots",
            "This project has no repository its agents may write to, through which fctl would ask GitHub. Link one under Repositories.",
        ))
    }))
}

/// Why no review of the project starts now, or would start once its
/// review agents are on.
pub async fn problem(
    cfg: &Config,
    db: &D1Database,
    project: &ProjectRow,
    conf: Option<&SettingsRow>,
) -> AppResult<Option<String>> {
    let Some(gh) = cfg.github.as_ref() else {
        return Ok(Some(
            "This instance has no GitHub App, so nothing reviews pull requests. Its admins set one up (docs/self-hosting.md).".into(),
        ));
    };
    let repos = repos(db, project, conf).await?;
    if repos.reviewed.is_empty() && repos.skipped.is_empty() {
        return Ok(Some(
            "This project has no repository its agents may write to, whose pull requests they would review. Link one under Repositories.".into(),
        ));
    }
    if repos.reviewed.is_empty() {
        return Ok(Some(
            "They skip each of this project's repositories, so no pull request gets a review. Its owners turn one back on under Settings.".into(),
        ));
    }
    if let Some(conf) = conf.filter(|c| c.enabled)
        && let Err(why) = operator(db, project, conf).await?
    {
        return Ok(Some(why));
    }
    if gh.webhook_secret.is_none() {
        return Ok(Some(
            "This instance takes no GitHub webhooks, so no review starts on its own when a pull request changes; reviews people ask for still run. Its admins set GITHUB_WEBHOOK_SECRET.".into(),
        ));
    }
    Ok(None)
}

// ───────────────────────────── starting reviews ─────────────────────────────

/// What came of starting a review.
pub enum Started {
    /// A new review, by its session.
    Review(String),
    /// The commit has its review already.
    Already,
    /// No review runs, and why.
    Skipped(String),
}

/// Starts the reviews a `pull_request` delivery asks for: one in each
/// project whose review agents are on and review its repository (its
/// agents may write to it, and its owners don't skip it), and its drafts
/// where it is one, through the installation the project's workspace
/// connected. Returns how many started.
pub async fn on_delivery(ctx: &Ctx, payload: &Value) -> AppResult<usize> {
    let Some((action, pr)) = rv::delivered(payload) else {
        return Ok(0);
    };
    // A merged or closed pull request owes no session its reviews'
    // findings, before the sessions that list it hear of it.
    if !pr.open {
        drop_unsent(&ctx.db, &pr.repo, pr.number, None).await;
    }
    if !rv::starts_review(&action, &pr) {
        return Ok(0);
    }
    // A review runs on its operator's Claude subscription, whose token is in
    // its sandbox, where Claude acts on what the pull request says: text in
    // anyone's pull request could make it hand that token over, with nobody
    // in the project having looked. Only pull requests of people who may
    // write to the repository, fctl's own agents' and those of the apps the
    // project's owners chose (whose code its agent doesn't run) start one by
    // themselves; anyone else's waits for someone in the project to ask for
    // it (`POST /api/v1/projects/{id}/reviews`).
    let app = app_login(&ctx.cfg);
    if !rv::could_start_by_itself(&pr, app.as_deref()) {
        worker::console_log!(
            "not reviewing {}#{} by itself: its author can't write to the repository",
            pr.repo.full_name(),
            pr.number
        );
        return Ok(0);
    }
    // Whether its author may write, as GitHub says once asked: what their
    // association says of them doesn't tell (`rv::may_write`).
    let mut trusted: Option<bool> = None;
    let sent_by = payload.pointer("/installation/id").and_then(Value::as_u64);
    #[derive(Deserialize)]
    struct Id {
        id: String,
    }
    let key = pr.repo.full_name().to_ascii_lowercase();
    // Projects whose owners skip the repository leave its pull requests to
    // the others: another project's review agents review them, say.
    let ids: Vec<Id> = q(
        &ctx.db,
        "SELECT p.id AS id FROM project_reviews r JOIN projects p ON p.id = r.project_id \
         WHERE r.enabled = 1 AND p.archived_at IS NULL AND (lower(p.repo_owner || '/' || p.repo_name) = ?1 \
         OR EXISTS (SELECT 1 FROM project_repos pr WHERE pr.project_id = p.id AND pr.access = 'write' \
           AND lower(pr.owner || '/' || pr.name) = ?1)) \
         AND NOT EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid(r.skipped_repos) THEN r.skipped_repos END) k \
           WHERE lower(k.value) = ?1) ORDER BY p.created_at LIMIT 20",
        &[s(&key)],
    )?
    .all()
    .await?;
    let mut started = 0;
    for Id { id } in ids {
        let Some(project) = crate::spec::project_row(&ctx.db, &id).await? else {
            continue;
        };
        let conf = settings(&ctx.db, &id).await?;
        // Its owners leave drafts until they're marked ready for review,
        // whose delivery starts the review.
        if rv::waits_until_ready(&pr, drafts(conf.as_ref())) {
            worker::console_log!(
                "not reviewing {}#{} in {} yet: its owners leave drafts until they're ready for review",
                pr.repo.full_name(),
                pr.number,
                project.slug
            );
            continue;
        }
        let by_bot = rv::by_bot(&pr, &bots(conf.as_ref()));
        if !by_bot && !rv::may_write(&pr) && !rv::trusted(&pr, app.as_deref(), false) {
            worker::console_log!(
                "not reviewing {}#{} by itself in {}: its owners don't let {} start reviews",
                pr.repo.full_name(),
                pr.number,
                project.slug,
                pr.author.as_deref().unwrap_or("its app")
            );
            continue;
        }
        let inst = match reach(ctx, &project, &pr.repo).await {
            Ok(inst) => inst,
            Err(e) => {
                worker::console_log!(
                    "no review of {}#{} in {}: {}",
                    pr.repo.full_name(),
                    pr.number,
                    project.slug,
                    e.0.message
                );
                continue;
            }
        };
        // Only the installation the workspace connected speaks for it.
        if sent_by.is_some_and(|s| s != inst) {
            continue;
        }
        let trust = match trusted {
            Some(t) => t,
            None => {
                let t = author_trusted(ctx, &pr, inst).await;
                trusted = Some(t);
                t
            }
        };
        if !trust && !by_bot {
            worker::console_log!(
                "not reviewing {}#{} by itself in {}: GitHub doesn't say {} may write to the repository",
                pr.repo.full_name(),
                pr.number,
                project.slug,
                pr.author.as_deref().unwrap_or("its author")
            );
            continue;
        }
        match start(ctx, &project, &pr, inst, None, trust).await {
            Ok(Started::Review(_)) => started += 1,
            Ok(Started::Already) => {}
            Ok(Started::Skipped(why)) => worker::console_log!(
                "no review of {}#{} in {}: {why}",
                pr.repo.full_name(),
                pr.number,
                project.slug
            ),
            Err(e) => worker::console_error!(
                "starting a review of {}#{} in {}: {}",
                pr.repo.full_name(),
                pr.number,
                project.slug,
                e.0.message
            ),
        }
    }
    Ok(started)
}

/// Whether `pr`'s review agent may run its code ([`rv::trusted`]): it is
/// fctl's own app's, or its author may write to the repository, as GitHub
/// says when asked through installation `inst`, since a member of its
/// organization or a collaborator may only read it. When GitHub doesn't
/// say, it isn't: the review waits for someone to ask for it, and its
/// agent runs none of it.
pub async fn author_trusted(ctx: &Ctx, pr: &PullRequest, inst: u64) -> bool {
    let app = app_login(&ctx.cfg);
    if !rv::asks_whether_author_writes(pr, app.as_deref()) {
        return rv::trusted(pr, app.as_deref(), false);
    }
    let Some(login) = pr.author.as_deref() else {
        return false;
    };
    let gh = match github::from_config(&ctx.cfg, ctx.now) {
        Ok(gh) => gh,
        Err(e) => {
            worker::console_error!("asking whether @{login} may write: {}", e.0.message);
            return false;
        }
    };
    let writes = match gh.permission(inst, &pr.repo, login).await {
        Ok(Ok(answer)) => fctl_domain::follow_ups::can_write(&answer),
        Ok(Err(why)) => {
            worker::console_log!(
                "GitHub didn't say whether @{login} may write to {}: {why}",
                pr.repo.full_name()
            );
            false
        }
        Err(e) => {
            worker::console_error!(
                "asking whether @{login} may write to {}: {}",
                pr.repo.full_name(),
                e.0.message
            );
            false
        }
    };
    rv::trusted(pr, app.as_deref(), writes)
}

/// The installation of the GitHub App through which `project` reaches
/// `repo` for a review: one whose pull requests its review agents review
/// (its agents may write to it, and its owners don't skip it), of an
/// account its workspace connected, within the repositories the workspace
/// may use.
pub async fn reach(ctx: &Ctx, project: &ProjectRow, repo: &RepoRef) -> AppResult<u64> {
    let conf = settings(&ctx.db, &project.id).await?;
    let repos = repos(&ctx.db, project, conf.as_ref()).await?;
    if let Some(r) = repos.skipped.iter().find(|r| r.same(repo)) {
        return Err(AppError(ApiError::validation(
            "pull_request",
            format!(
                "This project's review agents skip {}: its pull requests get no review here. Its owners turn it back on under Settings.",
                r.full_name()
            ),
        )));
    }
    if !repos.reviewed.iter().any(|r| r.same(repo)) {
        return Err(AppError(ApiError::validation(
            "pull_request",
            "Review agents review pull requests in the repositories this project's agents may write to",
        )));
    }
    connected(ctx, project, repo).await
}

/// The installation of the GitHub App through which `project`'s workspace
/// reaches `repo`: of an account it connected, within the repositories it
/// may use.
async fn connected(ctx: &Ctx, project: &ProjectRow, repo: &RepoRef) -> AppResult<u64> {
    let connections = crate::workspaces::connections(&ctx.db, project.workspace_id()).await?;
    let allowed = crate::workspaces::scope(&connections, &repo.owner)
        .is_some_and(|scope| scope.allows(&repo.name));
    if !allowed {
        return Err(forbidden(&format!(
            "This project's workspace may not use {}. Its admins connect {} under the workspace's GitHub tab.",
            repo.full_name(),
            repo.owner
        )));
    }
    let gh = github::from_config(&ctx.cfg, ctx.now)?;
    crate::workspaces::installation(&ctx.db, &gh, &connections, &repo.owner).await
}

/// A review that [`put`] put in D1, which [`start`] starts.
struct Put {
    /// Its session.
    id: SessionId,
    /// What its agent is asked to do.
    task: String,
    /// Its pull request, as its session lists it.
    listed: PullRequestRef,
    /// The person it runs for.
    operator: String,
    /// What the reviews of the pull request it stops are told.
    because: String,
}

/// Puts a review of `pr` at its head in `project` in D1 at `now`, for
/// [`start`] to start: its session, queued, and its row in `reviews`, the
/// commit's next attempt. `Err`: it put none, and what [`start`] answers
/// instead: `Skipped` where its review agents are off or can't run, or a
/// newer commit has its review; `Already` where a delivery is about a
/// commit that has its review, and where another delivery about the
/// commit, or another person asking for it, put the review in meanwhile,
/// which `reviews_commit` keeps to one.
async fn put(
    db: &D1Database,
    now: i64,
    project: &ProjectRow,
    pr: &PullRequest,
    inst: u64,
    asked_by: Option<&UserRow>,
    trusted: bool,
) -> AppResult<Result<Put, Started>> {
    let Some(conf) = settings(db, &project.id).await?.filter(|c| c.enabled) else {
        return Ok(Err(Started::Skipped("its review agents are off".into())));
    };
    let op = match operator(db, project, &conf).await? {
        Ok(op) => op,
        Err(why) => return Ok(Err(Started::Skipped(why))),
    };
    let key = pr.repo.full_name().to_ascii_lowercase();
    #[derive(Deserialize)]
    struct Attempt {
        #[serde(deserialize_with = "opt_int", default)]
        attempt: Option<i64>,
    }
    let last: Option<Attempt> = q(
        db,
        "SELECT MAX(attempt) AS attempt FROM reviews WHERE project_id = ? AND repo_key = ? AND number = ? AND head_sha = ?",
        &[s(&project.id), s(&key), n(pr.number as i64), s(&pr.head_sha)],
    )?
    .first()
    .await?;
    let attempt = match (last.and_then(|a| a.attempt), asked_by) {
        (Some(_), None) => return Ok(Err(Started::Already)),
        (Some(a), Some(_)) => a + 1,
        (None, _) => 0,
    };
    // Deliveries come out of order: one about an older head, late, starts
    // nothing in place of the review of a newer one.
    if asked_by.is_none()
        && let Some(updated) = pr.updated_at
    {
        #[derive(Deserialize)]
        struct Newest {
            #[serde(deserialize_with = "opt_int", default)]
            at: Option<i64>,
        }
        let newest: Option<Newest> = q(
            db,
            "SELECT MAX(pr_updated_at) AS at FROM reviews WHERE project_id = ? AND repo_key = ? AND number = ?",
            &[s(&project.id), s(&key), n(pr.number as i64)],
        )?
        .first()
        .await?;
        if newest.and_then(|n| n.at).is_some_and(|at| at > updated) {
            return Ok(Err(Started::Skipped(
                "a newer commit of it has its review already".into(),
            )));
        }
    }
    #[derive(Deserialize)]
    struct Head {
        head_sha: String,
    }
    let previous: Option<Head> = q(
        db,
        "SELECT head_sha FROM reviews WHERE project_id = ? AND repo_key = ? AND number = ? AND head_sha != ? \
         AND state IN ('passed', 'commented') ORDER BY created_at DESC LIMIT 1",
        &[s(&project.id), s(&key), n(pr.number as i64), s(&pr.head_sha)],
    )?
    .first()
    .await?;
    let previous = previous.map(|h| h.head_sha);
    let because = if asked_by.is_some() && attempt > 0 {
        "Someone asked for another review of this commit.".to_owned()
    } else {
        format!(
            "A newer commit came, {}: fctl reviews that one instead.",
            rv::short(&pr.head_sha)
        )
    };

    let id = fctl_domain::ids::session_id(now);
    let title = rv::title(pr);
    let task = rv::task(pr, previous.as_deref());
    let listed = PullRequestRef {
        number: pr.number,
        url: pr.url.clone(),
        title: Some(pr.title.clone()),
        state: Some(if pr.draft { "draft" } else { "open" }.to_owned()),
        repo: Some(pr.repo.clone()),
        ..Default::default()
    };
    let pull_requests = serde_json::to_string(&[&listed])?;
    let statements = vec![
        q(
            db,
            "UPDATE projects SET session_counter = session_counter + 1 WHERE id = ?",
            &[s(&project.id)],
        )?,
        q(
            db,
            "INSERT INTO sessions (id, project_id, number, title, prompt, status, created_by, credential_id, branch, base_branch, \
             model, effort, claude_session_id, stats, created_at, updated_at, last_activity_at, github_access, pull_requests) \
             VALUES (?1, ?2, (SELECT session_counter FROM projects WHERE id = ?2), ?3, ?4, 'queued', ?5, ?6, ?7, ?8, ?9, ?10, ?11, '{}', ?12, ?12, ?12, 'read', ?13)",
            &[
                s(id.as_str()),
                s(&project.id),
                s(&title),
                s(&task),
                s(&op.user.id),
                s(&op.credential.id),
                s(&pr.head_ref),
                s(&pr.base_ref),
                os(conf.model.as_deref()),
                os(conf.effort.as_deref()),
                s(&fctl_domain::ids::uuid_v4()),
                n(now),
                s(&pull_requests),
            ],
        )?,
        q(
            db,
            "INSERT INTO reviews (session_id, project_id, repo, repo_key, number, head_sha, attempt, url, title, author, draft, \
             fork, trusted, previous_sha, pr_updated_at, installation_id, state, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'running', ?)",
            &[
                s(id.as_str()),
                s(&project.id),
                s(&pr.repo.full_name()),
                s(&key),
                n(pr.number as i64),
                s(&pr.head_sha),
                n(attempt),
                s(&pr.url),
                s(&pr.title),
                os(pr.author.as_deref()),
                crate::db::b(pr.draft),
                crate::db::b(pr.fork),
                crate::db::b(trusted),
                os(previous.as_deref()),
                crate::db::on(pr.updated_at),
                n(inst as i64),
                n(now),
            ],
        )?,
    ];
    if let Err(e) = crate::db::batch(db, statements).await {
        // Another delivery about the same commit, or another person asking
        // for it, started it meanwhile, which reviews_commit keeps to one:
        // asked again, as D1's errors don't say which (AppError hides
        // them).
        let started: Option<Value> = q(
            db,
            "SELECT 1 AS found FROM reviews WHERE project_id = ? AND repo_key = ? AND number = ? AND head_sha = ? AND attempt = ?",
            &[s(&project.id), s(&key), n(pr.number as i64), s(&pr.head_sha), n(attempt)],
        )?
        .first()
        .await?;
        if started.is_some() {
            return Ok(Err(Started::Already));
        }
        return Err(e);
    }
    Ok(Ok(Put {
        id,
        task,
        listed,
        operator: op.user.id,
        because,
    }))
}

/// Starts a review of `pr` at its head in `project`, through installation
/// `inst`, as its review agents' operator: a session, its row in
/// `reviews`, and on GitHub its check and a reaction. A review of the pull
/// request still under way stops: the new one takes its place. `asked_by`:
/// the person who asked for it; a delivery's review of a commit that has
/// one already isn't repeated. `trusted`: its agent may run the pull
/// request's code ([`author_trusted`]).
pub async fn start(
    ctx: &Ctx,
    project: &ProjectRow,
    pr: &PullRequest,
    inst: u64,
    asked_by: Option<&UserRow>,
    trusted: bool,
) -> AppResult<Started> {
    let Put {
        id,
        task,
        listed,
        operator,
        because,
    } = match put(&ctx.db, ctx.now, project, pr, inst, asked_by, trusted).await? {
        Ok(put) => put,
        Err(started) => return Ok(started),
    };
    // The reviews of the pull request still under way stop: this one takes
    // their place. Only once it is in, so that a delivery that turns out
    // to repeat another stops nothing.
    supersede(ctx, project, pr, inst, id.as_str(), &because).await?;
    let session = crate::spec::session_row(&ctx.db, id.as_str())
        .await?
        .ok_or_else(|| crate::error::internal("the review's session vanished"))?
        .to_session(None);
    let stub = internal::session_stub(&ctx.env, id.as_str())?;
    let _: Value = internal::post(
        &stub,
        "/init",
        &InitSession {
            session,
            prompt: UserMessage {
                slack: None,
                ticket: None,
                autopilot: None,
                wake: None,
                id: fctl_domain::ids::delivery_id(ctx.now),
                author: None,
                text: task,
                source: MessageSource::System,
                attachments: Vec::new(),
                follow_up: None,
                review: None,
            },
        },
    )
    .await?;
    let fleet = internal::fleet_stub(&ctx.env)?;
    let _: Value = internal::post(
        &fleet,
        "/schedule",
        &Schedule {
            session_id: id.clone(),
        },
    )
    .await?;
    // So that what GitHub says of it reaches the session.
    if let Err(e) = crate::pull_requests::track(&ctx.db, id.as_str(), &[listed]).await {
        worker::console_error!("following a reviewed pull request: {}", e.0.message);
    }
    ctx.audit_in(
        Some(project.workspace_id()),
        "review.started",
        Some(id.as_str()),
        Some(json!({
            "project": project.slug,
            "pull_request": format!("{}#{}", pr.repo.full_name(), pr.number),
            "commit": pr.head_sha,
            "operator": operator,
            "asked_by": asked_by.map(|u| &u.id),
        })),
    );
    // Its check and the reaction that says fctl picked the pull request up,
    // after the answer: GitHub's webhook waits for it ten seconds at most.
    let (env, cfg, pr, session_id) = (ctx.env.clone(), ctx.cfg.clone(), pr.clone(), id.0.clone());
    ctx.defer(async move {
        to_webhooks(&env, &session_id, HookKind::ReviewQueued).await;
        announce(&env, &cfg, &pr, inst, &session_id).await
    });
    Ok(Started::Review(id.0))
}

/// The GitHub App's bot, as pull requests name their author:
/// `fctl[bot]`.
fn app_login(cfg: &Config) -> Option<String> {
    cfg.github.as_ref().map(|g| format!("{}[bot]", g.slug))
}

/// The instance's apps whose comments with fctl's mark are its reviews',
/// by slug: the GitHub App, and the app review agents post as.
fn apps(cfg: &Config) -> Vec<&str> {
    cfg.github
        .iter()
        .chain(&cfg.github_review)
        .map(|g| g.slug.as_str())
        .collect()
}

/// What a review's agent is told and checks out (`SessionSpec::review`):
/// with `summarize`, to sum the pull request up in its description first.
pub fn spec_of(
    row: &ReviewRow,
    head_ref: &str,
    base_ref: &str,
    summarize: bool,
    project: Option<&str>,
) -> Option<fctl_proto::runner::ReviewSpec> {
    let repo = row.repo()?;
    let pr = PullRequest {
        repo: repo.clone(),
        number: row.number(),
        url: row.url.clone(),
        title: row.title.clone().unwrap_or_default(),
        head_sha: row.head_sha.clone(),
        head_ref: head_ref.to_owned(),
        base_ref: base_ref.to_owned(),
        author: row.author.clone(),
        association: None,
        draft: row.draft,
        open: true,
        fork: row.fork,
        updated_at: None,
    };
    Some(fctl_proto::runner::ReviewSpec {
        instructions: rv::instructions(&pr, row.trusted, summarize, project),
        repo,
        number: pr.number,
        url: pr.url,
        title: pr.title,
        head_sha: pr.head_sha,
        head_ref: pr.head_ref,
        base_ref: pr.base_ref,
        previous_sha: row.previous_sha.clone(),
    })
}

/// Shows on GitHub that a review started: its check on the commit, queued
/// until a runner takes the session, and an eyes reaction on the pull
/// request. Keeps the check's id, or why GitHub has none, as soon as GitHub
/// answers: a review that starts, posts or ends meanwhile changes the check
/// only once fctl has its id. One that ended meanwhile gets its check
/// ended here ([`settle`]).
async fn announce(
    env: &Env,
    cfg: &Config,
    pr: &PullRequest,
    inst: u64,
    session_id: &str,
) -> AppResult<()> {
    /// What became of the review while its check was being created.
    enum Meanwhile {
        Nothing,
        Started,
        Ended,
    }
    let db = env.d1("DB")?;
    let session_url = cfg.url(&format!("/s/{session_id}"));
    let writer = Writer::starting(cfg, inst, &pr.repo).await?;
    let (gh, token) = (&writer.gh, &writer.token);
    let meanwhile = async {
        let mut check_error = writer.no_checks.clone();
        let mut check = None;
        if check_error.is_none() {
            match gh
                .create_check(
                    token,
                    &pr.repo,
                    rv::check_create(&pr.head_sha, session_id, &session_url),
                )
                .await
            {
                Ok(Ok(id)) => check = Some(id),
                Ok(Err(why)) => check_error = Some(format!("GitHub refused the check: {why}")),
                Err(e) => check_error = Some(format!("GitHub refused the check: {}", e.0.message)),
            }
        }
        q(
            &db,
            "UPDATE reviews SET check_run_id = ?, check_error = ?, review_installation_id = ? WHERE session_id = ?",
            &[
                crate::db::on(check.and_then(|c| i64::try_from(c).ok())),
                os(check_error.as_deref()),
                crate::db::on(writer.review_installation()),
                s(session_id),
            ],
        )?
        .run()
        .await?;
        match gh.react(token, &pr.repo, pr.number, "eyes").await {
            Ok(Ok(())) => {}
            Ok(Err(why)) => worker::console_error!("reacting to a pull request: {why}"),
            Err(e) => worker::console_error!("reacting to a pull request: {}", e.0.message),
        }
        let Some(check) = check else {
            return Ok(Meanwhile::Nothing);
        };
        let Some(row) = of_session(&db, session_id).await? else {
            return Ok(Meanwhile::Nothing);
        };
        if row.state().is_done() {
            return Ok(Meanwhile::Ended);
        }
        // Posting, it completes the check itself.
        if row.state == POSTING || row.status.as_deref().is_none_or(|st| st == "queued") {
            return Ok(Meanwhile::Nothing);
        }
        let _ = gh
            .update_check(
                token,
                &pr.repo,
                check,
                rv::check_running(true, &pr.head_sha, &session_url),
            )
            .await;
        // A review that posted or ended as its check went in progress.
        let ended = of_session(&db, session_id).await?;
        if ended.is_some_and(|row| row.state().is_done()) {
            return Ok(Meanwhile::Ended);
        }
        Ok::<_, AppError>(Meanwhile::Started)
    }
    .await;
    writer.revoke().await;
    match meanwhile? {
        Meanwhile::Nothing => {}
        Meanwhile::Started => look_again(env, cfg, &db, &pr.repo, pr.number).await,
        Meanwhile::Ended => settle(env, cfg, &db, session_id).await?,
    }
    Ok(())
}

/// Review `row` as D1 has it now, with its check's id where D1 kept
/// neither that nor why GitHub has none: [`announce`] creates the check
/// after the review starts, and the Worker may go away before it keeps the
/// id, which leaves the check queued for good. GitHub has it among the
/// commit's checks, by the review's session, as the app that created it;
/// fctl keeps it, with the review app's installation where that app did.
/// A check not created yet, or never, leaves `row` as it is.
async fn with_check(cfg: &Config, db: &D1Database, row: ReviewRow) -> ReviewRow {
    found_check(cfg, db, row).await.0
}

/// [`with_check`], and whether fctl couldn't tell if GitHub has a check
/// for it: GitHub or D1 didn't answer, failed, or limited the rate, so
/// that the check may be there still, without its id. Not where nothing
/// could change it anyway: the instance has no GitHub App, or GitHub
/// refuses its token for good (`review_app::gone`).
async fn found_check(cfg: &Config, db: &D1Database, row: ReviewRow) -> (ReviewRow, bool) {
    if row.check_run_id.is_some() || row.check_error.is_some() {
        return (row, false);
    }
    let row = match of_session(db, &row.session_id).await {
        Ok(Some(now)) => now,
        Ok(None) => return (row, false),
        Err(e) => {
            worker::console_error!("reading review {}: {}", row.session_id, e.0.message);
            return (row, true);
        }
    };
    if row.check_run_id.is_some() || row.check_error.is_some() {
        return (row, false);
    }
    let (Some(repo), Some(inst)) = (
        row.repo(),
        row.installation_id.and_then(|i| u64::try_from(i).ok()),
    ) else {
        return (row, false);
    };
    // Either of the instance's apps may have created it, and either's token
    // reads both's checks, where it may read checks: the review app's first,
    // as the review starts with it where it can.
    let now = now_ms();
    let Ok(gh) = github::from_config(cfg, now) else {
        return (row, false);
    };
    let apps = apps(cfg);
    let mut unsure = false;
    let mut found = None;
    let review = github::review_app(cfg, now);
    let review_at = match &review {
        Some(review) => match review_installation(&gh, review, &repo).await {
            Ok(at) => at,
            Err(e) => {
                worker::console_error!(
                    "finding {} on {} for review {}'s check: {}",
                    review.slug(),
                    repo.full_name(),
                    row.session_id,
                    e.0.message
                );
                // Not where GitHub says the GitHub App isn't installed on
                // the account (`Github::installation`), which lasts.
                unsure = e.0.code != ErrorCode::Forbidden;
                None
            }
        },
        None => None,
    };
    if let (Some(review), Some(at)) = (&review, review_at) {
        match look_for_check(review, at, &repo, &row, &apps).await {
            Ok(f) => found = f,
            Err(u) => unsure |= u,
        }
    }
    if found.is_none() {
        match look_for_check(&gh, inst, &repo, &row, &apps).await {
            Ok(f) => found = f,
            Err(u) => unsure |= u,
        }
    }
    let Some((check, app)) = found else {
        return (row, unsure);
    };
    // The review app's installation that created it, which alone may
    // change it: where it no longer reaches the repository, nothing can
    // (the GitHub App can't, `Writer::of`), and where fctl couldn't tell
    // for now, the check stays owed.
    let review_at = if app.eq_ignore_ascii_case(gh.slug()) {
        None
    } else if review_at.is_some() {
        review_at
    } else {
        return (row, unsure);
    };
    worker::console_log!(
        "review {}: found its check {check}, by {app}, whose id fctl hadn't kept",
        row.session_id
    );
    let kept = async {
        q(
            db,
            "UPDATE reviews SET check_run_id = ?, review_installation_id = ? WHERE session_id = ? \
             AND check_run_id IS NULL AND check_error IS NULL",
            &[
                crate::db::on(i64::try_from(check).ok()),
                crate::db::on(review_at.and_then(|at| i64::try_from(at).ok())),
                s(&row.session_id),
            ],
        )?
        .run()
        .await?;
        of_session(db, &row.session_id).await
    }
    .await;
    match kept {
        Ok(Some(now)) => (now, false),
        Ok(None) => (row, false),
        Err(e) => {
            worker::console_error!("keeping review {}'s check: {}", row.session_id, e.0.message);
            (row, true)
        }
    }
}

/// Review `row`'s check among its commit's, as app `gh`'s installation
/// `at` reads them: the one one of `apps` created for its session, and
/// which. `Err` where it couldn't tell, with whether that may pass (no
/// answer, a failure or a rate limit) rather than last (an installation
/// gone, or one that may not read checks).
async fn look_for_check<'b>(
    gh: &Github<'_>,
    at: u64,
    repo: &RepoRef,
    row: &ReviewRow,
    apps: &[&'b str],
) -> Result<Option<(u64, &'b str)>, bool> {
    let passes = |what: &str, status: u16, why: &str| {
        worker::console_error!(
            "finding review {}'s check as {}: {what}: {why}",
            row.session_id,
            gh.slug()
        );
        !fctl_domain::review_app::gone(status, why) && fctl_domain::review_app::passes(status, why)
    };
    let token = match gh.try_review_token(at, repo).await {
        Ok(Ok((token, None))) => token,
        // It may not read checks.
        Ok(Ok((token, Some(_)))) => {
            gh.revoke_installation_token(&token).await;
            return Err(false);
        }
        Ok(Err((status, why))) => return Err(passes("a token", status, &why)),
        Err(e) => {
            worker::console_error!("finding review {}'s check: {}", row.session_id, e.0.message);
            return Err(true);
        }
    };
    let found = gh
        .find_check(
            &token,
            repo,
            &row.head_sha,
            rv::CHECK_NAME,
            &row.session_id,
            apps,
        )
        .await;
    gh.revoke_installation_token(&token).await;
    match found {
        Ok(Ok(found)) => Ok(found),
        Ok(Err((status, why))) => Err(passes("the commit's checks", status, &why)),
        Err(e) => {
            worker::console_error!("finding review {}'s check: {}", row.session_id, e.0.message);
            Err(true)
        }
    }
}

/// Makes the check of review `session_id`, which ended, say how it ended,
/// as D1 kept it ([`rv::check_kept`]): for one whose id fctl didn't have
/// as it ended, or that GitHub didn't change then. A check GitHub can't
/// change for now (no answer, a failure or a rate limit) stays owed
/// (`reviews.check_owed`), for the hourly job to try again ([`sweep`]);
/// one nothing can change any more, or that there isn't, doesn't.
async fn settle(env: &Env, cfg: &Config, db: &D1Database, session_id: &str) -> AppResult<()> {
    let Some(row) = of_session(db, session_id).await? else {
        return Ok(());
    };
    if !row.state().is_done() {
        return Ok(());
    }
    let (row, unsure) = found_check(cfg, db, row).await;
    let owed = match row.check_run_id.and_then(|c| u64::try_from(c).ok()) {
        // No check, or none fctl could find for now: then the hourly job
        // looks again.
        None => unsure,
        Some(check) => match Writer::of(cfg, &row).await {
            Err(e) => {
                worker::console_error!("ending review {session_id}'s check: {}", e.0.message);
                true
            }
            Ok(Written::Gone(why)) => {
                worker::console_error!("not ending review {session_id}'s check: {why}");
                false
            }
            Ok(Written::Writer(repo, writer)) => {
                let r = match Pages::on(cfg, db, &row).await {
                    Ok(pages) => {
                        let body = rv::check_kept(
                            row.state(),
                            row.reason.as_deref(),
                            usize::try_from(row.findings).unwrap_or_default(),
                            usize::try_from(row.still_open).unwrap_or_default(),
                            row.review_url.as_deref(),
                            &pages.links(&row),
                        );
                        match body {
                            Some(body) => {
                                writer
                                    .gh
                                    .update_check(&writer.token, &repo, check, body)
                                    .await
                            }
                            None => Ok(Ok(())),
                        }
                    }
                    Err(e) => Err(e),
                };
                writer.revoke().await;
                match r {
                    Ok(Ok(())) => {
                        look_again(env, cfg, db, &repo, row.number()).await;
                        false
                    }
                    Ok(Err((status, why))) => {
                        worker::console_error!("ending review {session_id}'s check: {why}");
                        fctl_domain::review_app::passes(status, &why)
                    }
                    Err(e) => {
                        worker::console_error!(
                            "ending review {session_id}'s check: {}",
                            e.0.message
                        );
                        true
                    }
                }
            }
        },
    };
    owe_check(db, session_id, owed).await;
    Ok(())
}

/// Notes whether review `session_id`'s check may still say it runs though
/// the review ended (`reviews.check_owed`), for [`sweep`] to end it.
async fn owe_check(db: &D1Database, session_id: &str, owed: bool) {
    let done = async {
        q(
            db,
            "UPDATE reviews SET check_owed = ? WHERE session_id = ?",
            &[n(i64::from(owed)), s(session_id)],
        )?
        .run()
        .await
    }
    .await;
    if let Err(e) = done {
        worker::console_error!("noting review {session_id}'s check: {}", e.0.message);
    }
}

/// Stops the reviews of `pr` in `project` that are still under way, but
/// `new`, for `because`: the review of a newer commit, or of the same one
/// again, takes their place. Their checks say so.
async fn supersede(
    ctx: &Ctx,
    project: &ProjectRow,
    pr: &PullRequest,
    inst: u64,
    new: &str,
    because: &str,
) -> AppResult<()> {
    let gone = mark_superseded(
        &ctx.db,
        &project.id,
        &pr.repo.full_name().to_ascii_lowercase(),
        pr.number,
        new,
        because,
        ctx.now,
    )
    .await?;
    if gone.is_empty() {
        return Ok(());
    }
    let (env, ids) = (
        ctx.env.clone(),
        gone.iter()
            .map(|g| g.session_id.clone())
            .collect::<Vec<_>>(),
    );
    ctx.defer(async move {
        for id in ids {
            to_webhooks(&env, &id, HookKind::ReviewCancelled).await;
        }
        Ok(())
    });
    let fleet = internal::fleet_stub(&ctx.env)?;
    for g in &gone {
        let stopped: AppResult<Value> = internal::post(
            &fleet,
            "/stop",
            &Stop {
                session_id: SessionId(g.session_id.clone()),
                reason: StopReason::User,
                destroy: false,
            },
        )
        .await;
        if let Err(e) = stopped {
            worker::console_error!("stopping review {}: {}", g.session_id, e.0.message);
        }
    }
    // Only the app that created a check may change it: by the review app's
    // installation each review started with, else the GitHub App's.
    let mut checks: BTreeMap<Option<u64>, Vec<(String, u64)>> = BTreeMap::new();
    for g in &gone {
        if let Some(check) = g.check_run_id.and_then(|c| u64::try_from(c).ok()) {
            let by = g.review_installation_id.and_then(|i| u64::try_from(i).ok());
            checks
                .entry(by)
                .or_default()
                .push((g.session_id.clone(), check));
        }
    }
    if checks.is_empty() {
        return Ok(());
    }
    let (cfg, repo, because) = (ctx.cfg.clone(), pr.repo.clone(), because.to_owned());
    let env = ctx.env.clone();
    ctx.defer(async move {
        let db = env.d1("DB")?;
        let now = now_ms();
        for (by, checks) in checks {
            let (gh, at) = match by {
                Some(review) => match github::review_app(&cfg, now) {
                    Some(gh) => (gh, review),
                    None => continue,
                },
                None => match github::from_config(&cfg, now) {
                    Ok(gh) => (gh, inst),
                    Err(e) => {
                        worker::console_error!(
                            "ending superseded reviews' checks: {}",
                            e.0.message
                        );
                        continue;
                    }
                },
            };
            let token = match gh.review_token(at, &repo).await {
                Ok((token, _)) => token,
                Err(e) => {
                    // GitHub may take them later: the hourly job tries again.
                    worker::console_error!("ending superseded reviews' checks: {}", e.0.message);
                    for (session_id, _) in &checks {
                        owe_check(&db, session_id, true).await;
                    }
                    continue;
                }
            };
            for (session_id, check) in checks {
                let url = cfg.url(&format!("/s/{session_id}"));
                let body = rv::check_ended(ReviewState::Superseded, &because, &url);
                let owed = match gh.update_check(&token, &repo, check, body).await {
                    Ok(Ok(())) => false,
                    Ok(Err((status, why))) => {
                        worker::console_error!("ending a superseded review's check: {why}");
                        fctl_domain::review_app::passes(status, &why)
                    }
                    Err(e) => {
                        worker::console_error!(
                            "ending a superseded review's check: {}",
                            e.0.message
                        );
                        true
                    }
                };
                if owed {
                    owe_check(&db, &session_id, true).await;
                }
            }
            gh.revoke_installation_token(&token).await;
        }
        Ok(())
    });
    Ok(())
}

/// A review that a newer one took the place of ([`mark_superseded`]).
#[derive(Deserialize)]
struct Gone {
    session_id: String,
    #[serde(deserialize_with = "opt_int", default)]
    check_run_id: Option<i64>,
    #[serde(deserialize_with = "opt_int", default)]
    review_installation_id: Option<i64>,
}

/// Marks the reviews of pull request `number` of `repo_key` in project
/// `project_id` that are still under way, but `new`, superseded, for
/// `because`, at `now`. Those whose check fctl has no id of, nor why GitHub
/// has none, owe it (`check_owed`): `announce` may not have kept it yet, or
/// ever.
async fn mark_superseded(
    db: &D1Database,
    project_id: &str,
    repo_key: &str,
    number: u64,
    new: &str,
    because: &str,
    now: i64,
) -> AppResult<Vec<Gone>> {
    q(
        db,
        "UPDATE reviews SET state = 'superseded', reason = ?, finished_at = ?, \
         check_owed = CASE WHEN check_run_id IS NULL AND check_error IS NULL THEN 1 ELSE check_owed END \
         WHERE project_id = ? AND repo_key = ? \
         AND number = ? AND state = 'running' AND session_id != ? RETURNING session_id, check_run_id, review_installation_id",
        &[
            s(because),
            n(now),
            s(project_id),
            s(repo_key),
            n(number as i64),
            s(new),
        ],
    )?
    .all()
    .await
}

// ───────────────────────────── the session's course ─────────────────────────────

/// The app a review writes its check and comments with, its installation
/// on the reviewed repository's account, and a token of it for that
/// repository alone ([`Github::review_token`]), which never leaves the
/// control plane: revoke it with [`Writer::revoke`].
struct Writer<'a> {
    gh: Github<'a>,
    inst: u64,
    token: GithubCredential,
    /// Why the token can't write checks, where it can't.
    no_checks: Option<String>,
    /// It's the app review agents post as (`Config::github_review`).
    review: bool,
}

/// What came of finding a review's writer ([`Writer::of`]).
enum Written<'a> {
    /// The app that writes it, and the reviewed repository.
    Writer(RepoRef, Writer<'a>),
    /// Nothing can write it any more, and why: its check stays as it is.
    Gone(String),
}

impl<'a> Writer<'a> {
    /// The writer of a review that starts now in a workspace that reaches
    /// `repo` through the GitHub App's installation `inst`: the review app,
    /// where it's installed on the same account and reaches `repo`, else
    /// the GitHub App.
    async fn starting(cfg: &'a Config, inst: u64, repo: &RepoRef) -> AppResult<Writer<'a>> {
        let now = now_ms();
        let gh = github::from_config(cfg, now)?;
        if let Some(review) = github::review_app(cfg, now) {
            match review_installation(&gh, &review, repo).await {
                Ok(Some(at)) => match review.review_token(at, repo).await {
                    Ok((token, no_checks)) => {
                        return Ok(Writer {
                            gh: review,
                            inst: at,
                            token,
                            no_checks,
                            review: true,
                        });
                    }
                    Err(e) => worker::console_error!(
                        "{} writes the review of {} instead of {}: {}",
                        gh.slug(),
                        repo.full_name(),
                        review.slug(),
                        e.0.message
                    ),
                },
                Ok(None) => {}
                Err(e) => worker::console_error!(
                    "finding {} on {}: {}",
                    review.slug(),
                    repo.full_name(),
                    e.0.message
                ),
            }
        }
        let (token, no_checks) = gh.review_token(inst, repo).await?;
        Ok(Writer {
            gh,
            inst,
            token,
            no_checks,
            review: false,
        })
    }

    /// The writer of review `row`, the app it started with, and the
    /// repository: the GitHub App once the review app's installation is
    /// gone or no longer reaches the repository, though only the review app
    /// could change the check it created. [`Written::Gone`] when nothing can
    /// write it for good: GitHub refuses the GitHub App's token too, as
    /// gone (`fctl_domain::review_app::gone`), or the instance has no GitHub
    /// App. Fails when GitHub doesn't answer, or refuses a token otherwise,
    /// which may pass: the agent submits its review again, and a review
    /// that ended stays under way for the hourly job to end it (`ended`,
    /// `sweep`).
    async fn of(cfg: &'a Config, row: &ReviewRow) -> AppResult<Written<'a>> {
        let Some(repo) = row.repo() else {
            return Ok(Written::Gone("it names no repository".into()));
        };
        let now = now_ms();
        let review_at = row
            .review_installation_id
            .and_then(|i| u64::try_from(i).ok());
        if let (Some(review), Some(at)) = (github::review_app(cfg, now), review_at) {
            match review.try_review_token(at, &repo).await? {
                Ok((token, no_checks)) => {
                    let writer = Writer {
                        gh: review,
                        inst: at,
                        token,
                        no_checks,
                        review: true,
                    };
                    return Ok(Written::Writer(repo, writer));
                }
                // Uninstalled, suspended or no longer reaching the repository
                // since: the GitHub App writes instead.
                Err((status, msg)) if fctl_domain::review_app::gone(status, &msg) => {
                    worker::console_error!(
                        "{} can't write review {} any more: {msg}",
                        review.slug(),
                        row.session_id
                    );
                }
                // Anything else may pass, a secondary rate limit say, and the
                // GitHub App couldn't change the review app's check.
                Err((status, msg)) => {
                    return Err(crate::error::unavailable(&format!(
                        "GitHub refused {}'s token ({status}): {msg}",
                        review.slug()
                    )));
                }
            }
        }
        let Ok(gh) = github::from_config(cfg, now) else {
            return Ok(Written::Gone("the instance has no GitHub App".into()));
        };
        let Some(inst) = row.installation_id.and_then(|i| u64::try_from(i).ok()) else {
            return Ok(Written::Gone("it names no installation".into()));
        };
        match gh.try_review_token(inst, &repo).await? {
            Ok((token, no_checks)) => {
                let writer = Writer {
                    gh,
                    inst,
                    token,
                    no_checks,
                    review: false,
                };
                Ok(Written::Writer(repo, writer))
            }
            Err((status, msg)) if fctl_domain::review_app::gone(status, &msg) => Ok(Written::Gone(
                format!("GitHub refused {}'s token: {msg}", gh.slug()),
            )),
            Err((status, msg)) => Err(crate::error::unavailable(&format!(
                "GitHub refused {}'s token ({status}): {msg}",
                gh.slug()
            ))),
        }
    }

    /// The instance's other app, for fctl's earlier comments on `repo`
    /// that it wrote rather than this one: the GitHub App through the
    /// installation review `row` started with, or the review app where it
    /// reaches `repo`. `None` when it can't write there.
    async fn other(&self, cfg: &'a Config, row: &ReviewRow, repo: &RepoRef) -> Option<Writer<'a>> {
        let now = now_ms();
        let (gh, inst, review) = if self.review {
            let inst = row.installation_id.and_then(|i| u64::try_from(i).ok())?;
            (github::from_config(cfg, now).ok()?, inst, false)
        } else {
            let gh = github::review_app(cfg, now)?;
            let inst = match gh.installation_of(repo).await {
                Ok(found) => found?.id,
                Err(e) => {
                    worker::console_error!(
                        "finding {} on {}: {}",
                        gh.slug(),
                        repo.full_name(),
                        e.0.message
                    );
                    return None;
                }
            };
            (gh, inst, true)
        };
        match gh.review_token(inst, repo).await {
            Ok((token, no_checks)) => Some(Writer {
                gh,
                inst,
                token,
                no_checks,
                review,
            }),
            Err(e) => {
                worker::console_error!(
                    "{}'s token for its earlier comments: {}",
                    gh.slug(),
                    e.0.message
                );
                None
            }
        }
    }

    /// Whether it wrote what `by` wrote, an app as [`apps`] names it.
    fn wrote(&self, by: Option<&str>) -> bool {
        by.is_none_or(|by| by.eq_ignore_ascii_case(self.gh.slug()))
    }

    /// The review app's installation, which `reviews` keeps.
    fn review_installation(&self) -> Option<i64> {
        self.review.then(|| i64::try_from(self.inst).ok()).flatten()
    }

    async fn revoke(&self) {
        self.gh.revoke_installation_token(&self.token).await;
    }
}

/// The review app's installation that reaches `repo`, where it's on the
/// account the GitHub App's installation there is on, by GitHub's id of
/// it: both are found by the account's login, which can change hands, and
/// the GitHub App's installation is the one the workspace connected.
async fn review_installation(
    gh: &Github<'_>,
    review: &Github<'_>,
    repo: &RepoRef,
) -> AppResult<Option<u64>> {
    let Some(found) = review.installation_of(repo).await? else {
        return Ok(None);
    };
    let ours = gh.installation(&repo.owner).await?;
    Ok((found.account_id.is_some() && found.account_id == ours.account_id).then_some(found.id))
}

/// A review session's runner took it: its check says it is under way.
/// From SessionObject, as the session starts.
pub async fn started(env: &Env, session_id: &str) -> AppResult<()> {
    let db = env.d1("DB")?;
    let cfg = Config::from_env(env);
    let Some(row) = of_session(&db, session_id).await? else {
        return Ok(());
    };
    if row.state() != ReviewState::Running {
        return Ok(());
    }
    to_webhooks(env, session_id, HookKind::ReviewStarted).await;
    let Some(check) = row.check_run_id.and_then(|c| u64::try_from(c).ok()) else {
        return Ok(());
    };
    let (repo, writer) = match Writer::of(&cfg, &row).await? {
        Written::Writer(repo, writer) => (repo, writer),
        Written::Gone(why) => {
            worker::console_error!("starting review {session_id}'s check: {why}");
            return Ok(());
        }
    };
    let url = cfg.url(&format!("/s/{session_id}"));
    let r = writer
        .gh
        .update_check(
            &writer.token,
            &repo,
            check,
            rv::check_running(true, &row.head_sha, &url),
        )
        .await;
    writer.revoke().await;
    if let Ok(Err((_, why))) = r {
        worker::console_error!("starting a review's check: {why}");
    }
    look_again(env, &cfg, &db, &repo, row.number()).await;
    Ok(())
}

/// Looks the reviewed pull request up again, so that the sessions that
/// list it see how its review stands now: that its runner took it, of
/// which GitHub's webhook says nothing (its check only went from queued
/// to in progress), and how it ended, without waiting for the webhook's
/// word of its check, which may come late or not at all.
async fn look_again(env: &Env, cfg: &Config, db: &D1Database, repo: &RepoRef, number: u64) {
    if !crate::pull_requests::enabled(cfg) {
        return;
    }
    let prs = [(repo.clone(), number)];
    if let Err(e) = crate::pull_requests::refresh(env, cfg, db, &prs, now_ms(), false).await {
        worker::console_error!(
            "looking up {}#{number} as its review started: {}",
            repo.full_name(),
            e.0.message
        );
    }
}

/// A review session stopped or failed before its agent posted a review:
/// the review ended that way, and its check says why. From SessionObject,
/// and the hourly job for those it missed or whose check it couldn't end.
pub async fn ended(
    env: &Env,
    session_id: &str,
    failed: bool,
    reason: Option<&str>,
) -> AppResult<()> {
    let db = env.d1("DB")?;
    let cfg = Config::from_env(env);
    let now = now_ms();
    let (state, why) = if failed {
        (
            ReviewState::Failed,
            match reason.map(str::trim).filter(|r| !r.is_empty()) {
                Some(r) => format!("The review session failed: {r}"),
                None => "The review session failed.".to_owned(),
            },
        )
    } else {
        (
            ReviewState::Stopped,
            "The review session ended before its agent posted a review.".to_owned(),
        )
    };
    // Its check first, then how it went: a check GitHub couldn't be asked
    // to end for now (no answer, a failure or a rate limit) leaves the
    // review under way, for the hourly job to end it again (`sweep`). One
    // nothing can end any more (its app's installation is gone, or GitHub
    // refuses for good) stays as it is.
    let Some(row) = of_session(&db, session_id).await? else {
        return Ok(());
    };
    if row.state != "running" {
        return Ok(());
    }
    let row = with_check(&cfg, &db, row).await;
    let mut checked = None;
    if let Some(check) = row.check_run_id.and_then(|c| u64::try_from(c).ok()) {
        match Writer::of(&cfg, &row).await? {
            Written::Writer(repo, writer) => {
                let url = cfg.url(&format!("/s/{session_id}"));
                let r = writer
                    .gh
                    .update_check(
                        &writer.token,
                        &repo,
                        check,
                        rv::check_ended(state, &why, &url),
                    )
                    .await;
                writer.revoke().await;
                match r {
                    Ok(Ok(())) => {}
                    Ok(Err((status, why))) if fctl_domain::review_app::passes(status, &why) => {
                        return Err(crate::error::unavailable(&format!(
                            "GitHub didn't end review {session_id}'s check: {why}"
                        )));
                    }
                    Ok(Err((_, why))) => worker::console_error!("ending a review's check: {why}"),
                    Err(e) => return Err(e),
                }
                checked = Some(repo);
            }
            Written::Gone(why) => {
                worker::console_error!("not ending review {session_id}'s check: {why}");
            }
        }
    }
    let changed = q(
        &db,
        "UPDATE reviews SET state = ?, reason = ?, finished_at = ? WHERE session_id = ? AND state = 'running'",
        &[s(state.as_str()), s(&why), n(now), s(session_id)],
    )?
    .run()
    .await?;
    if changed > 0 {
        let kind = if failed {
            HookKind::ReviewFailed
        } else {
            HookKind::ReviewCancelled
        };
        to_webhooks(env, session_id, kind).await;
    }
    if changed > 0
        && let Some(repo) = checked
    {
        look_again(env, &cfg, &db, &repo, row.number()).await;
    }
    // Its check, which fctl may have kept meanwhile (`announce`).
    if changed > 0 && row.check_run_id.is_none() && row.check_error.is_none() {
        settle(env, &cfg, &db, session_id).await?;
    }
    Ok(())
}

/// Reviews still under way whose sessions ended without SessionObject
/// saying so (an error, a deploy in between), or whose checks GitHub
/// couldn't be asked to end then, and the checks of reviews that ended
/// that may still say they run (`reviews.check_owed`): from the hourly
/// job.
pub async fn sweep(env: &Env, db: &D1Database) -> AppResult<usize> {
    #[derive(Deserialize)]
    struct Ended {
        session_id: String,
        status: String,
        status_reason: Option<String>,
    }
    let ended_rows: Vec<Ended> = q(
        db,
        "SELECT rv.session_id AS session_id, s.status AS status, s.status_reason AS status_reason FROM reviews rv \
         JOIN sessions s ON s.id = rv.session_id WHERE rv.state IN ('running', 'posting') \
         AND s.status IN ('stopped', 'failed') AND COALESCE(s.ended_at, 0) < ? LIMIT 50",
        &[n(now_ms() - 10 * 60 * 1000)],
    )?
    .all()
    .await?;
    // A posting that never finished (the Worker went away meanwhile) went
    // nowhere: the review ends as its session did.
    let unstuck = q(
        db,
        "UPDATE reviews SET state = 'running' WHERE state = 'posting' AND session_id IN \
         (SELECT id FROM sessions WHERE status IN ('stopped', 'failed') AND COALESCE(ended_at, 0) < ?)",
        &[n(now_ms() - 10 * 60 * 1000)],
    )?
    .run()
    .await?;
    if unstuck > 0 {
        worker::console_log!("housekeeping: {unstuck} reviews never finished posting");
    }
    let mut done = 0;
    for e in ended_rows {
        match ended(
            env,
            &e.session_id,
            e.status == "failed",
            e.status_reason.as_deref(),
        )
        .await
        {
            Ok(()) => done += 1,
            Err(err) => worker::console_error!("ending review {}: {}", e.session_id, err.0.message),
        }
    }
    let owed = owed_checks(db, now_ms()).await?;
    let cfg = Config::from_env(env);
    for id in owed {
        match settle(env, &cfg, db, &id).await {
            Ok(()) => done += 1,
            Err(err) => worker::console_error!("ending review {id}'s check: {}", err.0.message),
        }
    }
    Ok(done)
}

/// The reviews that ended while their checks may still say they run
/// (`check_owed`), newest first, 50 at most; those that ended over two
/// days before `now` owe nothing any more: their checks stay as GitHub
/// has them.
async fn owed_checks(db: &D1Database, now: i64) -> AppResult<Vec<String>> {
    q(
        db,
        "UPDATE reviews SET check_owed = 0 WHERE check_owed = 1 AND finished_at < ?",
        &[n(now - 2 * 24 * 60 * 60 * 1000)],
    )?
    .run()
    .await?;
    #[derive(Deserialize)]
    struct Owed {
        session_id: String,
    }
    let owed: Vec<Owed> = q(
        db,
        "SELECT session_id FROM reviews WHERE check_owed = 1 AND state NOT IN ('running', 'posting') \
         ORDER BY finished_at DESC LIMIT 50",
        &[],
    )?
    .all()
    .await?;
    Ok(owed.into_iter().map(|o| o.session_id).collect())
}

/// Ends the checks of a project's reviews under way, as the project is
/// deleted with them.
pub async fn cancel_project(ctx: &Ctx, project_id: &str) {
    let rows: AppResult<Vec<ReviewRow>> = async {
        q(
            &ctx.db,
            &format!("{REVIEW_SELECT} WHERE rv.project_id = ? AND rv.state = 'running'"),
            &[s(project_id)],
        )?
        .all()
        .await
    }
    .await;
    let rows = match rows {
        Ok(rows) if !rows.is_empty() => rows,
        Ok(_) => return,
        Err(e) => {
            worker::console_error!("finding a project's reviews: {}", e.0.message);
            return;
        }
    };
    let cfg = ctx.cfg.clone();
    ctx.defer(async move {
        for row in rows {
            let Some(check) = row.check_run_id.and_then(|c| u64::try_from(c).ok()) else {
                continue;
            };
            // Nothing tries again: the reviews go with the project.
            let (repo, writer) = match Writer::of(&cfg, &row).await {
                Ok(Written::Writer(repo, writer)) => (repo, writer),
                Ok(Written::Gone(why)) => {
                    worker::console_error!("ending review {}'s check: {why}", row.session_id);
                    continue;
                }
                Err(e) => {
                    worker::console_error!(
                        "ending review {}'s check: {}",
                        row.session_id,
                        e.0.message
                    );
                    continue;
                }
            };
            let url = cfg.url(&format!("/s/{}", row.session_id));
            let body = rv::check_ended(
                ReviewState::Stopped,
                "The project this review ran in was deleted.",
                &url,
            );
            let _ = writer
                .gh
                .update_check(&writer.token, &repo, check, body)
                .await;
            writer.revoke().await;
        }
        Ok(())
    });
}

// ───────────────────────────── what the agent asks ─────────────────────────────

/// The review of a review session, for its agent's calls.
async fn for_agent(db: &D1Database, session_id: &str) -> AppResult<ReviewRow> {
    of_session(db, session_id).await?.ok_or_else(|| {
        forbidden(
            "This session doesn't review a pull request: `fctl review` is for review agents' sessions.",
        )
    })
}

/// fctl's earlier findings on the pull request a review session reviews
/// (`fctl review threads`).
pub async fn threads(ctx: &Ctx, session_id: &str) -> AppResult<Vec<FindingThread>> {
    let row = for_agent(&ctx.db, session_id).await?;
    let repo = row
        .repo()
        .ok_or_else(|| crate::error::internal("a review without a repository"))?;
    let inst = row
        .installation_id
        .and_then(|i| u64::try_from(i).ok())
        .ok_or_else(|| crate::error::internal("a review without an installation"))?;
    let gh = github::from_config(&ctx.cfg, ctx.now)?;
    let answer = gh
        .lookup(inst, rv::posting_query(&repo, row.number()))
        .await?;
    let apps = apps(&ctx.cfg);
    Ok(rv::finding_threads(
        &rv::threads(&answer, &apps),
        &rv::summaries(&answer, &apps),
    ))
}

/// Posts what a review session's agent found (`fctl review submit`), once:
/// a summary on the pull request, then its findings in one review of the
/// commit, on their lines where the diff shows them (those it doesn't
/// show go in the summary); the earlier findings it says the new commits
/// fixed, marked fixed and resolved; atop earlier reviews' summaries, how
/// the issues they found stand, hiding those whose issues are all
/// addressed as outdated; its check, passed with nothing to look at,
/// neutral otherwise; and the summary the review put in the pull request's
/// description, back where something took it out meanwhile. A second
/// submission gets what the first posted.
pub async fn submit(
    ctx: &Ctx,
    session_id: &str,
    summary: Option<&str>,
    findings: &[fctl_proto::api::ReviewFinding],
    resolved: &[fctl_proto::api::ResolvedFinding],
) -> AppResult<PostedReview> {
    let row = for_agent(&ctx.db, session_id).await?;
    if row.state == POSTING {
        return Err(conflict(
            "fctl is posting this review already: wait for its answer.",
        ));
    }
    match row.state() {
        ReviewState::Running => {}
        state @ (ReviewState::Passed | ReviewState::Commented) => {
            return Ok(PostedReview {
                state,
                url: row.review_url.clone(),
                comments: count(row.findings),
                in_text: 0,
                resolved: Vec::new(),
                still_open: count(row.still_open),
                again: true,
                sent_to: None,
            });
        }
        ReviewState::Superseded => {
            return Err(conflict(&format!(
                "{} Nothing was posted for this one.",
                row.reason
                    .as_deref()
                    .unwrap_or("A newer review took this one's place.")
            )));
        }
        ReviewState::Stopped | ReviewState::Failed => {
            return Err(conflict(
                "This review ended already; nothing was posted for it.",
            ));
        }
    }
    let sub = rv::check(summary, findings, resolved)?;
    // Its check, and the app that writes it, where fctl didn't keep them
    // as the review started.
    let row = with_check(&ctx.cfg, &ctx.db, row).await;
    // One submission at a time: a second one waits for the first's answer.
    let claimed = q(
        &ctx.db,
        "UPDATE reviews SET state = ? WHERE session_id = ? AND state = 'running'",
        &[s(POSTING), s(session_id)],
    )?
    .run()
    .await?;
    if claimed == 0 {
        return Err(conflict(
            "fctl is posting this review already: wait for its answer.",
        ));
    }
    let posted = async {
        let (repo, writer) = match Writer::of(&ctx.cfg, &row).await? {
            Written::Writer(repo, writer) => (repo, writer),
            Written::Gone(why) => {
                return Err(forbidden(&format!(
                    "fctl can't post this review on GitHub any more: {why}"
                )));
            }
        };
        let posted = post(ctx, &writer, &row, &repo, &sub).await;
        if posted.is_ok() {
            keep_summary(ctx, &writer, &row, &repo).await;
        }
        writer.revoke().await;
        posted.map(|p| (p, repo))
    }
    .await;
    let (posting, repo) = match posted {
        Ok(p) => p,
        Err(e) => {
            // Nothing was kept: the agent may submit again.
            q(
                &ctx.db,
                "UPDATE reviews SET state = 'running' WHERE session_id = ? AND state = ?",
                &[s(session_id), s(POSTING)],
            )?
            .run()
            .await?;
            return Err(e);
        }
    };
    ctx.audit_in(
        None,
        "review.posted",
        Some(session_id),
        Some(json!({
            "pull_request": format!("{}#{}", repo.full_name(), row.number),
            "commit": row.head_sha,
            "findings": sub.findings.len(),
            "resolved": posting.review.resolved.len(),
        })),
    );
    // Its findings, and what it says of theirs, take the place of those
    // earlier reviews kept for a session.
    drop_unsent(&ctx.db, &repo, row.number(), Some(&row)).await;
    let sent_to = match pass_on(ctx, &row, &repo, &sub, &posting).await {
        Ok(to) => to,
        Err(e) => {
            worker::console_error!("passing review {session_id}'s findings on: {}", e.0.message);
            None
        }
    };
    let (env, cfg, number) = (ctx.env.clone(), ctx.cfg.clone(), row.number());
    ctx.defer(async move {
        let db = env.d1("DB")?;
        look_again(&env, &cfg, &db, &repo, number).await;
        Ok(())
    });
    Ok(PostedReview {
        sent_to,
        ..posting.review
    })
}

/// Puts a review agent's summary of its pull request at the end of the
/// pull request's description (`fctl review summarize`), before the review
/// in depth: between fctl's marks, in place of the summary an earlier
/// review left there, and with the rest of the description as GitHub has
/// it at that moment. Only while the review runs, in a project whose
/// review agents sum pull requests up; doing it again replaces it.
pub async fn summarize(
    ctx: &Ctx,
    session_id: &str,
    summary: &PullRequestSummary,
) -> AppResult<SummarizedPullRequest> {
    let row = for_agent(&ctx.db, session_id).await?;
    match row.state() {
        ReviewState::Running => {}
        ReviewState::Superseded => {
            return Err(conflict(&format!(
                "{} Its summary is that review's to write.",
                row.reason
                    .as_deref()
                    .unwrap_or("A newer review took this one's place.")
            )));
        }
        _ => {
            return Err(conflict(
                "This review ended already: the pull request's description stays as it is.",
            ));
        }
    }
    let on = settings(&ctx.db, &row.project_id)
        .await?
        .is_some_and(|c| c.description_summary);
    if !on {
        return Err(forbidden(
            "This project's review agents don't sum pull requests up in their descriptions: carry on with the review.",
        ));
    }
    let summary = rv::check_summary(summary)?;
    let row = with_check(&ctx.cfg, &ctx.db, row).await;
    let (repo, writer) = match Writer::of(&ctx.cfg, &row).await? {
        Written::Writer(repo, writer) => (repo, writer),
        Written::Gone(why) => {
            return Err(forbidden(&format!(
                "fctl can't write this pull request's description any more: {why}"
            )));
        }
    };
    let described = describe(ctx, &writer, &row, &repo, &summary).await;
    writer.revoke().await;
    let described = described?;
    q(
        &ctx.db,
        "UPDATE reviews SET pull_request_summary = ? WHERE session_id = ?",
        &[s(&serde_json::to_string(&summary)?), s(session_id)],
    )?
    .run()
    .await?;
    ctx.audit_in(
        None,
        "review.summarized",
        Some(session_id),
        Some(json!({
            "pull_request": format!("{}#{}", repo.full_name(), row.number),
            "commit": row.head_sha,
            "risk": summary.risk.as_str(),
        })),
    );
    Ok(SummarizedPullRequest {
        number: row.number(),
        url: row.url.clone(),
        repo,
        summary,
        replaced: described == Described::Replaced,
    })
}

/// What putting a summary in a pull request's description did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Described {
    /// It's at the end, where there was none.
    Added,
    /// It took the place of the summary fctl kept there.
    Replaced,
    /// It was there already, as it is.
    Already,
}

/// Puts `summary`, review `row`'s, in its pull request's description, as
/// GitHub has the description now: between fctl's marks, in place of the
/// summary fctl keeps there, with the rest as it is. GitHub's word on the
/// pull request comes just before the change, so that what people wrote
/// meanwhile stays.
async fn describe(
    ctx: &Ctx,
    writer: &Writer<'_>,
    row: &ReviewRow,
    repo: &RepoRef,
    summary: &PullRequestSummary,
) -> AppResult<Described> {
    let (gh, token) = (&writer.gh, &writer.token);
    let pages = Pages::of(ctx, row).await?;
    let unavailable = |why: String| AppError(ApiError::new(ErrorCode::Unavailable, why));
    let answer = gh
        .pull_request(token, repo, row.number())
        .await?
        .map_err(|(_, why)| unavailable(format!("GitHub didn't show the pull request: {why}")))?;
    let (body, size) = rv::description(&answer);
    let section = rv::summary_section(summary, size, &pages.links(row));
    if rv::has_summary(&body, &section) {
        return Ok(Described::Already);
    }
    let had = rv::summary_in(&body).is_some();
    let new = rv::with_summary(&body, &section);
    if new.chars().count() > rv::MAX_DESCRIPTION {
        return Err(AppError(ApiError::validation(
            "summary",
            format!(
                "The pull request's description is too long for GitHub to take the summary at its end ({} characters at most): carry on with the review.",
                rv::MAX_DESCRIPTION
            ),
        )));
    }
    gh.edit_description(token, repo, row.number(), &new)
        .await?
        .map_err(|(_, why)| unavailable(format!("GitHub refused the new description: {why}")))?;
    Ok(if had {
        Described::Replaced
    } else {
        Described::Added
    })
}

/// Puts review `row`'s summary back in its pull request's description as
/// the review posts, where something took it out or changed it since: an
/// agent that rewrote the description from what it read before the summary
/// was there, say, or the summary of a review this one took the place of,
/// which got there late. Only while the project's review agents sum pull
/// requests up. What goes wrong only gets logged: the review is posted.
async fn keep_summary(ctx: &Ctx, writer: &Writer<'_>, row: &ReviewRow, repo: &RepoRef) {
    let Some(summary) = row.summary() else {
        return;
    };
    match settings(&ctx.db, &row.project_id).await {
        Ok(Some(c)) if c.description_summary => {}
        Ok(_) => return,
        Err(e) => {
            worker::console_error!(
                "reading review {}'s settings: {}",
                row.session_id,
                e.0.message
            );
            return;
        }
    }
    match describe(ctx, writer, row, repo, &summary).await {
        Ok(Described::Already) => {}
        Ok(_) => worker::console_log!(
            "put review {}'s summary back in {}#{}'s description",
            row.session_id,
            repo.full_name(),
            row.number
        ),
        Err(e) => worker::console_error!(
            "putting review {}'s summary back in its description: {}",
            row.session_id,
            e.0.message
        ),
    }
}

/// What [`post`] posted: what the review agent hears, and where each
/// finding went on GitHub, for the agent that opened the pull request.
struct Posting {
    review: PostedReview,
    /// The pull request was open as fctl posted: not merged or closed.
    open: bool,
    /// The review on GitHub, by its id.
    review_id: Option<u64>,
    /// Each finding's place ([`rv::spots`]), when it goes to that agent.
    spots: Vec<rv::Spot>,
    /// The earlier reviews' findings still open after it, most severe
    /// first ([`rv::still_open`]).
    still_open: Vec<rv::StillOpen>,
}

/// Sends what a review found to the session whose agent opened the pull
/// request, where one of fctl's own agents did (the GitHub App is its
/// author): a message from fctl with the findings and their threads, and
/// the earlier reviews' findings still open, which the agent may have
/// missed; where the review found nothing new, those alone, and nothing
/// where none are open either. It resumes the session if it stopped, as a
/// person's would, on the subscription it ran on. Its agent decides what
/// to do about each finding, and answers in its thread. Not for pull
/// requests that merged or closed meanwhile, nor sessions whose agent
/// writes nothing to pull requests now (it only reads on GitHub, or
/// triages). The review keeps the message until a session takes it
/// (`reviews.unsent_findings`): one that lists the pull request later gets
/// it then ([`listed`]). Returns the session, once it has the message.
async fn pass_on(
    ctx: &Ctx,
    row: &ReviewRow,
    repo: &RepoRef,
    sub: &rv::Submission,
    posting: &Posting,
) -> AppResult<Option<SessionId>> {
    let nothing = sub.findings.is_empty() && posting.still_open.is_empty();
    if nothing || !rv::by_app(row.author.as_deref(), app_login(&ctx.cfg).as_deref()) {
        return Ok(None);
    }
    // A review under way as its pull request merged or closed keeps
    // nothing for a session, which the delivery that said so couldn't drop.
    if !posting.open {
        return Ok(None);
    }
    let found = rv::Found {
        repo,
        number: row.number(),
        url: &row.url,
        title: row.title.as_deref().unwrap_or_default(),
        sha: &row.head_sha,
        session: &row.session_id,
        summary_url: posting.review.url.as_deref(),
        review_id: posting.review_id,
        findings: &sub.findings,
        spots: &posting.spots,
        still_open: &posting.still_open,
    };
    // As many reviews in a row as the project's review agents pass on now.
    let rounds = rounds(settings(&ctx.db, &row.project_id).await?.as_ref());
    // Kept before fctl looks for the session, so that one that lists the
    // pull request meanwhile finds them.
    q(
        &ctx.db,
        "UPDATE reviews SET unsent_findings = ? WHERE session_id = ?",
        &[
            s(&serde_json::to_string(&rv::Unsent::of(&found, rounds))?),
            s(&row.session_id),
        ],
    )?
    .run()
    .await?;
    Ok(match send(&ctx.env, &ctx.db, row, repo).await? {
        Sent::To(id) => Some(id),
        Sent::Held | Sent::Nowhere => None,
    })
}

/// Where [`send`] sent a review's findings.
enum Sent {
    /// To the agent of this session, which has them in a message, or will
    /// once the session resumes.
    To(SessionId),
    /// To the session, which holds them back from its agent, after the
    /// findings of as many reviews in a row as the project's review agents
    /// pass on (`rv::Unsent::rounds`), for a person to pass on.
    Held,
    /// To no session: none that lists the pull request takes them, another
    /// call sent them already, or the review found nothing new and the
    /// agent heard of the findings still open as they stand.
    Nowhere,
}

/// Sends review `row`'s findings that went to no session yet
/// (`reviews.unsent_findings`) to the session whose agent opened its pull
/// request, if one lists it now: of the review's own workspace, connected
/// to the account it connected, by GitHub's id, not to one whose
/// connection is to a login that has changed hands since, nor to another
/// workspace's session, which could list the pull request on a branch of
/// the same name, earlier, and so take the findings, and its agent their
/// text. Not while the pull request is merged or closed, nor to a session
/// whose agent writes nothing to pull requests (it only reads on GitHub,
/// or triages), or that takes none (archived, failed). It claims them first, so that they go once, and keeps them
/// again when that session takes none.
async fn send(env: &Env, db: &D1Database, row: &ReviewRow, repo: &RepoRef) -> AppResult<Sent> {
    let pr = format!("{}#{}", repo.full_name(), row.number);
    let Some(project) = crate::spec::project_row(db, &row.project_id).await? else {
        return Ok(Sent::Nowhere);
    };
    let answered = answered_for(db, row, repo).await?;
    let listing =
        crate::pull_requests::listed_by(db, project.workspace_id(), repo, row.number(), answered)
            .await?;
    let branches: Vec<Option<&str>> = listing.iter().map(|l| l.branch.as_deref()).collect();
    let Some(opener) = rv::opener(&branches, row.head_ref.as_deref()).and_then(|i| listing.get(i))
    else {
        worker::console_log!(
            "no session lists {pr}: review {}'s findings wait for one",
            row.session_id
        );
        return Ok(Sent::Nowhere);
    };
    let id = opener.session_id.as_str();
    if let Some(state @ ("merged" | "closed")) = opener.state.as_deref() {
        worker::console_log!("not passing {pr}'s review on to session {id}: it is {state}");
        return Ok(Sent::Nowhere);
    }
    let Some(session) = crate::spec::session_row(db, id).await? else {
        return Ok(Sent::Nowhere);
    };
    if !session.github_access().tokens_write() {
        worker::console_log!(
            "not passing {pr}'s review on to session {id}: its agent writes nothing to pull requests"
        );
        return Ok(Sent::Nowhere);
    }
    let Some(unsent) = claim(db, &row.session_id).await? else {
        return Ok(Sent::Nowhere);
    };
    let told: AppResult<internal::FindingsTold> = async {
        let stub = internal::session_stub(env, id)?;
        internal::post(
            &stub,
            "/review-findings",
            &internal::ReviewFindings {
                review: SessionId(row.session_id.clone()),
                text: unsent.text.clone(),
                held: unsent.held.clone(),
                shown: unsent.shown.clone(),
                rounds: unsent.rounds(),
            },
        )
        .await
    }
    .await;
    let told = match told {
        Ok(told) => told,
        Err(e) => {
            unclaim(db, &row.session_id, &unsent).await;
            return Err(e);
        }
    };
    if let Some(why) = told.not_sent {
        worker::console_log!("not passing {pr}'s review on to session {id}: {why}");
        if told.held {
            return Ok(Sent::Held);
        }
        // Nothing to keep for another session: the agent that opened the
        // pull request heard of it all.
        if told.heard {
            return Ok(Sent::Nowhere);
        }
        unclaim(db, &row.session_id, &unsent).await;
        return Ok(Sent::Nowhere);
    }
    audit(
        db,
        session.workspace.workspace_id.as_deref(),
        "review.passed_on",
        id,
        json!({
            "review": row.session_id,
            "pull_request": pr,
            "commit": row.head_sha,
            "findings": unsent.shown.as_ref().map(|s| s.findings.len()),
            "still_open": unsent.shown.as_ref().map(|s| s.still_open.len()),
        }),
    )
    .await;
    Ok(Sent::To(SessionId(id.to_owned())))
}

/// Takes review `review`'s findings that went to no session, for one
/// session alone: `None` where none wait, or another call took them.
async fn claim(db: &D1Database, review: &str) -> AppResult<Option<rv::Unsent>> {
    #[derive(Deserialize)]
    struct Row {
        unsent_findings: Option<String>,
    }
    let kept: Option<Row> = q(
        db,
        "SELECT unsent_findings FROM reviews WHERE session_id = ?",
        &[s(review)],
    )?
    .first()
    .await?;
    let Some(json) = kept.and_then(|r| r.unsent_findings) else {
        return Ok(None);
    };
    let taken = q(
        db,
        "UPDATE reviews SET unsent_findings = NULL WHERE session_id = ? AND unsent_findings IS NOT NULL",
        &[s(review)],
    )?
    .run()
    .await?;
    if taken == 0 {
        return Ok(None);
    }
    match serde_json::from_str(&json) {
        Ok(unsent) => Ok(Some(unsent)),
        Err(e) => {
            worker::console_error!("reading review {review}'s unsent findings: {e}");
            Ok(None)
        }
    }
}

/// Keeps the findings [`claim`] took again, for the next session that
/// lists the pull request: the one it took them for took none.
async fn unclaim(db: &D1Database, review: &str, unsent: &rv::Unsent) {
    let kept: AppResult<usize> = async {
        q(
            db,
            "UPDATE reviews SET unsent_findings = ? WHERE session_id = ? AND unsent_findings IS NULL",
            &[s(&serde_json::to_string(unsent)?), s(review)],
        )?
        .run()
        .await
    }
    .await;
    if let Err(e) = kept {
        worker::console_error!("keeping review {review}'s unsent findings: {}", e.0.message);
    }
}

/// An entry in a workspace's audit log for what fctl did of itself, with
/// no request to answer: a review's findings that went to a session.
async fn audit(
    db: &D1Database,
    workspace_id: Option<&str>,
    action: &str,
    target: &str,
    data: Value,
) {
    let now = now_ms();
    let id = fctl_domain::ids::new_id("aud", now);
    let written: AppResult<usize> = async {
        q(
            db,
            "INSERT INTO audit_log (id, ts, actor_id, action, target, data, ip, workspace_id) VALUES (?, ?, NULL, ?, ?, ?, NULL, ?)",
            &[
                s(&id),
                n(now),
                s(action),
                s(target),
                s(&data.to_string()),
                os(workspace_id.filter(|w| !w.is_empty())),
            ],
        )?
        .run()
        .await
    }
    .await;
    if let Err(e) = written {
        worker::console_error!("audit for a review's findings: {}", e.0.message);
    }
}

/// Session `session_id` lists pull requests `prs` from now on
/// (`crate::pull_requests::track`, from SessionObject as its agent reports
/// them): the findings that their reviews kept since they went to no
/// session go to the session that opened each, where `rv::owed` says the
/// pull request still owes them, as when the review posted ([`send`]). A
/// session whose turn was cut short before its agent reported the pull
/// request it opened gets them once it does. Returns how many reviews'
/// findings went to a session, or, once it has tried them all, the first
/// error of one it couldn't send: the caller tries again later, and those
/// that went meanwhile don't go twice ([`claim`]).
pub async fn listed(
    env: &Env,
    db: &D1Database,
    session_id: &str,
    prs: &[(RepoRef, u64)],
) -> AppResult<usize> {
    if prs.is_empty() {
        return Ok(0);
    }
    let Some(session) = crate::spec::session_row(db, session_id).await? else {
        return Ok(0);
    };
    let Some(workspace) = session.workspace.workspace_id.as_deref() else {
        return Ok(0);
    };
    let mut sent = 0;
    let mut failed = None;
    for (repo, number) in prs {
        let key = crate::pull_requests::key(repo);
        let Some(state) = listing(db, &key, *number, session_id).await? else {
            continue;
        };
        let Some(owed) = owed(db, workspace, &key, *number, state.as_deref()).await? else {
            continue;
        };
        let Some(row) = of_session(db, &owed).await? else {
            continue;
        };
        match send(env, db, &row, repo).await {
            Ok(Sent::To(to)) => {
                worker::console_log!(
                    "passed review {}'s unsent findings on to session {to}, as {session_id} listed {}#{number}",
                    row.session_id,
                    repo.full_name()
                );
                sent += 1;
            }
            Ok(Sent::Held | Sent::Nowhere) => {}
            Err(e) => {
                worker::console_error!(
                    "passing review {}'s unsent findings on: {}",
                    row.session_id,
                    e.0.message
                );
                failed.get_or_insert(e);
            }
        }
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(sent),
    }
}

/// Whether session `session_id` lists pull request `number` of repository
/// `key` (`crate::pull_requests::key`): `None` where it doesn't, else what
/// was last said of its state.
async fn listing(
    db: &D1Database,
    key: &str,
    number: u64,
    session_id: &str,
) -> AppResult<Option<Option<String>>> {
    #[derive(Deserialize)]
    struct Listed {
        state: Option<String>,
    }
    let listed: Option<Listed> = q(
        db,
        "SELECT state FROM pull_request_sessions WHERE repo = ? AND number = ? AND session_id = ?",
        &[s(key), n(number as i64), s(session_id)],
    )?
    .first()
    .await?;
    Ok(listed.map(|l| l.state))
}

/// The review of pull request `number` of repository `key` in workspace
/// `workspace` whose findings, which went to no session, the pull request
/// still owes the session that opened it, given what was last said of its
/// state (`rv::owed`): its newest that posted.
async fn owed(
    db: &D1Database,
    workspace: &str,
    key: &str,
    number: u64,
    state: Option<&str>,
) -> AppResult<Option<String>> {
    #[derive(Deserialize)]
    struct Of {
        session_id: String,
        state: String,
        #[serde(deserialize_with = "int")]
        created_at: i64,
        #[serde(deserialize_with = "int_bool", default)]
        unsent: bool,
    }
    let reviews: Vec<Of> = q(
        db,
        "SELECT rv.session_id, rv.state, rv.created_at, rv.unsent_findings IS NOT NULL AS unsent \
         FROM reviews rv JOIN projects p ON p.id = rv.project_id \
         WHERE rv.repo_key = ?1 AND rv.number = ?2 AND p.workspace_id = ?3 \
         AND rv.state IN ('passed', 'commented') ORDER BY rv.created_at DESC LIMIT 5",
        &[s(key), n(number as i64), s(workspace)],
    )?
    .all()
    .await?;
    let late: Vec<rv::Late> = reviews
        .iter()
        .map(|r| rv::Late {
            state: ReviewState::parse(&r.state),
            created_at: r.created_at,
            unsent: r.unsent,
        })
        .collect();
    Ok(rv::owed(&late, state)
        .and_then(|i| reviews.get(i))
        .map(|r| r.session_id.clone()))
}

/// Drops the findings that reviews of pull request `number` of `repo` kept
/// since they went to no session, which no session is owed any more: it
/// merged or closed, or review `newer` of it posted, whose findings, and
/// what it says of theirs, take their place in its workspace.
async fn drop_unsent(db: &D1Database, repo: &RepoRef, number: u64, newer: Option<&ReviewRow>) {
    let key = crate::pull_requests::key(repo);
    let dropped: AppResult<usize> = async {
        let query = match newer {
            None => q(
                db,
                "UPDATE reviews SET unsent_findings = NULL \
                 WHERE repo_key = ? AND number = ? AND unsent_findings IS NOT NULL",
                &[s(&key), n(number as i64)],
            )?,
            Some(r) => q(
                db,
                "UPDATE reviews SET unsent_findings = NULL \
                 WHERE repo_key = ?1 AND number = ?2 AND unsent_findings IS NOT NULL \
                 AND session_id != ?3 AND created_at < ?4 AND project_id IN (SELECT id FROM projects \
                 WHERE workspace_id = (SELECT workspace_id FROM projects WHERE id = ?5))",
                &[
                    s(&key),
                    n(number as i64),
                    s(&r.session_id),
                    n(r.created_at),
                    s(&r.project_id),
                ],
            )?,
        };
        query.run().await
    }
    .await;
    match dropped {
        Ok(0) => {}
        Ok(n) => worker::console_log!(
            "dropped the unsent findings of {n} earlier reviews of {}#{number}",
            repo.full_name()
        ),
        Err(e) => worker::console_error!(
            "dropping the unsent findings of {}#{number}'s reviews: {}",
            repo.full_name(),
            e.0.message
        ),
    }
}

/// Someone passes on review `review`'s findings, which went to no session
/// (`api::sessions::pass_on`), to the agent of session `to`, which lists
/// its pull request in the review's workspace: the agent gets the message
/// it would have got, as from the findings it held back (SessionObject's
/// `/pass-on`). `None` where the review's findings didn't go to no session,
/// for the session's own held ones.
pub async fn pass_on_unsent(
    ctx: &Ctx,
    to: &crate::model::SessionRow,
    review: &SessionId,
    by: &UserRef,
) -> AppResult<Option<internal::Delivered>> {
    let Some(row) = of_session(&ctx.db, review.as_str()).await? else {
        return Ok(None);
    };
    if !row.unsent {
        return Ok(None);
    }
    let Some(repo) = row.repo() else {
        return Ok(None);
    };
    let key = crate::pull_requests::key(&repo);
    let workspace = crate::spec::project_row(&ctx.db, &row.project_id)
        .await?
        .map(|p| p.workspace_id().to_owned())
        .filter(|w| Some(w.as_str()) == to.workspace.workspace_id.as_deref());
    let listed = match &workspace {
        Some(_) => listing(&ctx.db, &key, row.number(), to.session_id().as_str()).await?,
        None => None,
    };
    let (Some(workspace), Some(state)) = (workspace, listed) else {
        return Err(conflict(
            "This session doesn't list the review's pull request: pass its findings on from one that does.",
        ));
    };
    if let Some(state @ ("merged" | "closed")) = state.as_deref() {
        return Err(conflict(&format!(
            "The pull request is {state}: its findings stay on GitHub."
        )));
    }
    if !to.github_access().tokens_write() {
        return Err(conflict(
            "This session's agent writes nothing to pull requests, so it can't answer the findings there.",
        ));
    }
    // Not those of a review that a newer one took the place of.
    let owed = owed(&ctx.db, &workspace, &key, row.number(), state.as_deref()).await?;
    if owed.as_deref() != Some(review.as_str()) {
        return Ok(None);
    }
    // The agent gets the findings of as many reviews in a row as the
    // project's review agents pass on now, these included.
    let rounds = rounds(settings(&ctx.db, &row.project_id).await?.as_ref());
    let Some(unsent) = claim(&ctx.db, review.as_str()).await? else {
        return Ok(None);
    };
    let delivered: AppResult<internal::Delivered> = async {
        let stub = internal::session_stub(&ctx.env, to.session_id().as_str())?;
        internal::post(
            &stub,
            "/pass-on",
            &internal::PassOn {
                review: review.clone(),
                by: by.clone(),
                rounds,
                unsent: Some(unsent.clone()),
            },
        )
        .await
    }
    .await;
    let delivered = match delivered {
        Ok(d) => d,
        Err(e) => {
            unclaim(&ctx.db, review.as_str(), &unsent).await;
            return Err(e);
        }
    };
    // So that the sessions that list it no longer show them unsent.
    let (env, cfg, number) = (ctx.env.clone(), ctx.cfg.clone(), row.number());
    ctx.defer(async move {
        let db = env.d1("DB")?;
        look_again(&env, &cfg, &db, &repo, number).await;
        Ok(())
    });
    Ok(Some(delivered))
}

/// GitHub's ids of the account a review's pull request is in, as the
/// review's workspace connected it, and of the installation the review
/// went through; `None` for a connection from before ids were kept.
async fn answered_for(
    db: &D1Database,
    row: &ReviewRow,
    repo: &RepoRef,
) -> AppResult<Option<(u64, u64)>> {
    if row.installation_id.is_none() {
        return Ok(None);
    }
    let Some(project) = crate::spec::project_row(db, &row.project_id).await? else {
        return Ok(None);
    };
    let connections = crate::workspaces::connections(db, project.workspace_id()).await?;
    Ok(answered_in(&connections, row, repo))
}

/// [`answered_for`], given the connections of the review's workspace.
fn answered_in(
    connections: &[ConnectionRow],
    row: &ReviewRow,
    repo: &RepoRef,
) -> Option<(u64, u64)> {
    let installation = row.installation_id.and_then(|i| u64::try_from(i).ok())?;
    connections
        .iter()
        .find(|c| c.account.eq_ignore_ascii_case(&repo.owner))
        .and_then(|c| c.account_id)
        .and_then(|a| u64::try_from(a).ok())
        .map(|account| (account, installation))
}

/// [`submit`]'s work on GitHub, with a token of the review's repository.
async fn post(
    ctx: &Ctx,
    writer: &Writer<'_>,
    row: &ReviewRow,
    repo: &RepoRef,
    sub: &rv::Submission,
) -> AppResult<Posting> {
    let (gh, token) = (&writer.gh, &writer.token);
    let number = row.number();
    let pages = Pages::of(ctx, row).await?;
    let links = pages.links(row);
    // fctl's threads on the pull request: those it may resolve, and those
    // still open after; and its summaries of earlier reviews.
    let answer = gh.graphql(token, rv::posting_query(repo, number)).await?;
    let apps = apps(&ctx.cfg);
    let threads = rv::threads(&answer, &apps);
    let summaries = rv::summaries(&answer, &apps);
    let ours: Vec<&rv::Thread> = threads.iter().filter(|t| t.ours).collect();
    let mut fixing = Vec::new();
    // The findings in earlier summaries' text that the new commits fixed,
    // by summary: they have no threads.
    let mut fixing_in_text: BTreeMap<&str, Vec<(u32, &str)>> = BTreeMap::new();
    for r in &sub.resolved {
        if let Some((id, n)) = rv::in_text_of(&r.thread) {
            let summary = summaries
                .iter()
                .find(|s| s.id == id)
                .filter(|s| s.in_text().iter().any(|f| f.n == n));
            match summary {
                Some(s) if !s.minimized && !s.note.fixed_in_text.contains(&n) => {
                    fixing_in_text
                        .entry(s.id.as_str())
                        .or_default()
                        .push((n, r.note.as_str()));
                }
                Some(_) => {}
                None => {
                    return Err(AppError(ApiError::validation(
                        "resolved",
                        format!(
                            "{} isn't one of fctl's findings on this pull request: `fctl review threads` lists them",
                            r.thread
                        ),
                    )));
                }
            }
            continue;
        }
        match ours.iter().find(|t| t.id == r.thread) {
            Some(t) if !t.resolved => fixing.push((*t, r.note.as_str())),
            Some(_) => {}
            None => {
                return Err(AppError(ApiError::validation(
                    "resolved",
                    format!(
                        "{} isn't one of fctl's findings on this pull request: `fctl review threads` lists them",
                        r.thread
                    ),
                )));
            }
        }
    }
    // The findings: first their summary, so that GitHub shows it above
    // them, then one review with those that go on their lines, where the
    // diff shows them. The others go in the summary, as do all of them
    // when GitHub refuses lines it was given.
    let mut url = None;
    let mut review_id = None;
    let mut spots = Vec::new();
    let mut in_text = 0;
    if !sub.findings.is_empty() {
        let files = gh.pull_files(token, repo, number).await?;
        let mut placed = rv::place(&sub.findings, &files);
        let text = |placed: &[rv::Placed]| {
            rv::summary_text(
                sub.summary.as_deref(),
                &sub.findings,
                placed,
                fixing.len() + fixing_in_text.values().map(Vec::len).sum::<usize>(),
                &links,
            )
        };
        let (summary, summary_url) = gh
            .comment(token, repo, number, &text(&placed))
            .await?
            .map_err(|(_, why)| {
                AppError(ApiError::new(
                    ErrorCode::Unavailable,
                    format!("GitHub refused the review's summary: {why}"),
                ))
            })?;
        if let Some(review) = rv::review_request(&sub.findings, &placed, &links) {
            let refused = |why: String| {
                AppError(ApiError::new(
                    ErrorCode::Unavailable,
                    format!("GitHub refused the review: {why}"),
                ))
            };
            let posted = match gh.post_review(token, repo, number, review).await {
                Ok(Ok((_, id))) => {
                    review_id = id;
                    Ok(())
                }
                Ok(Err((422, why))) => {
                    worker::console_error!(
                        "GitHub refused a review's lines ({why}): its findings go in its summary"
                    );
                    placed = vec![rv::Placed::Text; sub.findings.len()];
                    gh.edit_comment(token, repo, summary, &text(&placed))
                        .await
                        .and_then(|r| r.map_err(refused))
                }
                Ok(Err((_, why))) => Err(refused(why)),
                Err(e) => Err(e),
            };
            if let Err(e) = posted {
                // Nor does its summary stay: the agent may submit again.
                match gh.delete_comment(token, repo, summary).await {
                    Ok(Ok(())) => {}
                    Ok(Err(why)) => worker::console_error!("deleting a review's summary: {why}"),
                    Err(e) => {
                        worker::console_error!("deleting a review's summary: {}", e.0.message)
                    }
                }
                return Err(e);
            }
        }
        in_text = placed.iter().filter(|p| **p == rv::Placed::Text).count();
        url = Some(summary_url);
        // Where each finding went, for the agent that opened the pull
        // request, where one of fctl's did (`pass_on`).
        if rv::by_app(row.author.as_deref(), app_login(&ctx.cfg).as_deref()) {
            let mut listed = Value::Null;
            if let Some(id) = review_id {
                match gh.review_comments(token, repo, number, id).await {
                    Ok(Ok(comments)) => listed = comments,
                    Ok(Err(why)) => worker::console_error!("listing a review's comments: {why}"),
                    Err(e) => {
                        worker::console_error!("listing a review's comments: {}", e.0.message)
                    }
                }
            }
            spots = rv::spots(&listed, &sub.findings, &placed);
        }
    }
    // The summaries of earlier reviews, which say below how their issues
    // stand now.
    let restating: Vec<&rv::Summary> = summaries
        .iter()
        .filter(|s| !s.minimized && s.note.session != row.session_id)
        .collect();
    // fctl's earlier comments that the instance's other app wrote: from
    // before the review app was installed, say. GitHub is sure to let only
    // a comment's author change it, so their own app marks and restates
    // them where it can.
    let by_other = fixing
        .iter()
        .map(|(t, _)| t.by.as_deref())
        .chain(restating.iter().map(|s| Some(s.by.as_str())))
        .any(|by| !writer.wrote(by));
    let other = match by_other {
        true => writer.other(&ctx.cfg, row, repo).await,
        false => None,
    };
    let token_of = |by: Option<&str>| match &other {
        Some(o) if !writer.wrote(by) => &o.token,
        _ => token,
    };
    let edited = async {
        // The earlier findings the new commits fixed: marked, then resolved.
        let mut resolved_ids = Vec::new();
        for (t, note) in &fixing {
            let edit = gh
                .graphql(
                    token_of(t.by.as_deref()),
                    rv::edit_comment(&t.comment_id, &rv::fixed(&t.body, note, &links)),
                )
                .await;
            if let Err(e) = edit {
                worker::console_error!("marking a finding fixed: {}", e.0.message);
            }
        }
        let ids: Vec<String> = fixing.iter().map(|(t, _)| t.id.clone()).collect();
        for (id, result) in ids
            .iter()
            .zip(resolve(&ctx.cfg, writer, row, repo, &ids).await?)
        {
            match result {
                Ok(_) => resolved_ids.push(id.clone()),
                Err(why) => worker::console_error!("resolving {id}: {why}"),
            }
        }
        let fixed: BTreeSet<&str> = resolved_ids.iter().map(String::as_str).collect();
        let mut fixed_in_text = Vec::new();
        // How the issues each earlier review found stand now, atop its
        // summary, with those in its text that the new commits fixed
        // marked; it is hidden as outdated once all are addressed.
        for s in &restating {
            let token = token_of(Some(&s.by));
            let in_text = fixing_in_text
                .get(s.id.as_str())
                .map(Vec::as_slice)
                .unwrap_or_default();
            let numbers: Vec<u32> = in_text.iter().map(|(n, _)| *n).collect();
            let mut standing = rv::standing(s, &threads, &fixed, &numbers);
            if let Some(body) = rv::restated(s, standing, in_text, &links) {
                match gh.graphql(token, rv::edit_summary(&s.id, &body)).await {
                    Ok(_) => {
                        fixed_in_text.extend(numbers.iter().map(|n| rv::in_text_id(&s.id, *n)))
                    }
                    Err(e) => {
                        worker::console_error!(
                            "restating an earlier review's summary: {}",
                            e.0.message
                        );
                        // Its findings stay unmarked, and so open: it
                        // stays shown for them.
                        standing = rv::standing(s, &threads, &fixed, &[]);
                    }
                }
            }
            if standing.addressed()
                && let Err(e) = gh.graphql(token, rv::hide_outdated(&s.id)).await
            {
                worker::console_error!("hiding an earlier review's summary: {}", e.0.message);
            }
        }
        resolved_ids.extend(fixed_in_text);
        Ok::<_, AppError>(resolved_ids)
    }
    .await;
    if let Some(o) = &other {
        o.revoke().await;
    }
    let resolved_ids = edited?;
    let fixed: BTreeSet<&str> = resolved_ids.iter().map(String::as_str).collect();
    // fctl's threads still open, and those in the text of earlier summaries
    // still shown, which have no threads to resolve: for the agent that
    // opened the pull request too (`pass_on`).
    let open = rv::still_open(&threads, &restating, &fixed);
    let still_open = open.len();
    let state = rv::outcome(sub.findings.len(), still_open);
    q(
        &ctx.db,
        "UPDATE reviews SET state = ?, findings = ?, resolved = ?, still_open = ?, review_url = ?, finished_at = ?, \
         reason = NULL WHERE session_id = ?",
        &[
            s(state.as_str()),
            n(sub.findings.len() as i64),
            n(resolved_ids.len() as i64),
            n(still_open as i64),
            os(url.as_deref()),
            n(ctx.now),
            s(&row.session_id),
        ],
    )?
    .run()
    .await?;
    let (env, session_id) = (ctx.env.clone(), row.session_id.clone());
    ctx.defer(async move {
        to_webhooks(&env, &session_id, HookKind::ReviewFinished).await;
        Ok(())
    });
    // Its check once D1 says how it went: the lookup that GitHub's word of
    // the check brings shows the pull request's sessions what it found
    // (`crate::pull_requests`). The review is posted by now, whatever
    // GitHub says to the check.
    if let Some(check) = row.check_run_id.and_then(|c| u64::try_from(c).ok()) {
        let body = rv::check_posted(
            &sub.findings,
            resolved_ids.len(),
            still_open,
            url.as_deref(),
            &links,
        );
        let owed = match gh.update_check(token, repo, check, body).await {
            Ok(Ok(())) => false,
            Ok(Err((status, why))) => {
                worker::console_error!("completing a review's check: {why}");
                fctl_domain::review_app::passes(status, &why)
            }
            Err(e) => {
                worker::console_error!("completing a review's check: {}", e.0.message);
                true
            }
        };
        if owed {
            owe_check(&ctx.db, &row.session_id, true).await;
        }
    } else if row.check_error.is_none() {
        // Its check, which fctl may have kept meanwhile (`announce`).
        let (env, cfg, session_id) = (ctx.env.clone(), ctx.cfg.clone(), row.session_id.clone());
        ctx.defer(async move {
            let db = env.d1("DB")?;
            settle(&env, &cfg, &db, &session_id).await
        });
    }
    Ok(Posting {
        open: rv::open_in(&answer),
        review: PostedReview {
            state,
            url,
            comments: count((sub.findings.len() - in_text) as i64),
            in_text: count(in_text as i64),
            resolved: resolved_ids,
            still_open: count(still_open as i64),
            again: false,
            sent_to: None,
        },
        review_id,
        spots,
        still_open: open,
    })
}

/// Resolves review threads `ids` of `repo` as review `row`'s writer, or,
/// where that's the review app and it can't (GitHub asks for a token that
/// may write contents), as the GitHub App. Each thread's result, in order.
async fn resolve(
    cfg: &Config,
    writer: &Writer<'_>,
    row: &ReviewRow,
    repo: &RepoRef,
    ids: &[String],
) -> AppResult<Vec<Result<bool, String>>> {
    match writer.gh.resolve_threads(writer.inst, repo, ids).await {
        Err(e) if writer.review => {
            worker::console_error!(
                "{} can't resolve threads on {}: {}",
                writer.gh.slug(),
                repo.full_name(),
                e.0.message
            );
            let inst = row
                .installation_id
                .and_then(|i| u64::try_from(i).ok())
                .ok_or(e)?;
            github::from_config(cfg, now_ms())?
                .resolve_threads(inst, repo, ids)
                .await
        }
        resolved => resolved,
    }
}

/// The pages that what fctl writes on GitHub for a review links to.
struct Pages {
    /// The review's session.
    session: String,
    /// The reviewed commit, on GitHub.
    commit: String,
    /// The project's review agents.
    settings: String,
}

impl Pages {
    async fn of(ctx: &Ctx, row: &ReviewRow) -> AppResult<Self> {
        Self::on(&ctx.cfg, &ctx.db, row).await
    }

    async fn on(cfg: &Config, db: &D1Database, row: &ReviewRow) -> AppResult<Self> {
        let project_slug = project_slug(db, &row.project_id).await?;
        Ok(Self {
            session: cfg.url(&format!("/s/{}", row.session_id)),
            commit: format!("{}/commits/{}", row.url, row.head_sha),
            settings: cfg.url(&format!("/p/{project_slug}?tab=reviews")),
        })
    }

    fn links<'a>(&'a self, row: &'a ReviewRow) -> Links<'a> {
        Links {
            sha: &row.head_sha,
            commit_url: &self.commit,
            session: &row.session_id,
            session_url: &self.session,
            settings_url: &self.settings,
        }
    }
}

async fn project_slug(db: &D1Database, project_id: &str) -> AppResult<String> {
    #[derive(Deserialize)]
    struct Slug {
        slug: String,
    }
    let slug: Option<Slug> = q(
        db,
        "SELECT slug FROM projects WHERE id = ?",
        &[s(project_id)],
    )?
    .first()
    .await?;
    slug.map(|s| s.slug).ok_or_else(|| not_found("Project"))
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::db::Count;
    use crate::error::internal;
    use crate::testing;
    use wasm_bindgen_test::wasm_bindgen_test;

    const NOW: i64 = 1_790_000_000_000;

    /// A project whose review agents are on and run for Ada, who owns its
    /// workspace and has a Claude connection; and Ada.
    async fn project(db: &D1Database) -> AppResult<(ProjectRow, UserRow)> {
        for sql in [
            "INSERT INTO users (id, email, name, created_at, updated_at) VALUES ('usr_ada', 'ada@example.com', 'Ada', 0, 0)",
            "INSERT INTO workspaces (id, slug, name, created_at, updated_at) VALUES ('wsp_acme', 'acme', 'Acme', 0, 0)",
            "INSERT INTO workspace_members (workspace_id, user_id, email, role, created_at) \
             VALUES ('wsp_acme', 'usr_ada', 'ada@example.com', 'owner', 0)",
            "INSERT INTO projects (id, slug, name, repo_owner, repo_name, created_by, created_at, updated_at, workspace_id) \
             VALUES ('prj_web', 'web', 'Web', 'acme', 'web', 'usr_ada', 0, 0, 'wsp_acme')",
            "INSERT INTO claude_credentials (id, user_id, kind, secret_enc, created_at, updated_at) \
             VALUES ('crd_ada', 'usr_ada', 'oauth', 'sealed', 0, 0)",
            "INSERT INTO project_reviews (project_id, enabled, operator_id, updated_at) VALUES ('prj_web', 1, 'usr_ada', 0)",
        ] {
            q(db, sql, &[])?.run().await?;
        }
        let project: ProjectRow = q(
            db,
            &format!("{PROJECT_SELECT} WHERE p.id = ?2"),
            &[s("usr_ada"), s("prj_web")],
        )?
        .first()
        .await?
        .ok_or_else(|| internal("no project"))?;
        let ada: UserRow = q(
            db,
            &format!("SELECT {} FROM users u WHERE u.id = ?", user_columns("u")),
            &[s("usr_ada")],
        )?
        .first()
        .await?
        .ok_or_else(|| internal("no Ada"))?;
        Ok((project, ada))
    }

    fn pull_request() -> PullRequest {
        PullRequest {
            repo: RepoRef {
                owner: "acme".into(),
                name: "web".into(),
            },
            number: 12,
            url: "https://github.com/acme/web/pull/12".into(),
            title: "Retry failed uploads".into(),
            head_sha: "4b825dc642cb6eb9a060e54bf8d69288fbee4904".into(),
            head_ref: "retry-uploads".into(),
            base_ref: "main".into(),
            author: Some("ada".into()),
            association: Some("OWNER".into()),
            draft: false,
            open: true,
            fork: false,
            updated_at: Some(NOW),
        }
    }

    /// How many rows `sql` (`SELECT COUNT(*) AS n …`) counts.
    async fn count(db: &D1Database, sql: &str) -> AppResult<i64> {
        let c: Option<Count> = q(db, sql, &[])?.first().await?;
        Ok(c.map_or(0, |c| c.n))
    }

    /// What two racing [`put`]s came to: how many put a review in, and how
    /// many answered `Already`.
    fn outcomes(results: [AppResult<Result<Put, Started>>; 2]) -> AppResult<(usize, usize)> {
        let (mut put, mut already) = (0, 0);
        for r in results {
            match r? {
                Ok(_) => put += 1,
                Err(Started::Already) => already += 1,
                Err(Started::Review(_)) => return Err(internal("a put started a review")),
                Err(Started::Skipped(why)) => return Err(internal(format!("skipped: {why}"))),
            }
        }
        Ok((put, already))
    }

    /// The project has one review and one session, and counted one: the
    /// batch that lost the race to `reviews_commit` left nothing behind.
    async fn one_review(db: &D1Database) -> AppResult<()> {
        assert_eq!(count(db, "SELECT COUNT(*) AS n FROM reviews").await?, 1);
        assert_eq!(count(db, "SELECT COUNT(*) AS n FROM sessions").await?, 1);
        assert_eq!(
            count(
                db,
                "SELECT session_counter AS n FROM projects WHERE id = 'prj_web'"
            )
            .await?,
            1
        );
        Ok(())
    }

    /// GitHub sends `synchronize` and another delivery about the same
    /// commit close together (fctl#495): both read the commit's attempts
    /// before either puts its review in, and the one whose batch fails
    /// finds the other's review.
    #[wasm_bindgen_test]
    async fn two_deliveries_about_one_commit_put_one_review() -> AppResult<()> {
        let db = testing::database();
        let (project, _) = project(&db).await?;
        let pr = pull_request();
        let (a, b) = futures::join!(
            put(&db, NOW, &project, &pr, 1, None, true),
            put(&db, NOW, &project, &pr, 1, None, true),
        );
        assert_eq!(outcomes([a, b])?, (1, 1));
        one_review(&db).await
    }

    /// Two people ask for another review of a commit at once: one more
    /// review, of the commit's next attempt.
    #[wasm_bindgen_test]
    async fn two_asking_at_once_put_one_more_review() -> AppResult<()> {
        let db = testing::database();
        let (project, ada) = project(&db).await?;
        let pr = pull_request();
        let first = put(&db, NOW, &project, &pr, 1, None, true).await?;
        assert!(first.is_ok(), "the delivery's review wasn't put in");
        let (a, b) = futures::join!(
            put(&db, NOW, &project, &pr, 1, Some(&ada), true),
            put(&db, NOW, &project, &pr, 1, Some(&ada), true),
        );
        assert_eq!(outcomes([a, b])?, (1, 1));
        assert_eq!(
            count(&db, "SELECT COUNT(*) AS n FROM reviews WHERE attempt = 1").await?,
            1
        );
        assert_eq!(count(&db, "SELECT COUNT(*) AS n FROM sessions").await?, 2);
        Ok(())
    }

    /// A delivery about a commit that has its review answers `Already`
    /// before it tries to put another in.
    #[wasm_bindgen_test]
    async fn a_later_delivery_about_a_reviewed_commit_is_already() -> AppResult<()> {
        let db = testing::database();
        let (project, _) = project(&db).await?;
        let pr = pull_request();
        let first = put(&db, NOW, &project, &pr, 1, None, true).await;
        let second = put(&db, NOW, &project, &pr, 1, None, true).await;
        assert_eq!(outcomes([first, second])?, (1, 1));
        one_review(&db).await
    }

    /// A review's findings go to the agent that opened its pull request for
    /// as many reviews in a row as its project's owners chose: five until
    /// they choose, which the migration gives projects that had review
    /// agents before.
    #[wasm_bindgen_test]
    async fn reviews_pass_on_as_many_rounds_as_their_project_s_owners_chose() -> AppResult<()> {
        let db = testing::database();
        let (project, _) = project(&db).await?;
        assert_eq!(rounds(None), rv::DEFAULT_ROUNDS);
        assert_eq!(
            rounds(settings(&db, &project.id).await?.as_ref()),
            rv::DEFAULT_ROUNDS
        );
        let Ok(review) = put(&db, NOW, &project, &pull_request(), 1, None, true).await? else {
            return Err(internal("the delivery's review wasn't put in"));
        };
        assert_eq!(
            rounds_of(&db, review.id.as_str()).await?,
            rv::DEFAULT_ROUNDS
        );
        q(
            &db,
            "UPDATE project_reviews SET rounds = 3 WHERE project_id = ?",
            &[s(&project.id)],
        )?
        .run()
        .await?;
        assert_eq!(rounds(settings(&db, &project.id).await?.as_ref()), 3);
        assert_eq!(rounds_of(&db, review.id.as_str()).await?, 3);
        // A review fctl kept no record of: as many as by default.
        assert_eq!(rounds_of(&db, "ses_unknown").await?, rv::DEFAULT_ROUNDS);
        Ok(())
    }

    /// A review of acme/web#12: `(session, state, check_run_id,
    /// check_error, finished_at)`.
    type Kept<'a> = (&'a str, &'a str, Option<i64>, Option<&'a str>, Option<i64>);

    /// Reviews of acme/web#12 in the project, with their sessions.
    async fn reviews_of_12(db: &D1Database, rows: &[Kept<'_>]) -> AppResult<()> {
        project(db).await?;
        for (i, (id, state, check, error, finished)) in rows.iter().enumerate() {
            q(
                db,
                "INSERT INTO sessions (id, project_id, number, title, prompt, status, created_by, claude_session_id, \
                 created_at, updated_at) VALUES (?, 'prj_web', ?, 'Review', 'Review it', 'stopped', 'usr_ada', ?, 0, 0)",
                &[s(id), n(i as i64 + 1), s(id)],
            )?
            .run()
            .await?;
            q(
                db,
                "INSERT INTO reviews (session_id, project_id, repo, repo_key, number, head_sha, attempt, url, \
                 check_run_id, check_error, state, finished_at, created_at) \
                 VALUES (?, 'prj_web', 'acme/web', 'acme/web', 12, 'abc', ?, 'u', ?, ?, ?, ?, 0)",
                &[
                    s(id),
                    n(i as i64),
                    crate::db::on(*check),
                    os(*error),
                    s(state),
                    crate::db::on(*finished),
                ],
            )?
            .run()
            .await?;
        }
        Ok(())
    }

    /// Each review's `check_owed`, by session.
    async fn owed(db: &D1Database) -> AppResult<Vec<(String, i64)>> {
        #[derive(Deserialize)]
        struct Row {
            session_id: String,
            #[serde(deserialize_with = "int")]
            check_owed: i64,
        }
        let rows: Vec<Row> = q(
            db,
            "SELECT session_id, check_owed FROM reviews ORDER BY session_id",
            &[],
        )?
        .all()
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| (r.session_id, r.check_owed))
            .collect())
    }

    /// A review superseded before fctl kept its check's id owes the check:
    /// `announce` may never keep it (kalaspuff/bsonic#283's stayed queued).
    #[wasm_bindgen_test]
    async fn superseded_reviews_owe_the_checks_fctl_has_no_id_of() -> AppResult<()> {
        let db = testing::database();
        reviews_of_12(
            &db,
            &[
                ("ses_a", "running", None, None, None),
                ("ses_b", "running", Some(7), None, None),
                (
                    "ses_c",
                    "running",
                    None,
                    Some("GitHub refused the check"),
                    None,
                ),
                ("ses_d", "passed", None, None, Some(NOW - 1000)),
                ("ses_new", "running", None, None, None),
            ],
        )
        .await?;
        let gone =
            mark_superseded(&db, "prj_web", "acme/web", 12, "ses_new", "Newer.", NOW).await?;
        let mut gone: Vec<(String, Option<i64>)> = gone
            .into_iter()
            .map(|g| (g.session_id, g.check_run_id))
            .collect();
        gone.sort();
        assert_eq!(
            gone,
            vec![
                ("ses_a".to_owned(), None),
                ("ses_b".to_owned(), Some(7)),
                ("ses_c".to_owned(), None),
            ]
        );
        assert_eq!(
            owed(&db).await?,
            vec![
                ("ses_a".to_owned(), 1),
                ("ses_b".to_owned(), 0),
                ("ses_c".to_owned(), 0),
                ("ses_d".to_owned(), 0),
                ("ses_new".to_owned(), 0),
            ]
        );
        Ok(())
    }

    /// The hourly job ends the checks of reviews that ended and owe them,
    /// newest first, for two days.
    #[wasm_bindgen_test]
    async fn the_hourly_job_ends_owed_checks_for_two_days() -> AppResult<()> {
        let db = testing::database();
        let day = 24 * 60 * 60 * 1000;
        reviews_of_12(
            &db,
            &[
                ("ses_old", "passed", Some(1), None, Some(NOW - 3 * day)),
                ("ses_passed", "passed", Some(2), None, Some(NOW - 2000)),
                ("ses_stopped", "stopped", Some(3), None, Some(NOW - 1000)),
                ("ses_posting", "posting", Some(4), None, None),
                ("ses_settled", "commented", Some(5), None, Some(NOW)),
            ],
        )
        .await?;
        for id in [
            "ses_old",
            "ses_passed",
            "ses_stopped",
            "ses_posting",
            "ses_settled",
        ] {
            owe_check(&db, id, true).await;
        }
        owe_check(&db, "ses_settled", false).await;
        assert_eq!(
            owed_checks(&db, NOW).await?,
            vec!["ses_stopped".to_owned(), "ses_passed".to_owned()]
        );
        // The one over two days old owes nothing any more.
        assert_eq!(
            owed(&db).await?,
            vec![
                ("ses_old".to_owned(), 0),
                ("ses_passed".to_owned(), 1),
                ("ses_posting".to_owned(), 1),
                ("ses_settled".to_owned(), 0),
                ("ses_stopped".to_owned(), 1),
            ]
        );
        Ok(())
    }
}

// ───────────────────────────── webhooks ─────────────────────────────

/// A review as webhooks post it.
fn hooked(cfg: &Config, row: &ReviewRow) -> HookReview {
    HookReview {
        session_id: SessionId(row.session_id.clone()),
        session_url: cfg.url(&format!("/s/{}", row.session_id)),
        pull_request: HookPullRequest {
            repo: row.repo.clone(),
            number: row.number(),
            url: row.url.clone(),
            title: row.title.clone(),
            state: None,
            checks: None,
        },
        commit: row.head_sha.clone(),
        state: row.state().as_str().to_owned(),
        findings: count(row.findings),
        fixed: count(row.resolved),
        still_open: count(row.still_open),
        review_url: row.review_url.clone(),
        reason: row.reason.clone(),
        operator: Some(HookPerson {
            id: row.operator_id.clone(),
            name: row.operator_name.clone().unwrap_or_default(),
        }),
        created_at: row.created_at,
        finished_at: row.finished_at,
    }
}

/// Tells the workspace's webhooks of review `session_id`, as D1 has it now
/// (`review.*`). What fails is logged: the review goes on without them.
pub async fn to_webhooks(env: &Env, session_id: &str, kind: HookKind) {
    let sent: AppResult<()> = async {
        let db = env.d1("DB")?;
        let Some(row) = of_session(&db, session_id).await? else {
            return Ok(());
        };
        let cfg = Config::from_env(env);
        let e =
            fctl_domain::hooks::review_event(kind, hooked(&cfg, &row), &row.project_id, now_ms());
        crate::hooks::emit(env, None, e).await
    }
    .await;
    if let Err(e) = sent {
        worker::console_error!(
            "webhooks: {} of {session_id}: {}",
            kind.as_str(),
            e.0.message
        );
    }
}
