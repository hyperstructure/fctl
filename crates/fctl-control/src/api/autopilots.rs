//! A project's autopilot (experimental), `/api/v1/projects/{id}/autopilot`
//! (`crate::autopilots`): putting a project on autopilot and changing,
//! pausing, resuming, waking and taking it off; the notes people steer it
//! with and their answers to what it asks; its log, plan and asks, which
//! its own session writes; and what waits for the caller across their
//! workspaces (`/api/v1/autopilots/asks`).
//!
//! Everyone who sees the project sees its autopilot, except that what a
//! workspace's autopilot does (its plan, notes, asks, sessions, log, brief
//! and own session) reaches projects some of them don't see: it is its
//! workspace's admins' ([`AutopilotCan::read`]), and others see only that
//! it runs, and how; it stays a workspace's autopilot. Those who may steer
//! it ([`AutopilotCan::steer`]: the project's maintainers and owners, and
//! for a workspace's autopilot its workspace's admins) steer it, answer
//! it, wake, pause and resume it, change and take it off. It runs on its
//! owner's Claude subscription: changing how much it works (its check-in,
//! how many sessions, its model), resuming it or taking it over runs it on
//! the changer's from then on, as for schedules. Its own session, acting as
//! its owner, writes its log and plan, asks people, says when to wake and
//! pauses itself (`fctl_domain::autopilot::allows`).

use crate::access::{self, ProjectAccess};
use crate::autopilots::{self as engine, AutopilotRow, Entry};
use crate::ctx::Ctx;
use crate::db::{int, n, on, opt_int, os, q, s};
use crate::error::{AppError, AppResult, conflict, forbidden, not_found, validation};
use crate::http;
use crate::model::{PROJECT_SELECT, PROJECT_VISIBLE, ProjectRow, UserRow};
use fctl_domain::autopilot as ap;
use fctl_domain::verify::Sensitive;
use fctl_proto::autopilot::*;
use fctl_proto::session::{SessionRef, SessionSchedule, WorkspaceRole};
use fctl_proto::{ProjectId, ScheduleId, SessionId};
use serde::Deserialize;
use worker::{Request, Response};

/// How long answered asks stay in the autopilot's list.
const ASKS_KEPT_MS: i64 = 7 * 86_400_000;

/// Why a change or a resume that started from whose it was didn't happen:
/// someone took it over, or its owner changed whether they keep it,
/// meanwhile.
const MOVED_ON: &str =
    "Whose subscription the autopilot runs on changed meanwhile: look again, then try again.";

/// The project and its autopilot, if it has one, with what the caller may
/// do.
struct Loaded {
    p: ProjectAccess,
    row: Option<AutopilotRow>,
    can: AutopilotCan,
}

async fn load(ctx: &Ctx, id: &str) -> AppResult<Loaded> {
    let p = access::project(ctx, id).await?;
    let row = engine::row(&ctx.db, &p.row.id).await?;
    let can = can(ctx, &p, row.as_ref()).await?;
    Ok(Loaded { p, row, can })
}

/// What the caller may do with the autopilot of `p` (one it would put on
/// when it has none).
async fn can(ctx: &Ctx, p: &ProjectAccess, row: Option<&AutopilotRow>) -> AppResult<AutopilotCan> {
    let manages = fctl_domain::perm::can_manage_project(p.role);
    let steer = match row.map(AutopilotRow::scope) {
        Some(AutopilotScope::Workspace) => manages && is_admin(ctx, p.workspace_id()).await?,
        _ => manages,
    };
    // A workspace's autopilot works across the workspace: what it does is
    // for its admins, who steer it. The autopilot sees its own.
    let read = match row.map(AutopilotRow::scope) {
        Some(AutopilotScope::Workspace) => ctx.autopilot().is_some() || steer,
        _ => true,
    };
    Ok(AutopilotCan {
        steer: steer && ctx.autopilot().is_none(),
        secrets: manages && ctx.autopilot().is_none(),
        read,
    })
}

async fn is_admin(ctx: &Ctx, workspace_id: &str) -> AppResult<bool> {
    let user = ctx.user()?;
    Ok(crate::workspaces::member(&ctx.db, workspace_id, &user.id)
        .await?
        .and_then(|m| WorkspaceRole::parse(&m.role))
        .is_some_and(|r| matches!(r, WorkspaceRole::Owner | WorkspaceRole::Admin)))
}

fn require(row: Option<AutopilotRow>) -> AppResult<AutopilotRow> {
    row.filter(|r| r.state() != AutopilotState::Off)
        .ok_or_else(|| not_found("Autopilot"))
}

fn require_steer(l: &Loaded) -> AppResult<()> {
    if l.can.steer {
        Ok(())
    } else if ctx_is_autopilot(l) {
        Err(forbidden("An autopilot doesn't steer itself: people do."))
    } else {
        Err(forbidden(
            "Only those who manage the project steer its autopilot: its maintainers and owners, and for a workspace's autopilot the workspace's admins.",
        ))
    }
}

fn ctx_is_autopilot(l: &Loaded) -> bool {
    !l.can.secrets && !l.can.steer && fctl_domain::perm::can_manage_project(l.p.role)
}

/// The caller is the autopilot's own session.
fn require_pilot(ctx: &Ctx, l: &Loaded) -> AppResult<()> {
    match ctx.autopilot() {
        Some(a) if a.project_id == l.p.row.id => Ok(()),
        _ => Err(forbidden(
            "The autopilot writes this from its own session: people steer it with notes.",
        )),
    }
}

// ───────────────────────────── reading ─────────────────────────────

/// `GET /api/v1/projects/{id}/autopilot`.
pub async fn get(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let l = load(ctx, id).await?;
    // One that is off too: it keeps its direction, notes, plan, files, log
    // and asks for when the project is put on autopilot again.
    let row = l.row.clone().ok_or_else(|| not_found("Autopilot"))?;
    http::ok(&view(ctx, &l.p, &row, l.can).await?)
}

/// The autopilot as people see it.
async fn view(
    ctx: &Ctx,
    p: &ProjectAccess,
    row: &AutopilotRow,
    can: AutopilotCan,
) -> AppResult<Autopilot> {
    let db = &ctx.db;
    let notes = notes(ctx, &row.project_id).await?;
    let asks = asks(ctx, &row.project_id, ctx.now - ASKS_KEPT_MS).await?;
    let crew: Vec<engine::CrewRow> = q(
        db,
        &format!(
            "{} WHERE s.autopilot_id = ? AND s.autopilot_role = 'crew' \
             ORDER BY CASE WHEN s.status IN ('queued','provisioning','preparing','running','idle','paused','stopping') THEN 0 ELSE 1 END, \
             s.created_at DESC LIMIT 20",
            engine::CREW_SELECT
        ),
        &[s(&row.project_id)],
    )?
    .all()
    .await?;
    #[derive(Deserialize)]
    struct Count {
        #[serde(deserialize_with = "int", default)]
        n: i64,
    }
    let total: Option<Count> = q(
        db,
        "SELECT COUNT(*) AS n FROM sessions WHERE autopilot_id = ? AND autopilot_role = 'crew'",
        &[s(&row.project_id)],
    )?
    .first()
    .await?;
    let problem = engine::problem(db, &p.row, row, ctx.now).await?;
    let held: Vec<HeldMessage> = engine::held(db, &row.project_id)
        .await?
        .iter()
        .enumerate()
        .map(|(ahead, h)| h.view(ahead))
        .collect();
    let a = Autopilot {
        project_id: ProjectId(row.project_id.clone()),
        project_slug: p.row.slug.clone(),
        scope: row.scope(),
        state: row.state(),
        paused_reason: row.paused_reason.clone(),
        paused_by: row.paused_by_ref(),
        paused_at: row.paused_at,
        pauser: row
            .pauser()
            .filter(|_| row.state() == AutopilotState::Paused),
        owner: row.owner_ref(),
        keep_owner: row.keep_owner,
        direction: row.direction.clone(),
        direction_by: row.direction_by_ref(),
        direction_at: row.direction_at,
        plan: row.plan.clone(),
        plan_at: row.plan_at,
        powers: row.powers(),
        check_in_minutes: row.check_in(),
        crew_max: row.crew_max(),
        model: row.model.clone(),
        effort: row.effort.clone(),
        handoff_at: row.handoff_at(),
        fresh_asked: row.state() == AutopilotState::On
            && row.reasons().contains(&AutopilotWakeReason::Fresh),
        session: row.session(ctx.now),
        wake_at: row.wake_at.filter(|_| row.state() == AutopilotState::On),
        wake_reason: row
            .wake_reason()
            .filter(|_| row.state() == AutopilotState::On),
        woken_at: row.woken_at,
        check_ins: u32::try_from(row.check_ins).unwrap_or(0),
        problem,
        notes,
        asks,
        crew: crew.iter().map(crew_of).collect(),
        crew_total: total.map_or(0, |t| u32::try_from(t.n).unwrap_or(0)),
        held,
        can,
        created_at: row.created_at,
        updated_at: row.updated_at,
    };
    if can.read {
        return Ok(a);
    }
    // Who doesn't see what it does sees that it runs, and how: not why it
    // paused, which can tell of its work.
    Ok(Autopilot {
        paused_reason: None,
        direction: String::new(),
        direction_by: None,
        plan: None,
        plan_at: None,
        session: None,
        notes: Vec::new(),
        asks: Vec::new(),
        crew: Vec::new(),
        crew_total: 0,
        held: Vec::new(),
        ..a
    })
}

/// What it does, for those who see it ([`AutopilotCan::read`]).
fn require_read(l: &Loaded) -> AppResult<()> {
    if l.can.read {
        Ok(())
    } else {
        Err(forbidden(
            "What a workspace's autopilot does reaches all the workspace's projects: its admins see it.",
        ))
    }
}

fn crew_of(c: &engine::CrewRow) -> AutopilotCrew {
    AutopilotCrew {
        id: SessionId(c.id.clone()),
        project_id: ProjectId(c.project_id.clone()),
        project_slug: c.project_slug.clone(),
        number: u32::try_from(c.number).unwrap_or(0),
        title: c.title.clone(),
        status: c.status(),
        question: c.question_text(),
        pull_requests: c.pull_requests(),
        created_at: c.created_at,
        last_activity_at: c.last_activity_at,
    }
}

#[derive(Deserialize)]
struct NoteRow {
    id: String,
    text: String,
    author_id: Option<String>,
    author_name: Option<String>,
    author_avatar: Option<String>,
    #[serde(deserialize_with = "int")]
    created_at: i64,
    #[serde(deserialize_with = "opt_int", default)]
    seen_at: Option<i64>,
}

async fn notes(ctx: &Ctx, project_id: &str) -> AppResult<Vec<AutopilotNote>> {
    let rows: Vec<NoteRow> = q(
        &ctx.db,
        "SELECT n.id, n.text, n.author_id, u.name AS author_name, u.avatar_url AS author_avatar, n.created_at, n.seen_at \
         FROM autopilot_notes n LEFT JOIN users u ON u.id = n.author_id WHERE n.project_id = ? \
         ORDER BY n.created_at DESC, n.id DESC",
        &[s(project_id)],
    )?
    .all()
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| AutopilotNote {
            author: engine::user_ref(
                r.author_id.as_deref(),
                r.author_name.as_deref(),
                &r.author_avatar,
            ),
            id: r.id,
            text: r.text,
            created_at: r.created_at,
            seen_at: r.seen_at,
        })
        .collect())
}

/// Its open asks, then those closed since `since`, newest first.
async fn asks(ctx: &Ctx, project_id: &str, since: i64) -> AppResult<Vec<AutopilotAsk>> {
    let rows: Vec<engine::AskRow> = q(
        &ctx.db,
        &format!(
            "{} WHERE k.project_id = ? AND (k.status = 'open' OR COALESCE(k.answered_at, k.created_at) > ?) \
             ORDER BY CASE WHEN k.status = 'open' THEN 0 ELSE 1 END, k.created_at DESC LIMIT 40",
            engine::ASK_SELECT
        ),
        &[s(project_id), n(since)],
    )?
    .all()
    .await?;
    let mut out = Vec::new();
    for r in rows {
        out.push(ask_of(ctx, &r).await?);
    }
    Ok(out)
}

async fn ask_of(ctx: &Ctx, r: &engine::AskRow) -> AppResult<AutopilotAsk> {
    let secret = match (&r.secret_name, &r.secret_project_id) {
        (Some(name), Some(project)) => {
            #[derive(Deserialize)]
            struct Found {
                #[allow(dead_code)]
                name: String,
            }
            let exists: Option<Found> = q(
                &ctx.db,
                "SELECT name FROM project_secrets WHERE project_id = ? AND name = ?",
                &[s(project), s(name)],
            )?
            .first()
            .await?;
            Some(AskedSecret {
                name: name.clone(),
                project_id: ProjectId(project.clone()),
                project_slug: r.secret_project_slug.clone().unwrap_or_default(),
                exists: exists.is_some(),
            })
        }
        _ => None,
    };
    Ok(AutopilotAsk {
        id: r.id.clone(),
        kind: r.kind(),
        text: r.text.clone(),
        detail: r.detail.clone(),
        options: r.options(),
        secret,
        about: r.about(),
        about_gone: r.asked_about.is_some() && r.about().is_none(),
        status: r.status(),
        answer: r.answer.clone(),
        files: r.files(),
        answered_by: engine::user_ref(
            r.answered_by.as_deref(),
            r.answered_by_name.as_deref(),
            &r.answered_by_avatar,
        ),
        answered_at: r.answered_at,
        session: match (&r.session_id, r.session_number) {
            (Some(id), Some(number)) => Some(SessionRef {
                id: SessionId(id.clone()),
                number: u32::try_from(number).unwrap_or(0),
                title: r.session_title.clone().unwrap_or_default(),
            }),
            _ => None,
        },
        created_at: r.created_at,
    })
}

/// `GET …/autopilot/log`: its log, newest first, a page at a time
/// (`?before=` the last entry's id, `?limit=` up to 200).
pub async fn log(ctx: &mut Ctx, req: &Request, id: &str) -> AppResult<Response> {
    let l = load(ctx, id).await?;
    require_read(&l)?;
    let row = l.row.ok_or_else(|| not_found("Autopilot"))?;
    let limit = http::query(req, "limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    #[derive(Deserialize)]
    struct EntryRow {
        id: String,
        #[serde(deserialize_with = "int")]
        at: i64,
        kind: String,
        text: String,
        user_id: Option<String>,
        user_name: Option<String>,
        user_avatar: Option<String>,
        session_id: Option<String>,
        #[serde(deserialize_with = "opt_int", default)]
        session_number: Option<i64>,
        session_title: Option<String>,
        project_slug: Option<String>,
        from_session_id: Option<String>,
        schedule_id: Option<String>,
        schedule_name: Option<String>,
    }
    let mut params = vec![s(&row.project_id)];
    // A schedule it ran is the one that started the entry's session.
    let mut sql = "SELECT e.id, e.at, e.kind, e.text, e.user_id, u.name AS user_name, u.avatar_url AS user_avatar, \
         e.session_id, es.number AS session_number, es.title AS session_title, op.slug AS project_slug, e.from_session_id, \
         CASE WHEN e.kind = 'schedule' THEN es.schedule_id END AS schedule_id, sc.name AS schedule_name \
         FROM autopilot_log e LEFT JOIN users u ON u.id = e.user_id LEFT JOIN sessions es ON es.id = e.session_id \
         LEFT JOIN schedules sc ON sc.id = es.schedule_id AND e.kind = 'schedule' \
         LEFT JOIN projects op ON op.id = e.other_project_id WHERE e.project_id = ?1"
        .to_owned();
    if let Some(before) = http::query(req, "before") {
        params.push(s(&before));
        sql.push_str(
            " AND (e.at, e.id) < (SELECT at, id FROM autopilot_log WHERE id = ?2 AND project_id = ?1)",
        );
    }
    params.push(n(limit + 1));
    sql.push_str(&format!(
        " ORDER BY e.at DESC, e.id DESC LIMIT ?{}",
        params.len()
    ));
    let mut rows: Vec<EntryRow> = q(&ctx.db, &sql, &params)?.all().await?;
    let has_more = rows.len() as i64 > limit;
    rows.truncate(usize::try_from(limit).unwrap_or(50));
    http::ok(&AutopilotLog {
        entries: rows
            .into_iter()
            .map(|r| AutopilotEntry {
                by: engine::user_ref(r.user_id.as_deref(), r.user_name.as_deref(), &r.user_avatar),
                session: match (r.session_id, r.session_number) {
                    (Some(id), Some(number)) => Some(SessionRef {
                        id: SessionId(id),
                        number: u32::try_from(number).unwrap_or(0),
                        title: r.session_title.unwrap_or_default(),
                    }),
                    _ => None,
                },
                id: r.id,
                at: r.at,
                kind: AutopilotEntryKind::parse(&r.kind),
                text: ap::said(&r.text, r.user_name.as_deref()),
                project_slug: r.project_slug,
                from: r.from_session_id.map(SessionId),
                schedule: r.schedule_id.map(|id| SessionSchedule {
                    id: ScheduleId(id),
                    name: r.schedule_name,
                }),
            })
            .collect(),
        has_more,
    })
}

/// `GET …/autopilot/brief`: where things stand, as Markdown for its own
/// session (`fctl autopilot brief`), which then has seen its notes and
/// answers, those it showed. `?only=sessions,asks` shows only those parts
/// (`fctl_domain::autopilot::brief_parts`). People read it too.
pub async fn brief(ctx: &mut Ctx, req: &Request, id: &str) -> AppResult<Response> {
    let parts = ap::brief_parts(http::query(req, "only").as_deref()).map_err(AppError)?;
    let l = load(ctx, id).await?;
    let row = require(l.row.clone())?;
    require_read(&l)?;
    let (text, shown) = brief_of(ctx, &l.p.row, &row, &parts).await?;
    if ctx.autopilot().is_some() {
        engine::mark_seen(&ctx.db, &row.project_id, &shown.notes, &shown.asks, ctx.now).await?;
    }
    http::ok(&AutopilotBrief { brief: text })
}

/// What a brief showed of what people told the autopilot: its notes, and
/// the closed asks, whose answers it has then heard of; none of either
/// when it left out their part.
struct Shown {
    notes: Vec<String>,
    asks: Vec<String>,
}

async fn brief_of(
    ctx: &Ctx,
    project: &ProjectRow,
    row: &AutopilotRow,
    parts: &[ap::BriefPart],
) -> AppResult<(String, Shown)> {
    let db = &ctx.db;
    let notes = notes(ctx, &row.project_id).await?;
    let ask_rows: Vec<engine::AskRow> = q(
        db,
        &format!(
            "{} WHERE k.project_id = ? AND (k.status = 'open' OR COALESCE(k.answered_at, k.created_at) > ?) \
             ORDER BY CASE WHEN k.status = 'open' THEN 0 ELSE 1 END, k.created_at DESC LIMIT 20",
            engine::ASK_SELECT
        ),
        &[s(&row.project_id), n(ctx.now - 2 * 86_400_000)],
    )?
    .all()
    .await?;
    let crew: Vec<engine::CrewRow> = q(
        db,
        &format!(
            "{} WHERE s.autopilot_id = ? AND s.autopilot_role = 'crew' AND (s.status IN \
             ('queued','provisioning','preparing','running','idle','paused','stopping') OR s.updated_at > ?) \
             ORDER BY s.created_at DESC LIMIT 15",
            engine::CREW_SELECT
        ),
        &[s(&row.project_id), n(ctx.now - 2 * 86_400_000)],
    )?
    .all()
    .await?;
    let people = engine::managed(db, row, ctx.now).await?;
    let others = engine::others(db, row).await?;
    let held = engine::held(db, &row.project_id).await?;
    #[derive(Deserialize)]
    struct LogRow {
        #[serde(deserialize_with = "int")]
        at: i64,
        text: String,
        user_name: Option<String>,
        session_slug: Option<String>,
        #[serde(deserialize_with = "opt_int", default)]
        session_number: Option<i64>,
        session_title: Option<String>,
    }
    let entries: Vec<LogRow> = q(
        db,
        "SELECT e.at, e.text, u.name AS user_name, sp.slug AS session_slug, es.number AS session_number, \
         es.title AS session_title FROM autopilot_log e LEFT JOIN users u ON u.id = e.user_id \
         LEFT JOIN sessions es ON es.id = e.session_id LEFT JOIN projects sp ON sp.id = es.project_id \
         WHERE e.project_id = ? AND e.kind NOT IN ('woke', 'plan', 'file') ORDER BY e.at DESC, e.id DESC LIMIT 12",
        &[s(&row.project_id)],
    )?
    .all()
    .await?;
    #[derive(Deserialize)]
    struct Slug {
        slug: String,
    }
    let projects: Vec<String> = if row.scope() == AutopilotScope::Workspace {
        q(
            db,
            "SELECT slug FROM projects WHERE workspace_id = ? AND archived_at IS NULL ORDER BY created_at",
            &[s(&row.workspace_id)],
        )?
        .all::<Slug>()
        .await?
        .into_iter()
        .map(|p| p.slug)
        .collect()
    } else {
        Vec::new()
    };
    let owner = row.owner_name.clone().unwrap_or_else(|| "its owner".into());
    let workspace = project.workspace.workspace_name.clone().unwrap_or_default();
    let note_views: Vec<ap::NoteView> = notes
        .iter()
        .map(|n| ap::NoteView {
            text: &n.text,
            author: n.author.as_ref().map_or("Someone", |a| a.name.as_str()),
            at: n.created_at,
            new: n.seen_at.is_none(),
        })
        .collect();
    // Since its own session started: what it heard since is in that
    // session's conversation already.
    let started = row.session_created_at;
    let options: Vec<Vec<String>> = ask_rows.iter().map(engine::AskRow::options).collect();
    let ask_views: Vec<ap::AskView> = ask_rows
        .iter()
        .zip(options.iter())
        .map(|(a, o)| ap::AskView {
            heard: matches!((a.seen_at, started), (Some(seen), Some(started)) if seen >= started),
            ..engine::ask_view(a, o)
        })
        .collect();
    let questions: Vec<Option<String>> = crew.iter().map(engine::CrewRow::question_text).collect();
    let crew_views: Vec<ap::CrewView> = crew
        .iter()
        .zip(questions.iter())
        .map(|(c, q)| {
            let mut v = engine::crew_view(c);
            v.question = q.as_deref();
            v
        })
        .collect();
    let held_views: Vec<ap::HeldView> = held
        .iter()
        .map(|h| ap::HeldView {
            id: &h.id,
            reference: h.reference(),
            text: &h.text,
            files: h.attachments().len(),
            at: h.created_at,
        })
        .collect();
    let people_questions: Vec<Option<String>> =
        people.iter().map(engine::CrewRow::question_text).collect();
    let people_views: Vec<ap::CrewView> = people
        .iter()
        .zip(people_questions.iter())
        .map(|(c, q)| {
            let mut v = engine::managed_view(c);
            v.question = q.as_deref();
            v
        })
        .collect();
    let other_questions: Vec<Option<String>> =
        others.iter().map(engine::CrewRow::question_text).collect();
    let other_views: Vec<ap::OtherView> = others
        .iter()
        .zip(other_questions.iter())
        .map(|(o, q)| engine::other_view(o, q.as_deref()))
        .collect();
    // People's lines name them as they read ([`ap::said`]); their notes,
    // which don't, say who wrote them beside the note.
    let lines: Vec<String> = entries
        .iter()
        .map(|e| ap::said(&e.text, e.user_name.as_deref()))
        .collect();
    let log_views: Vec<ap::EntryView> = entries
        .iter()
        .zip(lines.iter())
        .map(|(e, text)| ap::EntryView {
            at: e.at,
            text,
            by: e
                .user_name
                .as_deref()
                .filter(|_| !e.text.starts_with(ap::WHO)),
            session: match (&e.session_slug, e.session_number) {
                (Some(slug), Some(n)) => Some(format!(
                    "{slug}#{n} “{}”",
                    e.session_title.as_deref().unwrap_or_default()
                )),
                _ => None,
            },
        })
        .collect();
    let shows = |part: ap::BriefPart| parts.contains(&part);
    let files = if shows(ap::BriefPart::Files) {
        engine::files(db, &row.project_id).await?
    } else {
        Vec::new()
    };
    let file_views: Vec<ap::FileView> = files
        .iter()
        .map(|f| ap::FileView {
            name: &f.name,
            size: u64::try_from(f.size).unwrap_or(0),
            at: f.updated_at,
        })
        .collect();
    let crowded = engine::crowded_memories(db, row, ctx.now).await?;
    let memory_views: Vec<ap::MemoryView> = crowded
        .iter()
        .map(|m| ap::MemoryView {
            project_slug: &m.slug,
            notes: u32::try_from(m.notes).unwrap_or(0),
            stale: u32::try_from(m.stale).unwrap_or(0),
            deletable: u32::try_from(m.deletable).unwrap_or(0),
        })
        .collect();
    let powers = row.powers();
    let direction_by = row.direction_by_name.clone();
    let shown = Shown {
        notes: notes
            .iter()
            .filter(|_| shows(ap::BriefPart::Notes))
            .map(|n| n.id.clone())
            .collect(),
        asks: ask_rows
            .iter()
            .filter(|a| shows(ap::BriefPart::Asks) && a.status() != AutopilotAskStatus::Open)
            .map(|a| a.id.clone())
            .collect(),
    };
    let text = ap::brief(&ap::Brief {
        place: ap::Place {
            project: &project.name,
            project_slug: &project.slug,
            workspace: &workspace,
            scope: row.scope(),
            owner: &owner,
        },
        rules: ap::Rules {
            powers: &powers,
            crew_max: row.crew_max(),
            check_in_minutes: row.check_in(),
            handoff_at: row.handoff_at(),
        },
        direction: &row.direction,
        direction_by: direction_by.as_deref(),
        direction_at: row.direction_at,
        plan: row.plan.as_deref(),
        plan_at: row.plan_at,
        notes: &note_views,
        asks: &ask_views,
        crew: &crew_views,
        held: &held_views,
        people: &people_views,
        others: &other_views,
        files: &file_views,
        memories: &memory_views,
        log: &log_views,
        projects: &projects,
        wake_at: row.wake_at,
        now: ctx.now,
        parts,
    });
    Ok((text, shown))
}

// ───────────────────────────── putting it on, and changing it ─────────────────────────────

/// `PUT /api/v1/projects/{id}/autopilot`: puts the project on autopilot,
/// on again once it was off, or changes its autopilot.
pub async fn put(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: PutAutopilotRequest = http::body(req).await?;
    let l = load(ctx, id).await?;
    if ctx.autopilot().is_some() {
        return Err(forbidden("An autopilot doesn't change itself: people do."));
    }
    let me = ctx.user()?.clone();
    if !fctl_domain::perm::can_manage_project(l.p.role) {
        return Err(forbidden(
            "Only the project's maintainers and owners put the project on autopilot, or change the autopilot.",
        ));
    }
    let model = body
        .model
        .as_deref()
        .map(str::trim)
        .map(|m| {
            if m.is_empty() || m == "default" {
                Ok(None)
            } else {
                fctl_domain::validate::model(m).map(Some)
            }
        })
        .transpose()
        .map_err(AppError)?;
    let effort = body
        .effort
        .as_deref()
        .map(str::trim)
        .map(|e| {
            if e.is_empty() || e == "default" {
                Ok(None)
            } else {
                fctl_domain::validate::effort(e).map(Some)
            }
        })
        .transpose()
        .map_err(AppError)?;
    let check_in = body
        .check_in_minutes
        .map(ap::check_in)
        .transpose()
        .map_err(AppError)?;
    let crew = body
        .crew_max
        .map(ap::crew_max)
        .transpose()
        .map_err(AppError)?;
    // Unsent, none (`0`: only after 12 hours), or a context size.
    let handoff = body
        .handoff_at
        .map(ap::handoff_at)
        .transpose()
        .map_err(AppError)?;
    let direction = body
        .direction
        .as_deref()
        .map(ap::direction)
        .transpose()
        .map_err(AppError)?;
    match l.row.clone().filter(|r| r.state() != AutopilotState::Off) {
        None => {
            // On, or on again: from what it had before, as far as asked.
            let before = l.row.clone();
            let scope = body
                .scope
                .or(before.as_ref().map(AutopilotRow::scope))
                .unwrap_or_default();
            // What a workspace's autopilot kept (its plan, notes, asks, log
            // and own sessions) reaches the whole workspace: it stays one,
            // its admins', rather than open up as a project's.
            if scope == AutopilotScope::Project
                && before.as_ref().map(AutopilotRow::scope) == Some(AutopilotScope::Workspace)
            {
                return Err(conflict(
                    "This project's autopilot ran the whole workspace, and what it kept reaches all its projects: it stays the workspace's. Its admins put it on again for the workspace.",
                ));
            }
            let direction = match (direction, &before) {
                (Some(d), _) => d,
                (None, Some(b)) => b.direction.clone(),
                (None, None) => ap::direction("").map_err(AppError)?,
            };
            let powers = match &body.powers {
                Some(p) => ap::powers(scope, p).map_err(AppError)?,
                None => before
                    .as_ref()
                    .filter(|b| b.scope() == scope)
                    .map_or_else(|| ap::default_powers(scope), AutopilotRow::powers),
            };
            if l.p.row.archived_at.is_some() {
                return Err(conflict("This project is archived"));
            }
            if !engine::workspace_allows(&ctx.db, l.p.workspace_id()).await? {
                return Err(forbidden(
                    "This workspace's admins haven't turned autopilots on: they do in its settings.",
                ));
            }
            if scope == AutopilotScope::Workspace {
                if !is_admin(ctx, l.p.workspace_id()).await? {
                    return Err(forbidden(
                        "Only a workspace's admins put it on autopilot as a whole.",
                    ));
                }
                if let Some(other) = engine::of_workspace(&ctx.db, l.p.workspace_id()).await?
                    && other.project_id != l.p.row.id
                {
                    return Err(conflict(
                        "This workspace has an autopilot already, which works in all its projects: take it off first.",
                    ));
                }
            }
            if crate::api::sessions::credential_for(&ctx.db, &me, l.p.workspace_id())
                .await?
                .is_none()
            {
                return Err(conflict(
                    "Connect your Claude subscription first (Settings → Claude): the autopilot runs on it.",
                ));
            }
            ctx.verified(Sensitive::PutOnAutopilot)?;
            let check_in = check_in
                .or(before.as_ref().map(AutopilotRow::check_in))
                .unwrap_or(ap::DEFAULT_CHECK_IN);
            let crew = crew
                .or(before.as_ref().map(AutopilotRow::crew_max))
                .unwrap_or(ap::DEFAULT_CREW);
            let handoff =
                handoff.unwrap_or_else(|| before.as_ref().and_then(AutopilotRow::handoff_at));
            // Theirs to choose, who own it from now on: what its owner
            // before them chose isn't.
            let keep_owner = body.keep_owner.unwrap_or_else(|| {
                before
                    .as_ref()
                    .is_some_and(|b| b.keep_owner && b.owner_id.as_deref() == Some(me.id.as_str()))
            });
            let written = q(
                &ctx.db,
                "INSERT INTO autopilots (project_id, workspace_id, scope, state, owner_id, keep_owner, direction, direction_by, \
                 direction_at, direction_new, powers, check_in_minutes, crew_max, model, effort, handoff_at, wake_at, wake_reasons, \
                 failures, created_by, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, 'on', ?4, ?12, ?5, ?4, ?6, 0, ?7, ?8, ?9, ?10, ?11, ?13, ?6, 'started', 0, ?4, ?6, ?6) \
                 ON CONFLICT (project_id) DO UPDATE SET workspace_id = excluded.workspace_id, scope = excluded.scope, \
                 state = 'on', paused_reason = NULL, paused_by = NULL, paused_at = NULL, pauser = NULL, owner_id = excluded.owner_id, \
                 keep_owner = excluded.keep_owner, \
                 direction = excluded.direction, direction_by = CASE WHEN autopilots.direction = excluded.direction \
                   THEN autopilots.direction_by ELSE excluded.direction_by END, \
                 direction_at = CASE WHEN autopilots.direction = excluded.direction THEN autopilots.direction_at \
                   ELSE excluded.direction_at END, direction_new = 0, \
                 powers = excluded.powers, check_in_minutes = excluded.check_in_minutes, crew_max = excluded.crew_max, \
                 model = excluded.model, effort = excluded.effort, handoff_at = excluded.handoff_at, session_id = NULL, \
                 wake_at = excluded.wake_at, \
                 wake_reasons = 'started', asked_wake_at = NULL, failures = 0, updated_at = excluded.updated_at",
                &[
                    s(&l.p.row.id),
                    s(l.p.workspace_id()),
                    s(scope.as_str()),
                    s(&me.id),
                    s(&direction),
                    n(ctx.now),
                    s(&ap::store_powers(&powers)),
                    n(i64::from(check_in)),
                    n(i64::from(crew)),
                    // Given, the one asked for (`default`: the project's);
                    // else the one it had.
                    os(match &model {
                        Some(m) => m.as_deref(),
                        None => before.as_ref().and_then(|b| b.model.as_deref()),
                    }),
                    os(match &effort {
                        Some(e) => e.as_deref(),
                        None => before.as_ref().and_then(|b| b.effort.as_deref()),
                    }),
                    crate::db::b(keep_owner),
                    on(handoff.map(i64::from)),
                ],
            )?
            .run()
            .await;
            if let Err(e) = written {
                // Another project of the workspace was put on autopilot as a
                // whole meanwhile, which autopilots_one_per_workspace keeps
                // to one: asked again, as D1's errors don't say which.
                if scope == AutopilotScope::Workspace
                    && engine::of_workspace(&ctx.db, l.p.workspace_id())
                        .await?
                        .is_some_and(|other| other.project_id != l.p.row.id)
                {
                    return Err(conflict(
                        "This workspace has an autopilot already, which works in all its projects: take it off first.",
                    ));
                }
                return Err(e);
            }
            let again = if before.is_some() { " again" } else { "" };
            engine::log(
                &ctx.db,
                &l.p.row.id,
                Entry::new(
                    AutopilotEntryKind::State,
                    match scope {
                        AutopilotScope::Project => {
                            format!("{} put the project on autopilot{again}", ap::WHO)
                        }
                        AutopilotScope::Workspace => {
                            format!("{} put the workspace on autopilot{again}", ap::WHO)
                        }
                    },
                )
                .by(&me.id),
                ctx.now,
            )
            .await;
            ctx.audit_in(
                Some(l.p.workspace_id()),
                "autopilot.on",
                Some(&l.p.row.id),
                Some(serde_json::json!({
                    "scope": scope.as_str(),
                    "powers": ap::store_powers(&powers),
                    "check_in_minutes": check_in,
                    "crew_max": crew,
                    "handoff_at": handoff,
                    "keep_owner": keep_owner,
                })),
            );
            crate::schedules::wake(&ctx.env).await;
        }
        Some(row) => {
            if !can(ctx, &l.p, Some(&row)).await?.steer {
                return Err(forbidden(
                    "Only the workspace's admins change the workspace's autopilot, which works in all its projects.",
                ));
            }
            if body.scope.is_some_and(|sc| sc != row.scope()) {
                return Err(conflict(
                    "An autopilot keeps its scope while it's on. A project's autopilot can be put on again for the whole workspace once taken off; a workspace's stays the workspace's.",
                ));
            }
            let powers = body
                .powers
                .as_ref()
                .map(|p| ap::powers(row.scope(), p))
                .transpose()
                .map_err(AppError)?;
            // What spends its owner's subscription, changed by someone else,
            // runs it on theirs from now on, unless its owner keeps it:
            // managing people's sessions too wakes it for each of theirs.
            let manages = |p: &[AutopilotPower]| p.contains(&AutopilotPower::Others);
            let costs = check_in.is_some_and(|c| c != row.check_in())
                || powers
                    .as_ref()
                    .is_some_and(|p| manages(p) && !manages(&row.powers()))
                || crew.is_some_and(|c| c != row.crew_max())
                || model
                    .as_ref()
                    .is_some_and(|m| m.as_deref() != row.model.as_deref())
                || effort
                    .as_ref()
                    .is_some_and(|e| e.as_deref() != row.effort.as_deref())
                || handoff.is_some_and(|h| h != row.handoff_at());
            let mine = row.owner_id.as_deref() == Some(me.id.as_str());
            let take_over = takes_over(ctx, &l.p, &row, mine, body.take_over, costs).await?;
            // Whether it stays on its owner's subscription is theirs to
            // choose: the new owner's, once someone takes it over, who
            // starts without it unless they ask.
            let keep_owner = if take_over {
                body.keep_owner.unwrap_or(false)
            } else if mine {
                body.keep_owner.unwrap_or(row.keep_owner)
            } else if body.keep_owner.is_some_and(|k| k != row.keep_owner) {
                return Err(forbidden(
                    "Only the autopilot's owner chooses whether the autopilot stays on their subscription when others change it: take the autopilot over to choose for yours.",
                ));
            } else {
                row.keep_owner
            };
            if take_over {
                if crate::api::sessions::credential_for(&ctx.db, &me, l.p.workspace_id())
                    .await?
                    .is_none()
                {
                    return Err(conflict(
                        "Connect your Claude subscription first (Settings → Claude): from now on the autopilot runs on it.",
                    ));
                }
                ctx.verified(Sensitive::PutOnAutopilot)?;
            }
            // Keeping it lets others spend its owner's plan: theirs to
            // confirm, as putting it on is. What the log says of it: a new
            // owner's choice to keep it, or the owner's change.
            let keeps = if take_over {
                keep_owner.then_some(true)
            } else {
                (keep_owner != row.keep_owner).then_some(keep_owner)
            };
            if keeps == Some(true) {
                ctx.verified(Sensitive::KeepAutopilot)?;
            }
            let new_direction = direction.filter(|d| *d != row.direction);
            // Only while whose it is, and whether they keep it, are as read:
            // what was decided from them (taking it over or not, keeping it)
            // holds then, and nothing writes back what changed meanwhile.
            let written = q(
                &ctx.db,
                "UPDATE autopilots SET direction = COALESCE(?1, direction), \
                 direction_by = CASE WHEN ?1 IS NULL THEN direction_by ELSE ?2 END, \
                 direction_at = CASE WHEN ?1 IS NULL THEN direction_at ELSE ?3 END, \
                 direction_new = CASE WHEN ?1 IS NULL THEN direction_new ELSE 1 END, \
                 powers = COALESCE(?4, powers), check_in_minutes = COALESCE(?5, check_in_minutes), \
                 crew_max = COALESCE(?6, crew_max), \
                 model = CASE WHEN ?7 THEN ?8 ELSE model END, effort = CASE WHEN ?9 THEN ?10 ELSE effort END, \
                 owner_id = CASE WHEN ?11 THEN ?2 ELSE owner_id END, keep_owner = ?13, \
                 handoff_at = CASE WHEN ?16 THEN ?17 ELSE handoff_at END, updated_at = ?3 \
                 WHERE project_id = ?12 AND owner_id IS ?14 AND keep_owner = ?15",
                &[
                    os(new_direction.as_deref()),
                    s(&me.id),
                    n(ctx.now),
                    os(powers.as_ref().map(|p| ap::store_powers(p)).as_deref()),
                    on(check_in.map(i64::from)),
                    on(crew.map(i64::from)),
                    crate::db::b(model.is_some()),
                    os(model.clone().flatten().as_deref()),
                    crate::db::b(effort.is_some()),
                    os(effort.clone().flatten().as_deref()),
                    crate::db::b(take_over),
                    s(&row.project_id),
                    crate::db::b(keep_owner),
                    os(row.owner_id.as_deref()),
                    crate::db::b(row.keep_owner),
                    crate::db::b(handoff.is_some()),
                    on(handoff.flatten().map(i64::from)),
                ],
            )?
            .run()
            .await?;
            if written == 0 {
                return Err(conflict(MOVED_ON));
            }
            // Room for more of its sessions at once: the messages it holds
            // for room may go now.
            if crew.is_some_and(|c| c > row.crew_max())
                && let Err(e) = engine::release(&ctx.env, &ctx.db, &row.project_id, ctx.now).await
            {
                worker::console_error!(
                    "autopilot {}: sending its held messages: {}",
                    row.project_id,
                    e.0.message
                );
            }
            // Its sessions run on the old owner's subscription: it wakes
            // now to move them to the new owner's, rather than wait there,
            // perhaps for a limit to reset.
            if take_over {
                engine::nudge(
                    &ctx.env,
                    &ctx.db,
                    &row.project_id,
                    AutopilotWakeReason::Moved,
                    ctx.now,
                )
                .await?;
            }
            if new_direction.is_some() {
                engine::log(
                    &ctx.db,
                    &row.project_id,
                    Entry::new(
                        AutopilotEntryKind::Direction,
                        format!("{} changed the autopilot's direction", ap::WHO),
                    )
                    .by(&me.id),
                    ctx.now,
                )
                .await;
                engine::nudge(
                    &ctx.env,
                    &ctx.db,
                    &row.project_id,
                    AutopilotWakeReason::Steered,
                    ctx.now + ap::PEOPLE_GATHER_MS,
                )
                .await?;
            }
            let changed: Vec<&str> = [
                (
                    powers.as_ref().is_some_and(|p| *p != row.powers()),
                    "permissions",
                ),
                (
                    check_in.is_some_and(|c| c != row.check_in()),
                    "the check-in",
                ),
                (
                    crew.is_some_and(|c| c != row.crew_max()),
                    "how many sessions run at once",
                ),
                (
                    model
                        .as_ref()
                        .is_some_and(|m| m.as_deref() != row.model.as_deref())
                        || effort
                            .as_ref()
                            .is_some_and(|e| e.as_deref() != row.effort.as_deref()),
                    "the model",
                ),
                (
                    handoff.is_some_and(|h| h != row.handoff_at()),
                    "when a fresh session takes over",
                ),
            ]
            .into_iter()
            .filter_map(|(yes, what)| yes.then_some(what))
            .collect();
            if !changed.is_empty() || take_over {
                let mut text = if changed.is_empty() {
                    format!("{} took over the autopilot", ap::WHO)
                } else {
                    format!("{} changed {} for the autopilot", ap::WHO, join(&changed))
                };
                if take_over && !changed.is_empty() {
                    text.push_str(", which runs on their subscription from now on");
                } else if !mine && !take_over && costs {
                    text.push_str(", which stays on the owner's subscription");
                }
                engine::log(
                    &ctx.db,
                    &row.project_id,
                    Entry::new(AutopilotEntryKind::State, text).by(&me.id),
                    ctx.now,
                )
                .await;
                ctx.audit_in(
                    Some(l.p.workspace_id()),
                    "autopilot.changed",
                    Some(&row.project_id),
                    Some(serde_json::json!({
                        "powers": powers.as_ref().map(|p| ap::store_powers(p)),
                        "check_in_minutes": check_in,
                        "crew_max": crew,
                        "handoff_at": handoff,
                        "taken_over": take_over,
                        "keep_owner": keep_owner,
                    })),
                );
            } else if keeps.is_some() {
                ctx.audit_in(
                    Some(l.p.workspace_id()),
                    "autopilot.changed",
                    Some(&row.project_id),
                    Some(serde_json::json!({ "keep_owner": keep_owner })),
                );
            }
            if let Some(keeps) = keeps {
                engine::log(
                    &ctx.db,
                    &row.project_id,
                    Entry::new(
                        AutopilotEntryKind::State,
                        if keeps {
                            format!(
                                "{} chose to keep the autopilot on their subscription when others change or resume it",
                                ap::WHO
                            )
                        } else {
                            format!(
                                "{} no longer keeps the autopilot on their subscription: others who change or resume it take it over",
                                ap::WHO
                            )
                        },
                    )
                    .by(&me.id),
                    ctx.now,
                )
                .await;
            }
        }
    }
    get(ctx, &l.p.row.id).await
}

/// Whether what the caller does to `row` runs it on their subscription
/// from now on (`ap::takes_over`): asking to; or changing how much it
/// works, or resuming it, unless its owner keeps it and can still run it.
async fn takes_over(
    ctx: &Ctx,
    p: &ProjectAccess,
    row: &AutopilotRow,
    mine: bool,
    asks: bool,
    costs: bool,
) -> AppResult<bool> {
    // Whether its owner can run it matters only where they keep it.
    let owner_runs = !mine
        && !asks
        && costs
        && row.keep_owner
        && engine::owner(&ctx.db, &p.row, row).await?.is_ok();
    Ok(ap::takes_over(ap::Change {
        by_owner: mine,
        asks,
        costs,
        kept: row.keep_owner,
        owner_runs,
    }))
}

fn join(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// `POST …/autopilot/off`: takes the project off autopilot. It keeps its
/// direction, notes, plan, files, log and asks; its own session stops, and
/// with `stop_sessions` those it started that still work.
pub async fn off(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: AutopilotOffRequest = if http::header(req, "Content-Type").is_some() {
        http::body(req).await?
    } else {
        AutopilotOffRequest::default()
    };
    let l = load(ctx, id).await?;
    let row = require(l.row.clone())?;
    require_steer(&l)?;
    let me = ctx.user()?.clone();
    q(
        &ctx.db,
        "UPDATE autopilots SET state = 'off', paused_reason = NULL, paused_by = ?, paused_at = ?, pauser = NULL, wake_at = NULL, \
         wake_reasons = '', asked_wake_at = NULL, updated_at = ? WHERE project_id = ?",
        &[s(&me.id), n(ctx.now), n(ctx.now), s(&row.project_id)],
    )?
    .run()
    .await?;
    // What it held for room would go out once it's put on again, long
    // after it meant it.
    engine::drop_all_held(&ctx.env, &ctx.db, &row.project_id).await?;
    let stopped = stop_sessions(ctx, &row, body.stop_sessions).await?;
    engine::log(
        &ctx.db,
        &row.project_id,
        Entry::new(
            AutopilotEntryKind::State,
            match stopped {
                0 => format!(
                    "{} took the {} off autopilot",
                    ap::WHO,
                    row.scope().as_str()
                ),
                n => format!(
                    "{} took the {} off autopilot, and stopped {n} of the autopilot's sessions",
                    ap::WHO,
                    row.scope().as_str()
                ),
            },
        )
        .by(&me.id),
        ctx.now,
    )
    .await;
    ctx.audit_in(
        Some(l.p.workspace_id()),
        "autopilot.off",
        Some(&row.project_id),
        Some(serde_json::json!({ "stopped_sessions": stopped })),
    );
    http::ok(&serde_json::json!({ "ok": true }))
}

/// Stops the autopilot's own session, and with `crew` the sessions it
/// started that still work: how many of those.
async fn stop_sessions(ctx: &Ctx, row: &AutopilotRow, crew: bool) -> AppResult<usize> {
    #[derive(Deserialize)]
    struct Id {
        id: String,
    }
    let mut ids: Vec<String> = Vec::new();
    if let Some(own) = row
        .session_id
        .clone()
        .filter(|_| row.session_status().is_some_and(|st| !st.is_terminal()))
    {
        ids.push(own);
    }
    let mut stopped = 0;
    if crew {
        let rows: Vec<Id> = q(
            &ctx.db,
            "SELECT id FROM sessions WHERE autopilot_id = ? AND autopilot_role = 'crew' \
             AND status IN ('queued','provisioning','preparing','running','idle','paused')",
            &[s(&row.project_id)],
        )?
        .all()
        .await?;
        stopped = rows.len();
        ids.extend(rows.into_iter().map(|r| r.id));
    }
    let fleet = crate::internal::fleet_stub(&ctx.env)?;
    for id in ids {
        let sent: AppResult<serde_json::Value> = crate::internal::post(
            &fleet,
            "/stop",
            &crate::internal::Stop {
                session_id: SessionId(id.clone()),
                reason: fctl_proto::runner::StopReason::User,
                destroy: false,
            },
        )
        .await;
        if let Err(e) = sent {
            worker::console_error!("stopping {id} for its autopilot: {}", e.0.message);
        }
    }
    Ok(stopped)
}

/// `POST …/autopilot/pause`: by a person, whose pause stops its own
/// session too, or by the autopilot itself once its direction is done.
pub async fn pause(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: PauseAutopilotRequest = if http::header(req, "Content-Type").is_some() {
        http::body(req).await?
    } else {
        PauseAutopilotRequest::default()
    };
    let l = load(ctx, id).await?;
    let row = require(l.row.clone())?;
    let reason = ap::reason(body.reason.as_deref()).map_err(AppError)?;
    if ctx.autopilot().is_some() {
        require_pilot(ctx, &l)?;
        engine::pause(
            &ctx.db,
            &row.project_id,
            reason.as_deref(),
            engine::PausedBy::Itself,
            ctx.now,
        )
        .await?;
        engine::log(
            &ctx.db,
            &row.project_id,
            Entry::new(
                AutopilotEntryKind::State,
                match &reason {
                    Some(why) => format!("The autopilot paused itself: {why}"),
                    None => "The autopilot paused itself".to_owned(),
                },
            ),
            ctx.now,
        )
        .await;
        return http::ok(&serde_json::json!({ "ok": true }));
    }
    require_steer(&l)?;
    if row.state() != AutopilotState::On {
        return get(ctx, id).await;
    }
    let me = ctx.user()?.clone();
    engine::pause(
        &ctx.db,
        &row.project_id,
        reason.as_deref(),
        engine::PausedBy::Person(&me.id),
        ctx.now,
    )
    .await?;
    stop_sessions(ctx, &row, false).await?;
    engine::log(
        &ctx.db,
        &row.project_id,
        Entry::new(
            AutopilotEntryKind::State,
            match &reason {
                Some(why) => format!("{} paused the autopilot: {why}", ap::WHO),
                None => format!("{} paused the autopilot", ap::WHO),
            },
        )
        .by(&me.id),
        ctx.now,
    )
    .await;
    ctx.audit_in(
        Some(l.p.workspace_id()),
        "autopilot.paused",
        Some(&row.project_id),
        None,
    );
    get(ctx, id).await
}

/// `POST …/autopilot/resume`: it wakes at once, on the resumer's
/// subscription from now on when it ran on someone else's.
pub async fn resume(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    if let Some(r) = resuming(ctx, id).await?
        && let Err(why) = resumed(ctx, &r, With::Nothing).await?
    {
        return Err(conflict(why.message()));
    }
    get(ctx, id).await
}

/// Why a resume [`resuming`] checked didn't happen: what changed meanwhile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotResumed {
    /// Someone resumed it, or took it off autopilot.
    NotPaused,
    /// Whose subscription it runs on changed.
    MovedOn,
}

impl NotResumed {
    pub fn message(self) -> &'static str {
        match self {
            Self::NotPaused => {
                "The autopilot isn't paused any more: someone resumed it, or took it off, meanwhile."
            }
            Self::MovedOn => MOVED_ON,
        }
    }
}

/// A resume of a paused autopilot that its checks let through
/// ([`resuming`]), for [`resumed`] to make.
pub struct Resuming {
    p: ProjectAccess,
    row: AutopilotRow,
    me: UserRow,
    mine: bool,
    /// It runs on the resumer's subscription from now on.
    take_over: bool,
}

impl Resuming {
    /// The Claude connection it runs on once resumed, and as whom it acts:
    /// the resumer's when they take it over, else its owner's; or why it
    /// can't run, which pauses it again at its next wake.
    pub async fn runs_on(&self, ctx: &Ctx) -> AppResult<Result<engine::Owner, String>> {
        if !self.take_over {
            return engine::owner(&ctx.db, &self.p.row, &self.row).await;
        }
        Ok(
            crate::api::sessions::credential_for(&ctx.db, &self.me, self.p.workspace_id())
                .await?
                .map(|credential| engine::Owner {
                    user: self.me.clone(),
                    credential,
                })
                .ok_or_else(|| TAKE_OVER_CONNECT.to_owned()),
        )
    }
}

/// Why someone who takes the autopilot over as they resume it can't.
const TAKE_OVER_CONNECT: &str = "Connect your Claude subscription first (Settings → Claude): from now on the autopilot runs on it.";

/// Checks that the caller may resume the autopilot of project `id` now,
/// and whether that takes it over: `None` when it is on already.
pub async fn resuming(ctx: &Ctx, id: &str) -> AppResult<Option<Resuming>> {
    let l = load(ctx, id).await?;
    let row = require(l.row.clone())?;
    require_steer(&l)?;
    if row.state() == AutopilotState::On {
        return Ok(None);
    }
    if !engine::workspace_allows(&ctx.db, l.p.workspace_id()).await? {
        return Err(forbidden(
            "This workspace's admins turned autopilots off: they turn them on in its settings.",
        ));
    }
    let me = ctx.user()?.clone();
    let mine = row.owner_id.as_deref() == Some(me.id.as_str());
    let take_over = takes_over(ctx, &l.p, &row, mine, false, true).await?;
    if take_over {
        if crate::api::sessions::credential_for(&ctx.db, &me, l.p.workspace_id())
            .await?
            .is_none()
        {
            return Err(conflict(TAKE_OVER_CONNECT));
        }
        ctx.verified(Sensitive::PutOnAutopilot)?;
    }
    Ok(Some(Resuming {
        p: l.p,
        row,
        me,
        mine,
        take_over,
    }))
}

/// What resumed the autopilot, besides the resume: what went to it first,
/// which its log and audit say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum With {
    /// A resume alone.
    Nothing,
    /// A person's message to its own session
    /// (`SendMessageRequest::wake_autopilot`).
    Message,
    /// A person's answer to what it asked, or their no
    /// (`AnswerAutopilotAskRequest::wake_autopilot`).
    Answer,
}

/// Resumes the autopilot [`resuming`] checked: it wakes at once, after
/// what `with` says went to it first. Not when it changed meanwhile, and
/// why.
pub async fn resumed(ctx: &Ctx, r: &Resuming, with: With) -> AppResult<Result<(), NotResumed>> {
    let Resuming {
        p,
        row,
        me,
        mine,
        take_over,
    } = r;
    let take_over = *take_over;
    // Only one still paused: one taken off meanwhile stays off. Taken
    // over, it's no longer kept: its new owner chooses that for theirs.
    let resumed = q(
        &ctx.db,
        "UPDATE autopilots SET state = 'on', paused_reason = NULL, paused_by = NULL, paused_at = NULL, pauser = NULL, failures = 0, \
         wake_at = ?1, wake_reasons = 'resumed', asked_wake_at = NULL, owner_id = CASE WHEN ?2 THEN ?3 ELSE owner_id END, \
         keep_owner = CASE WHEN ?2 THEN 0 ELSE keep_owner END, updated_at = ?1 \
         WHERE project_id = ?4 AND state = 'paused' AND owner_id IS ?5 AND keep_owner = ?6",
        &[
            n(ctx.now),
            crate::db::b(take_over),
            s(&me.id),
            s(&row.project_id),
            os(row.owner_id.as_deref()),
            crate::db::b(row.keep_owner),
        ],
    )?
    .run()
    .await?;
    if resumed == 0 {
        let now = engine::row(&ctx.db, &row.project_id).await?;
        return Ok(Err(
            if now.is_some_and(|n| n.state() == AutopilotState::Paused) {
                NotResumed::MovedOn
            } else {
                NotResumed::NotPaused
            },
        ));
    }
    let (message, answer) = (with == With::Message, with == With::Answer);
    let with = match with {
        With::Nothing => "",
        With::Message => " with a message to the session",
        With::Answer => " with their answer",
    };
    engine::log(
        &ctx.db,
        &row.project_id,
        Entry::new(
            AutopilotEntryKind::State,
            if take_over {
                format!(
                    "{} resumed the autopilot{with}, on their subscription from now on",
                    ap::WHO
                )
            } else if !mine {
                format!(
                    "{} resumed the autopilot{with}, on the owner's subscription",
                    ap::WHO
                )
            } else {
                format!("{} resumed the autopilot{with}", ap::WHO)
            },
        )
        .by(&me.id),
        ctx.now,
    )
    .await;
    ctx.audit_in(
        Some(p.workspace_id()),
        "autopilot.resumed",
        Some(&row.project_id),
        Some(serde_json::json!({ "taken_over": take_over, "message": message, "answer": answer })),
    );
    crate::schedules::wake(&ctx.env).await;
    Ok(Ok(()))
}

/// `POST …/autopilot/wake`: a person wakes it now, with `fresh` in a fresh
/// session of its own, which takes over from the one it works in once that
/// one's turn ends; its own session says when it wakes next unless
/// something wakes it sooner.
pub async fn wake(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: WakeAutopilotRequest = if http::header(req, "Content-Type").is_some() {
        http::body(req).await?
    } else {
        WakeAutopilotRequest::default()
    };
    let l = load(ctx, id).await?;
    let row = require(l.row.clone())?;
    if row.state() != AutopilotState::On {
        return Err(conflict("The autopilot is paused: resume it to wake it."));
    }
    let fresh = body.fresh == Some(true);
    if ctx.autopilot().is_some() {
        require_pilot(ctx, &l)?;
        if fresh {
            return Err(validation(
                "fresh",
                "People ask for a fresh session of yours; fctl starts one after 12 hours, or past the context size they chose.",
            ));
        }
        let at = ap::asked_wake(ctx.now, body.in_minutes, body.at).map_err(AppError)?;
        q(
            &ctx.db,
            "UPDATE autopilots SET asked_wake_at = ?1, wake_at = CASE WHEN wake_reasons != '' AND wake_at < ?1 \
             THEN wake_at ELSE ?1 END WHERE project_id = ?2 AND state = 'on'",
            &[n(at), s(&row.project_id)],
        )?
        .run()
        .await?;
        crate::schedules::wake(&ctx.env).await;
        return http::ok(&serde_json::json!({ "wake_at": at }));
    }
    require_steer(&l)?;
    if fresh {
        let me = ctx.user()?.clone();
        // Who asked, as the wake itself says only that someone did.
        engine::log(
            &ctx.db,
            &row.project_id,
            Entry::new(
                AutopilotEntryKind::State,
                format!("{} asked for a fresh session to take over", ap::WHO),
            )
            .by(&me.id),
            ctx.now,
        )
        .await;
    }
    engine::nudge(
        &ctx.env,
        &ctx.db,
        &row.project_id,
        if fresh {
            AutopilotWakeReason::Fresh
        } else {
            AutopilotWakeReason::Woken
        },
        ctx.now,
    )
    .await?;
    get(ctx, id).await
}

// ───────────────────────────── what it writes ─────────────────────────────

/// `POST …/autopilot/log`: what the autopilot did, decided or plans.
pub async fn write_log(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: AutopilotLogRequest = http::body(req).await?;
    let l = load(ctx, id).await?;
    require_pilot(ctx, &l)?;
    let text = ap::log_text(&body.text).map_err(AppError)?;
    let from = ctx.autopilot().map(|a| a.session_id.clone());
    let mut entry = Entry::new(AutopilotEntryKind::Note, text.clone());
    entry.from = from.as_deref();
    engine::log(&ctx.db, &l.p.row.id, entry, ctx.now).await;
    http::created(&serde_json::json!({ "ok": true, "text": text }))
}

/// `PUT …/autopilot/plan`: its plan, whole.
pub async fn plan(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: AutopilotPlanRequest = http::body(req).await?;
    let l = load(ctx, id).await?;
    require_pilot(ctx, &l)?;
    let plan = ap::plan(&body.plan).map_err(AppError)?;
    q(
        &ctx.db,
        "UPDATE autopilots SET plan = ?, plan_at = ?, updated_at = ? WHERE project_id = ?",
        &[
            os(plan.as_deref()),
            on(plan.as_ref().map(|_| ctx.now)),
            n(ctx.now),
            s(&l.p.row.id),
        ],
    )?
    .run()
    .await?;
    let from = ctx.autopilot().map(|a| a.session_id.clone());
    let mut entry = Entry::new(
        AutopilotEntryKind::Plan,
        if plan.is_some() {
            "Updated the plan"
        } else {
            "Cleared the plan"
        },
    );
    entry.from = from.as_deref();
    engine::log(&ctx.db, &l.p.row.id, entry, ctx.now).await;
    http::ok(&serde_json::json!({ "ok": true }))
}

// ───────────────────────────── its files ─────────────────────────────

/// `GET …/autopilot/files`: the files it keeps across its sessions, by
/// name, without what they hold, each with whether its plan names it. Its
/// own session reads them, as do those who see what it does; one that is
/// off keeps them too.
pub async fn files(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    let l = load(ctx, id).await?;
    require_read(&l)?;
    let row = l.row.ok_or_else(|| not_found("Autopilot"))?;
    let plan = row.plan.as_deref().unwrap_or_default();
    let files: Vec<AutopilotFile> = engine::files(&ctx.db, &row.project_id)
        .await?
        .into_iter()
        .map(|f| AutopilotFile {
            in_plan: Some(ap::plan_names(plan, &f.name)),
            ..f.file()
        })
        .collect();
    http::ok(&AutopilotFiles {
        bytes: files.iter().map(|f| f.size).sum(),
        files,
        max_bytes: ap::MAX_FILES_BYTES,
        max_file_bytes: ap::MAX_FILE_BYTES,
        max_files: ap::MAX_FILES,
    })
}

/// `GET …/autopilot/files/{name}`: one of its files, with what it holds.
pub async fn file(ctx: &mut Ctx, id: &str, name: &str) -> AppResult<Response> {
    let l = load(ctx, id).await?;
    require_read(&l)?;
    let row = l.row.ok_or_else(|| not_found("Autopilot"))?;
    let file = engine::file(&ctx.db, &row.project_id, &http::decode(name))
        .await?
        .ok_or_else(|| not_found("File"))?;
    http::ok(&file.file())
}

/// `PUT …/autopilot/files/{name}`: its own session writes one of its files
/// whole, a new one or in place of the one of that name.
pub async fn put_file(
    ctx: &mut Ctx,
    req: &mut Request,
    id: &str,
    name: &str,
) -> AppResult<Response> {
    let body: PutAutopilotFileRequest = http::body(req).await?;
    let l = load(ctx, id).await?;
    require_pilot(ctx, &l)?;
    let row = require(l.row.clone())?;
    let name = ap::file_name(&http::decode(name)).map_err(AppError)?;
    ap::file_content(&body.content).map_err(AppError)?;
    let from = ctx.autopilot().map(|a| a.session_id.clone());
    let put = engine::put_file(
        &ctx.db,
        &row.project_id,
        &name,
        &body.content,
        from.as_deref(),
        ctx.now,
    )
    .await?;
    // A new file gets a line in its log; rewriting one, which a script may
    // do often, shows on the tab as when it was written.
    if put == engine::Put::New {
        let mut entry = Entry::new(
            AutopilotEntryKind::File,
            format!("Added `{name}` to the autopilot's files"),
        );
        entry.from = from.as_deref();
        engine::log(&ctx.db, &row.project_id, entry, ctx.now).await;
    }
    let file = engine::file(&ctx.db, &row.project_id, &name)
        .await?
        .ok_or_else(|| not_found("File"))?;
    let file = AutopilotFile {
        content: None,
        ..file.file()
    };
    match put {
        engine::Put::New => http::created(&file),
        engine::Put::Replaced => http::ok(&file),
    }
}

/// `DELETE …/autopilot/files/{name}`: its own session removes one of its
/// files.
pub async fn remove_file(ctx: &mut Ctx, id: &str, name: &str) -> AppResult<Response> {
    let l = load(ctx, id).await?;
    require_pilot(ctx, &l)?;
    let row = require(l.row.clone())?;
    let name = http::decode(name);
    if !engine::remove_file(&ctx.db, &row.project_id, &name).await? {
        return Err(not_found("File"));
    }
    let from = ctx.autopilot().map(|a| a.session_id.clone());
    let mut entry = Entry::new(
        AutopilotEntryKind::File,
        format!("Removed `{name}` from the autopilot's files"),
    );
    entry.from = from.as_deref();
    engine::log(&ctx.db, &row.project_id, entry, ctx.now).await;
    http::ok(&serde_json::json!({ "ok": true }))
}

/// `POST …/autopilot/asks`: the autopilot asks people a question, or for a
/// secret, and goes on meanwhile.
pub async fn ask(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: CreateAutopilotAskRequest = http::body(req).await?;
    let l = load(ctx, id).await?;
    require_pilot(ctx, &l)?;
    let row = require(l.row.clone())?;
    let detail = ap::detail(body.detail.as_deref()).map_err(AppError)?;
    let (kind, text, options, secret) = match body.secret.as_deref() {
        Some(name) => {
            let name = fctl_domain::validate::env_name("secret", name)?;
            let text = fctl_domain::validate::question(&body.text, &[])?
                .map(|(t, _)| t)
                .ok_or_else(|| validation("text", "Say what the secret is for"))?;
            // The project it goes into: one the autopilot reaches.
            let target = match body.project.as_deref() {
                Some(p) => access::project(ctx, p).await?,
                None => access::project(ctx, &row.project_id).await?,
            };
            (
                "secret",
                text,
                Vec::new(),
                Some((name, target.row.id.clone())),
            )
        }
        None => {
            let (text, options) = fctl_domain::validate::question(&body.text, &body.options)?
                .ok_or_else(|| validation("text", "Ask something"))?;
            ("question", text, options, None)
        }
    };
    // The session a question is about: one in its places that it sees.
    let about = match &body.about {
        Some(_) if secret.is_some() => {
            return Err(validation(
                "about",
                "A secret goes into a project's secrets, not to a session: ask for it without one.",
            ));
        }
        Some(id) => {
            let session = access::session(ctx, id.as_str()).await?;
            if !engine::askable(&ctx.db, &row, &session.row.id).await? {
                return Err(validation(
                    "about",
                    "Ask about a session in your projects: one you started, say, that needs files only people have.",
                ));
            }
            Some(session.row.id.clone())
        }
        None => None,
    };
    #[derive(Deserialize)]
    struct Count {
        #[serde(deserialize_with = "int", default)]
        n: i64,
    }
    let open: Option<Count> = q(
        &ctx.db,
        "SELECT COUNT(*) AS n FROM autopilot_asks WHERE project_id = ? AND status = 'open'",
        &[s(&row.project_id)],
    )?
    .first()
    .await?;
    if open.is_some_and(|c| c.n >= ap::MAX_OPEN_ASKS as i64) {
        return Err(conflict(&format!(
            "{} asks wait for people already: take one back (fctl autopilot withdraw) before you ask more.",
            ap::MAX_OPEN_ASKS
        )));
    }
    let ask_id = fctl_domain::ids::new_id("apa", ctx.now);
    let session = ctx.autopilot().map(|a| a.session_id.clone());
    q(
        &ctx.db,
        "INSERT INTO autopilot_asks (id, project_id, kind, text, detail, options, secret_name, secret_project_id, status, \
         session_id, about_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'open', ?, ?, ?)",
        &[
            s(&ask_id),
            s(&row.project_id),
            s(kind),
            s(&text),
            os(detail.as_deref()),
            os((!options.is_empty())
                .then(|| serde_json::to_string(&options).unwrap_or_default())
                .as_deref()),
            os(secret.as_ref().map(|(name, _)| name.as_str())),
            os(secret.as_ref().map(|(_, project)| project.as_str())),
            os(session.as_deref()),
            os(about.as_deref()),
            n(ctx.now),
        ],
    )?
    .run()
    .await?;
    let line = match &secret {
        Some((name, _)) => format!("Asked for the secret `{name}`: {text}"),
        None => format!("Asked: {text}"),
    };
    let mut entry = Entry::new(AutopilotEntryKind::Asked, line);
    entry.from = session.as_deref();
    engine::log(&ctx.db, &row.project_id, entry, ctx.now).await;
    let notified = match &secret {
        Some((name, _)) => format!("The autopilot needs the secret {name}: {text}"),
        None => fctl_domain::notify::question_detail(&text, &options),
    };
    engine::notify_ask(&ctx.env, &ctx.db, &row, &notified, ctx.now).await;
    let created: Option<engine::AskRow> = q(
        &ctx.db,
        &format!("{} WHERE k.id = ?", engine::ASK_SELECT),
        &[s(&ask_id)],
    )?
    .first()
    .await?;
    let created = created.ok_or_else(|| crate::error::internal("the new ask vanished"))?;
    http::created(&ask_of(ctx, &created).await?)
}

/// `DELETE …/autopilot/asks/{ask}`: the autopilot takes back what it
/// asked: it found out itself.
pub async fn withdraw(ctx: &mut Ctx, id: &str, ask: &str) -> AppResult<Response> {
    let l = load(ctx, id).await?;
    require_pilot(ctx, &l)?;
    let done = q(
        &ctx.db,
        "UPDATE autopilot_asks SET status = 'withdrawn', answered_at = ?, seen_at = ? WHERE id = ? AND project_id = ? \
         AND status = 'open'",
        &[n(ctx.now), n(ctx.now), s(ask), s(&l.p.row.id)],
    )?
    .run()
    .await?;
    if done == 0 {
        return Err(not_found("Open ask"));
    }
    let from = ctx.autopilot().map(|a| a.session_id.clone());
    let mut entry = Entry::new(
        AutopilotEntryKind::Asked,
        "Took back what the autopilot asked",
    );
    entry.from = from.as_deref();
    engine::log(&ctx.db, &l.p.row.id, entry, ctx.now).await;
    http::ok(&serde_json::json!({ "ok": true }))
}

/// `DELETE …/autopilot/held/{held}`: takes back a message fctl holds for
/// room under its limit, before it goes: the autopilot, or those who steer
/// it.
pub async fn take_back(ctx: &mut Ctx, id: &str, held: &str) -> AppResult<Response> {
    let l = load(ctx, id).await?;
    let row = require(l.row.clone())?;
    let by = if ctx.autopilot().is_some() {
        require_pilot(ctx, &l)?;
        None
    } else {
        require_steer(&l)?;
        Some(ctx.user()?.id.clone())
    };
    match engine::take_back(&ctx.env, &ctx.db, &row, held, by.as_deref(), ctx.now).await? {
        engine::Unheld::Taken => get(ctx, id).await,
        engine::Unheld::Gone => Err(not_found("Held message")),
        engine::Unheld::Going => Err(conflict(
            "It's going out to its session now: it can't be taken back any more.",
        )),
    }
}

// ───────────────────────────── what people say ─────────────────────────────

/// `POST …/autopilot/notes`: steers it. It hears at once.
pub async fn add_note(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: AddAutopilotNoteRequest = http::body(req).await?;
    let l = load(ctx, id).await?;
    let row = require(l.row.clone())?;
    require_steer(&l)?;
    let text = ap::note(&body.text).map_err(AppError)?;
    #[derive(Deserialize)]
    struct Count {
        #[serde(deserialize_with = "int", default)]
        n: i64,
    }
    let count: Option<Count> = q(
        &ctx.db,
        "SELECT COUNT(*) AS n FROM autopilot_notes WHERE project_id = ?",
        &[s(&row.project_id)],
    )?
    .first()
    .await?;
    if count.is_some_and(|c| c.n >= ap::MAX_NOTES as i64) {
        return Err(conflict(&format!(
            "The autopilot keeps {} notes at most: remove those it no longer needs first.",
            ap::MAX_NOTES
        )));
    }
    let me = ctx.user()?.clone();
    let note_id = fctl_domain::ids::new_id("apn", ctx.now);
    q(
        &ctx.db,
        "INSERT INTO autopilot_notes (id, project_id, text, author_id, created_at) VALUES (?, ?, ?, ?, ?)",
        &[s(&note_id), s(&row.project_id), s(&text), s(&me.id), n(ctx.now)],
    )?
    .run()
    .await?;
    engine::log(
        &ctx.db,
        &row.project_id,
        Entry::new(AutopilotEntryKind::Direction, text).by(&me.id),
        ctx.now,
    )
    .await;
    if row.state() == AutopilotState::On {
        engine::nudge(
            &ctx.env,
            &ctx.db,
            &row.project_id,
            AutopilotWakeReason::Steered,
            ctx.now + ap::PEOPLE_GATHER_MS,
        )
        .await?;
    }
    get(ctx, id).await
}

/// `DELETE …/autopilot/notes/{note}`: it no longer needs it.
pub async fn remove_note(ctx: &mut Ctx, id: &str, note: &str) -> AppResult<Response> {
    let l = load(ctx, id).await?;
    let row = require(l.row.clone())?;
    require_steer(&l)?;
    let gone = q(
        &ctx.db,
        "DELETE FROM autopilot_notes WHERE id = ? AND project_id = ?",
        &[s(note), s(&row.project_id)],
    )?
    .run()
    .await?;
    if gone == 0 {
        return Err(not_found("Note"));
    }
    get(ctx, id).await
}

/// `POST …/autopilot/asks/{ask}/answer`: answers a question, or gives the
/// secret it asked for, which goes into the project's secrets: the
/// autopilot hears only that it's set. Files attached to the answer go to
/// the session the question is about, in a message from the caller with
/// the answer as its text, before the answer is theirs: when they can't,
/// the ask stays open. For a question about no session, the autopilot's
/// own session that asked keeps them, without a message: it hears of them
/// with the answer, and downloads them from there. While it's paused, it
/// hears the answer once resumed, or at once with `wake_autopilot`, which
/// resumes it ([`waking`]).
pub async fn answer(ctx: &mut Ctx, req: &mut Request, id: &str, ask: &str) -> AppResult<Response> {
    let body: AnswerAutopilotAskRequest = http::body(req).await?;
    let l = load(ctx, id).await?;
    let row = require(l.row.clone())?;
    require_steer(&l)?;
    let found: Option<engine::AskRow> = q(
        &ctx.db,
        &format!("{} WHERE k.id = ? AND k.project_id = ?", engine::ASK_SELECT),
        &[s(ask), s(&row.project_id)],
    )?
    .first()
    .await?;
    let found = found.ok_or_else(|| not_found("Ask"))?;
    if found.status() != AutopilotAskStatus::Open {
        return Err(conflict(
            "Someone answered it already, or it was taken back.",
        ));
    }
    let me = ctx.user()?.clone();
    let files = fctl_domain::validate::attachment_ids(&body.attachments)?;
    let waking = waking(ctx, id, &row, body.wake_autopilot).await?;
    // A secret, and where it goes; else the answer.
    let (answer, secret) = match (found.kind(), &found.secret_name, &found.secret_project_id) {
        (AutopilotAskKind::Secret, Some(name), Some(project)) => {
            if !files.is_empty() {
                return Err(validation(
                    "attachments",
                    "A secret takes no files: type it in.",
                ));
            }
            let value = body
                .secret
                .as_deref()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| validation("secret", "Type in the secret"))?;
            // Those who may set the project's secrets give them.
            let target = access::project(ctx, project).await?;
            target.require_maintainer()?;
            (None, Some((target, name.clone(), value.to_owned())))
        }
        _ => {
            let text = body.answer.as_deref().map(str::trim).unwrap_or_default();
            if text.is_empty() && files.is_empty() {
                return Err(validation("answer", "Write an answer, or pick one"));
            }
            let answer = match text {
                "" => None,
                text => Some(fctl_domain::validate::text("answer", text, 4_000)?),
            };
            (answer, None)
        }
    };
    let sending = match files.is_empty() {
        true => None,
        false => Some(files_for(ctx, &found, answer.as_deref(), &files).await?),
    };
    // The files go first, so that an ask stays open unless they went: the
    // session may have taken the message even where delivering it failed
    // (in waking the session), which an ask opened again would hide. The
    // same answer sent again goes once. Those kept in its own session went
    // as they were claimed.
    if let Some(f) = sending.as_ref().filter(|f| f.message) {
        f.deliver(ctx, ask, &me).await?;
    }
    let sent = sending
        .as_ref()
        .map(|f| serde_json::to_string(&f.attachments))
        .transpose()?;
    // It's theirs to answer once they claim it: two people at once, or one
    // after it was taken back, are told so, and store nothing.
    let claim = q(
        &ctx.db,
        "UPDATE autopilot_asks SET status = 'answered', answer = ?, answered_by = ?, answered_at = ?, files = ? \
         WHERE id = ? AND status = 'open'",
        &[
            os(answer.as_deref()),
            s(&me.id),
            n(ctx.now),
            os(sent.as_deref()),
            s(ask),
        ],
    )?;
    let taken = || match &sending {
        Some(f) if f.message => conflict(&format!(
            "Someone answered it meanwhile, or it was taken back: your message went to {} all the same.",
            f.reference
        )),
        _ => conflict("Someone answered it already, or it was taken back."),
    };
    let line = match (secret, &answer, &sending) {
        // The secret goes in with the claim, in one transaction.
        (Some((target, name, value)), _, _) => {
            let stored =
                crate::api::projects::store_asked_secret(ctx, &target, &name, &value, ask, claim)
                    .await?
                    .ok_or_else(taken)?;
            format!("{} set the secret `{stored}` for it", ap::WHO)
        }
        (None, text, sending) => {
            if claim.run().await? == 0 {
                // Files it would have kept go back to being unsent uploads,
                // unless the answer that won keeps them.
                if let Some(f) = sending.as_ref().filter(|f| !f.message) {
                    f.give_back(ctx, ask).await;
                }
                return Err(taken());
            }
            match (text, sending) {
                (_, Some(f)) => {
                    let what = match f.attachments.len() {
                        1 => "a file".to_owned(),
                        n => format!("{n} files"),
                    };
                    // "sent shop#41 2 files"; to it, "sent it 2 files".
                    let to = if f.message {
                        f.reference.as_str()
                    } else {
                        "it"
                    };
                    match text {
                        Some(text) => format!(
                            "{} answered “{}”, and sent {to} {what}",
                            ap::WHO,
                            short(text),
                        ),
                        None => format!("{} sent {to} {what}", ap::WHO),
                    }
                }
                (text, None) => format!(
                    "{} answered “{}”",
                    ap::WHO,
                    short(text.as_deref().unwrap_or_default())
                ),
            }
        }
    };
    let about = sending.as_ref().map(|f| f.session.clone());
    let elsewhere = sending
        .as_ref()
        .filter(|f| f.project_id != row.project_id)
        .map(|f| f.project_id.clone());
    let mut entry = Entry::new(AutopilotEntryKind::Answered, line)
        .by(&me.id)
        .about(about.as_deref());
    entry.other_project = elsewhere.as_deref();
    engine::log(&ctx.db, &row.project_id, entry, ctx.now).await;
    heard(ctx, id, &row, waking).await
}

/// The resume an answer to an ask, or a no, asks for with
/// `wake_autopilot` while the autopilot is paused: checked before anything
/// goes, as `POST …/autopilot/resume` checks it, so that an answer it
/// refuses stays unsent. `None` when none was asked, or it is on already
/// and hears the answer as it is.
async fn waking(
    ctx: &Ctx,
    id: &str,
    row: &AutopilotRow,
    wake: Option<bool>,
) -> AppResult<Option<Resuming>> {
    if wake != Some(true) {
        return Ok(None);
    }
    if row.state() == AutopilotState::Off {
        return Err(conflict(
            "This project is off autopilot: answer without waking it, or put the project on autopilot again.",
        ));
    }
    let Some(r) = resuming(ctx, id).await? else {
        return Ok(None);
    };
    // One that couldn't run would pause again at its wake, the answer
    // unheard.
    r.runs_on(ctx).await?.map_err(|why| conflict(&why))?;
    Ok(Some(r))
}

/// After an answer or a no went: resumes the paused autopilot when
/// `waking`, then wakes it with what people answered while it's on, and
/// answers with it as it now stands. The answer went whatever happens
/// here: a failed resume is no refusal, which people would answer again
/// (they can't: it's closed), so the autopilot comes back paused, and
/// people resume it.
async fn heard(
    ctx: &mut Ctx,
    id: &str,
    row: &AutopilotRow,
    waking: Option<Resuming>,
) -> AppResult<Response> {
    let mut on = row.state() == AutopilotState::On;
    if let Some(r) = &waking {
        match resumed(ctx, r, With::Answer).await {
            Ok(Ok(())) => on = true,
            // Someone resumed it meanwhile, which the nudge finds on, or
            // took it off.
            Ok(Err(NotResumed::NotPaused)) => on = true,
            Ok(Err(why)) => worker::console_log!(
                "autopilot {}: not resumed with an answer: {}",
                row.project_id,
                why.message()
            ),
            Err(e) => worker::console_error!(
                "autopilot {}: resuming it with an answer: {}",
                row.project_id,
                e.0.message
            ),
        }
    }
    // Only one that is on moves: the resume woke it at once, and the
    // reason joins it.
    if on {
        engine::nudge(
            &ctx.env,
            &ctx.db,
            &row.project_id,
            AutopilotWakeReason::Answered,
            ctx.now + ap::PEOPLE_GATHER_MS,
        )
        .await?;
    }
    get(ctx, id).await
}

/// Files an answer sends to the session its question is about, or, for a
/// question about none, hands the autopilot's own session that asked.
struct Sending {
    session: String,
    project_id: String,
    /// `project#number`.
    reference: String,
    text: String,
    attachments: Vec<fctl_proto::event::Attachment>,
    /// They go in a message from the caller, to the session the question
    /// is about; else its own session keeps them, claimed for it, and the
    /// autopilot hears of them with the answer.
    message: bool,
}

impl Sending {
    /// Sends them, in a message from `me` with the answer as its text. The
    /// same answer to `ask` sent again within a day goes once, and wakes
    /// the session again where waking it failed; a changed one goes too.
    async fn deliver(&self, ctx: &Ctx, ask: &str, me: &crate::model::UserRow) -> AppResult<()> {
        crate::api::sessions::deliver_message(
            ctx,
            &self.session,
            self.text.clone(),
            me,
            crate::api::sessions::source_of(ctx),
            Some(ap::answer_key(
                &me.id,
                ask,
                &self.text,
                &self
                    .attachments
                    .iter()
                    .map(|a| a.id.as_str())
                    .collect::<Vec<_>>(),
            )),
            self.attachments.clone(),
        )
        .await?;
        Ok(())
    }

    /// Hands files its own session kept back as unsent uploads, as the
    /// answer to `ask` they came with didn't count, but for those the
    /// answer that did keeps: the same answer sent twice at once (a retry,
    /// two clients) claims the same files for the same session, and the
    /// one that lost mustn't take them from the other. Best effort, as
    /// they go a day later all the same; should the ask not read, none go
    /// back.
    async fn give_back(&self, ctx: &Ctx, ask: &str) {
        #[derive(Deserialize)]
        struct Kept {
            files: Option<String>,
        }
        let kept: Option<Kept> = match q(
            &ctx.db,
            "SELECT files FROM autopilot_asks WHERE id = ?",
            &[s(ask)],
        ) {
            Ok(query) => query.first().await.unwrap_or(None),
            Err(_) => None,
        };
        let Some(kept) = kept else {
            return;
        };
        let theirs: Vec<fctl_proto::event::Attachment> = kept
            .files
            .as_deref()
            .and_then(|f| serde_json::from_str(f).ok())
            .unwrap_or_default();
        let ids: Vec<fctl_proto::AttachmentId> = self
            .attachments
            .iter()
            .filter(|a| !theirs.iter().any(|t| t.id == a.id))
            .map(|a| a.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        if let Err(e) = crate::internal::unclaim_files(
            &ctx.env,
            &self.project_id,
            &SessionId(self.session.clone()),
            &ids,
        )
        .await
        {
            worker::console_error!(
                "giving back the files of an answer in {}: {}",
                self.reference,
                e.0.message
            );
        }
    }
}

/// The files `files` the caller attached to their answer to `ask`: for the
/// session it is about, which they must be able to message, claimed for it,
/// with the message's text; for a question about none, claimed for the
/// autopilot's own session that asked, whatever it does now, as no message
/// goes.
async fn files_for(
    ctx: &Ctx,
    ask: &engine::AskRow,
    answer: Option<&str>,
    files: &[fctl_proto::AttachmentId],
) -> AppResult<Sending> {
    let (id, reference, message) = match ask.about() {
        Some(about) => (
            about.id.0.clone(),
            format!("{}#{}", about.project_slug, about.number),
            true,
        ),
        None => match (ask.asked_about.as_deref(), &ask.session_id, ask.kept_in()) {
            (None, Some(id), Some(reference)) => (id.clone(), reference, false),
            (Some(_), ..) => {
                return Err(validation(
                    "attachments",
                    "The session it asks about is gone, so the files have nowhere to go: answer in words.",
                ));
            }
            _ => {
                return Err(validation(
                    "attachments",
                    "The session that asked is gone, so the files have nowhere to go: answer in words, or send them to a session yourself.",
                ));
            }
        },
    };
    let target = access::session(ctx, &id).await?;
    target.require_editor()?;
    if message {
        crate::api::sessions::refuse_review(&target.row)?;
        let status = target.row.status();
        if !status.accepts_messages() && !status.resumes_for_messages() {
            return Err(conflict(&format!(
                "{reference} failed: resume it, then answer with the files."
            )));
        }
    }
    let text = fctl_domain::validate::message_with_files(
        "answer",
        answer.unwrap_or_default(),
        files.len(),
    )?;
    let user = ctx.user()?;
    let attachments = crate::internal::claim_files(
        &ctx.env,
        &target.row.project_id,
        &target.row.session_id(),
        &user.id,
        files,
    )
    .await?;
    Ok(Sending {
        session: target.row.id.clone(),
        project_id: target.row.project_id.clone(),
        reference,
        text,
        attachments,
        message,
    })
}

/// `POST …/autopilot/asks/{ask}/decline`: no, maybe saying why.
pub async fn decline(ctx: &mut Ctx, req: &mut Request, id: &str, ask: &str) -> AppResult<Response> {
    let body: DeclineAutopilotAskRequest = if http::header(req, "Content-Type").is_some() {
        http::body(req).await?
    } else {
        DeclineAutopilotAskRequest::default()
    };
    let l = load(ctx, id).await?;
    let row = require(l.row.clone())?;
    require_steer(&l)?;
    let reason = ap::reason(body.reason.as_deref()).map_err(AppError)?;
    let me = ctx.user()?.clone();
    let waking = waking(ctx, id, &row, body.wake_autopilot).await?;
    let done = q(
        &ctx.db,
        "UPDATE autopilot_asks SET status = 'declined', answer = ?, answered_by = ?, answered_at = ? WHERE id = ? \
         AND project_id = ? AND status = 'open'",
        &[os(reason.as_deref()), s(&me.id), n(ctx.now), s(ask), s(&row.project_id)],
    )?
    .run()
    .await?;
    if done == 0 {
        return Err(conflict(
            "Someone answered it already, or it was taken back.",
        ));
    }
    engine::log(
        &ctx.db,
        &row.project_id,
        Entry::new(
            AutopilotEntryKind::Answered,
            match &reason {
                Some(why) => format!("{} declined: “{}”", ap::WHO, short(why)),
                None => format!("{} declined what the autopilot asked", ap::WHO),
            },
        )
        .by(&me.id),
        ctx.now,
    )
    .await;
    heard(ctx, id, &row, waking).await
}

/// At most a line of what someone wrote, for the log.
fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let mut out: String = line.chars().take(140).collect();
    if out.chars().count() < line.chars().count() || text.lines().count() > 1 {
        out.push('…');
    }
    out
}

/// `GET /api/v1/autopilots/asks`: what autopilots ask that the caller may
/// answer, across their workspaces, newest first.
pub async fn open_asks(ctx: &mut Ctx) -> AppResult<Response> {
    let user = ctx.user()?.clone();
    if ctx.autopilot().is_some() {
        return Err(forbidden("Asks are for people to answer."));
    }
    let settings = ctx.settings();
    let projects: Vec<ProjectRow> = q(
        &ctx.db,
        &format!(
            "{PROJECT_SELECT} WHERE {PROJECT_VISIBLE} AND ap.state IN ('on', 'paused') AND EXISTS \
             (SELECT 1 FROM autopilot_asks k WHERE k.project_id = p.id AND k.status = 'open')"
        ),
        &[s(&user.id)],
    )?
    .all()
    .await?;
    let mut out = Vec::new();
    for project in projects {
        let role = access::project_role(&user, &settings, ctx.limits(), &project);
        let p = ProjectAccess { row: project, role };
        let row = engine::row(&ctx.db, &p.row.id).await?;
        if !can(ctx, &p, row.as_ref()).await?.steer {
            continue;
        }
        let rows: Vec<engine::AskRow> = q(
            &ctx.db,
            &format!(
                "{} WHERE k.project_id = ? AND k.status = 'open' ORDER BY k.created_at DESC LIMIT 10",
                engine::ASK_SELECT
            ),
            &[s(&p.row.id)],
        )?
        .all()
        .await?;
        for r in &rows {
            out.push(OpenAutopilotAsk {
                project_id: ProjectId(p.row.id.clone()),
                project_slug: p.row.slug.clone(),
                project_name: p.row.name.clone(),
                ask: ask_of(ctx, r).await?,
            });
        }
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.ask.created_at));
    http::ok(&AutopilotAsksList { asks: out })
}
