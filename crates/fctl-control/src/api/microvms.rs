//! `/api/v1/runners/{id}/microvms`: the settings of a runner whose host runs
//! sessions in AWS Lambda microVMs (docs/architecture.md#aws-lambda-microvms),
//! and how its microVMs are, as its host said last. Those who manage the
//! runner set them, and its host gets them at once.

use crate::api::runners::{require_manager, visible_runner};
use crate::ctx::{Ctx, now_ms};
use crate::db::{n, q, s};
use crate::error::{AppResult, conflict, not_found};
use crate::http;
use crate::internal;
use fctl_proto::api::{MicrovmSessionRef, PutRunnerMicrovmsRequest, RunnerMicrovms};
use fctl_proto::microvm::{DRIVER, MicrovmSettings};
use fctl_proto::session::{SessionStatus, UserRef};
use fctl_proto::{RunnerId, SessionId};
use worker::{Method, Request, Response};

/// Whether `segs` are this module's ([`route`]).
pub fn routes(segs: &[&str]) -> bool {
    matches!(segs, ["runners", _, "microvms"])
}

pub async fn route(
    ctx: &mut Ctx,
    req: &mut Request,
    method: Method,
    segs: &[&str],
) -> AppResult<Response> {
    match (method, segs) {
        (Method::Get, ["runners", id, "microvms"]) => get(ctx, id).await,
        (Method::Put, ["runners", id, "microvms"]) => put(ctx, req, id).await,
        _ => Err(not_found("Endpoint")),
    }
}

#[derive(serde::Deserialize)]
struct SettingsRow {
    microvm_settings: Option<String>,
    #[serde(deserialize_with = "crate::db::opt_int", default)]
    microvm_settings_at: Option<i64>,
    microvm_settings_by: Option<String>,
    by_name: Option<String>,
    by_avatar: Option<String>,
}

async fn settings_of(ctx: &Ctx, id: &str) -> AppResult<Option<SettingsRow>> {
    q(
        &ctx.db,
        "SELECT r.microvm_settings, r.microvm_settings_at, r.microvm_settings_by, \
         u.name AS by_name, u.avatar_url AS by_avatar FROM runners r \
         LEFT JOIN users u ON u.id = r.microvm_settings_by WHERE r.id = ?",
        &[s(id)],
    )?
    .first()
    .await
}

/// `GET /api/v1/runners/{id}/microvms`: for those who see the runner, how
/// its microVMs are, with the sessions of them they may see; for those who
/// manage it, their settings too.
pub async fn get(ctx: &mut Ctx, id: &str) -> AppResult<Response> {
    http::ok(&view(ctx, id).await?)
}

async fn view(ctx: &Ctx, id: &str) -> AppResult<RunnerMicrovms> {
    let runner = visible_runner(ctx, id).await?;
    let manage = require_manager(ctx, id).await.is_ok();
    let row = settings_of(ctx, id).await?;
    let report = match internal::fleet_stub(&ctx.env) {
        Ok(stub) => internal::post::<_, internal::MicrovmsReport>(
            &stub,
            "/microvms-report",
            &internal::MicrovmsReportOf {
                runner_id: id.to_owned(),
            },
        )
        .await
        .ok()
        .and_then(|r| r.report),
        Err(_) => None,
    }
    // Before it connected, what its hello said last.
    .or(runner.microvms.clone());
    let ids: Vec<String> = report
        .iter()
        .flat_map(|r| r.vms.iter())
        .filter_map(|v| v.session.as_ref().map(|s| s.0.clone()))
        .collect();
    let sessions = sessions(&ctx.db, &ids, manage, &ctx.user()?.id).await?;
    let (settings, updated_at, updated_by) = match (manage, row) {
        (true, Some(row)) => (
            row.microvm_settings
                .as_deref()
                .and_then(|t| serde_json::from_str::<MicrovmSettings>(t).ok()),
            row.microvm_settings_at,
            row.microvm_settings_by.map(|id| UserRef {
                id: fctl_proto::UserId(id),
                name: row.by_name.unwrap_or_default(),
                avatar_url: row.by_avatar,
            }),
        ),
        _ => (None, None, None),
    };
    Ok(RunnerMicrovms {
        runner: RunnerId(id.to_owned()),
        settings,
        updated_at,
        updated_by,
        report,
        sessions,
        manage,
    })
}

/// The sessions of `ids` that `user` sees: every one for those who manage
/// the runner (its workspace's admins, or its owner), their own for others.
async fn sessions(
    db: &worker::D1Database,
    ids: &[String],
    manage: bool,
    user: &str,
) -> AppResult<Vec<MicrovmSessionRef>> {
    #[derive(serde::Deserialize)]
    struct Row {
        id: String,
        #[serde(deserialize_with = "crate::db::int")]
        number: i64,
        title: String,
        status: String,
        project_slug: String,
        project_name: String,
        created_by: Option<String>,
    }
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    // D1 takes up to 100 bound values in a statement.
    for chunk in ids.chunks(90) {
        let marks = vec!["?"; chunk.len()].join(",");
        let args: Vec<_> = chunk.iter().map(|i| s(i)).collect();
        let rows: Vec<Row> = q(
            db,
            &format!(
                "SELECT s.id, s.number, s.title, s.status, s.created_by, p.slug AS project_slug, \
                 p.name AS project_name FROM sessions s JOIN projects p ON p.id = s.project_id \
                 WHERE s.id IN ({marks})"
            ),
            &args,
        )?
        .all()
        .await?;
        out.extend(
            rows.into_iter()
                .filter(|r| manage || r.created_by.as_deref() == Some(user))
                .map(|r| MicrovmSessionRef {
                    id: SessionId(r.id),
                    number: u32::try_from(r.number).unwrap_or(0),
                    title: r.title,
                    project_slug: r.project_slug,
                    project_name: r.project_name,
                    status: SessionStatus::parse(&r.status).unwrap_or(SessionStatus::Stopped),
                }),
        );
    }
    Ok(out)
}

/// `PUT /api/v1/runners/{id}/microvms`: sets the settings of a runner's
/// microVMs, for those who manage it. A sensitive action, as adding a
/// runner is: they say what runs everyone's sessions there.
pub async fn put(ctx: &mut Ctx, req: &mut Request, id: &str) -> AppResult<Response> {
    let body: PutRunnerMicrovmsRequest = http::body(req).await?;
    let runner = require_manager(ctx, id).await?;
    let seen = visible_runner(ctx, id).await?;
    if seen.driver.as_deref().is_some_and(|d| d != DRIVER) {
        return Err(conflict(&format!(
            "{} runs sessions with the {} driver: only a runner whose host uses the lambda driver runs them in AWS Lambda microVMs",
            runner.name,
            seen.driver.as_deref().unwrap_or("other")
        )));
    }
    if let Err(e) = fctl_domain::microvm::check(&body.settings) {
        return Err(crate::error::validation(
            &format!("settings.{}", e.field),
            &e.message,
        ));
    }
    ctx.verified(fctl_domain::verify::Sensitive::AddRunner)?;
    let user = ctx.user()?.id.clone();
    let text = serde_json::to_string(&body.settings)?;
    q(
        &ctx.db,
        "UPDATE runners SET microvm_settings = ?, microvm_settings_at = ?, microvm_settings_by = ? WHERE id = ?",
        &[s(&text), n(now_ms()), s(&user), s(id)],
    )?
    .run()
    .await?;
    let workspace = runner.workspace_id.clone();
    ctx.audit_in(
        workspace.as_deref(),
        "runner.microvms_updated",
        Some(id),
        Some(serde_json::to_value(&body.settings)?),
    );
    // Its host gets them now, and FleetDO places sessions with them.
    let env = ctx.env.clone();
    let (runner_id, settings) = (id.to_owned(), body.settings.clone());
    ctx.defer(async move {
        let stub = internal::fleet_stub(&env)?;
        let _: serde_json::Value = internal::post(
            &stub,
            "/runner-microvms",
            &internal::RunnerMicrovms {
                runner_id,
                settings: Some(settings),
            },
        )
        .await?;
        Ok(())
    });
    http::ok(&view(ctx, id).await?)
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::model::{RUNNER_SELECT, RunnerRow, RunnerView};
    use crate::testing;
    use wasm_bindgen_test::wasm_bindgen_test;

    async fn seed(db: &worker::D1Database) -> AppResult<()> {
        let hello = serde_json::json!({
            "protocol": 1, "version": "0.40.0", "hostname": "fctl-microvms", "os": "linux",
            "arch": "aarch64", "cpus": 2, "memory_mb": 4096, "drivers": [], "driver": "lambda",
            "capacity": 20, "labels": [], "sessions": [],
            "microvms": {
                "region": "us-east-1", "configured": true, "running": 2, "suspended": 3,
                "warm": 2, "changing": 0, "max": 20,
                "vms": [{ "id": "mvm-1", "state": "running", "since": 1, "started_at": 1, "ends_at": 2 }]
            }
        });
        let settings = serde_json::json!({
            "image": { "kind": "own", "arn": "arn:aws:lambda:us-east-1:123456789012:microvm-image:agents" },
            "memory_mb": 2048, "suspend_after_secs": 90, "terminate_after_minutes": 60,
            "warm": 2, "max_microvms": 20
        });
        for (sql, args) in [
            (
                "INSERT INTO users (id, email, name, created_at, updated_at) VALUES ('usr_ada', 'ada@example.com', 'Ada', 0, 0), ('usr_bo', 'bo@example.com', 'Bo', 0, 0)",
                vec![],
            ),
            (
                "INSERT INTO workspaces (id, slug, name, created_at, updated_at) VALUES ('wsp_acme', 'acme', 'Acme', 0, 0)",
                vec![],
            ),
            (
                "INSERT INTO workspace_members (workspace_id, user_id, email, role, created_at) VALUES ('wsp_acme', 'usr_ada', 'ada@example.com', 'admin', 0), ('wsp_acme', 'usr_bo', 'bo@example.com', 'member', 0)",
                vec![],
            ),
            (
                "INSERT INTO runners (id, name, token_hash, enabled, info, created_at, workspace_id, microvm_settings, microvm_settings_at, microvm_settings_by) \
                 VALUES ('rnr_mvm', 'microvms', 'hash', 1, ?, 0, 'wsp_acme', ?, 5, 'usr_ada')",
                vec![s(&hello.to_string()), s(&settings.to_string())],
            ),
            (
                "INSERT INTO runner_workspaces (runner_id, workspace_id, created_at) VALUES ('rnr_mvm', 'wsp_acme', 0)",
                vec![],
            ),
            (
                "INSERT INTO projects (id, slug, name, created_by, created_at, updated_at, workspace_id) VALUES ('prj_web', 'web', 'Web', 'usr_ada', 0, 0, 'wsp_acme')",
                vec![],
            ),
            (
                "INSERT INTO sessions (id, project_id, number, title, prompt, status, created_by, claude_session_id, created_at, updated_at) VALUES \
                 ('ses_a', 'prj_web', 12, 'Retry uploads', 'x', 'idle', 'usr_ada', 'c1', 0, 0), \
                 ('ses_b', 'prj_web', 13, 'Fix the login test', 'x', 'running', 'usr_bo', 'c2', 0, 0)",
                vec![],
            ),
        ] {
            q(db, sql, &args)?.run().await?;
        }
        Ok(())
    }

    /// The runners list shows a microVM runner's counts, without its
    /// microVMs, to everyone who sees it, and whether it has settings to
    /// those who manage it.
    #[wasm_bindgen_test]
    async fn runners_say_how_their_microvms_are() -> AppResult<()> {
        let db = testing::database();
        seed(&db).await?;
        let rows: Vec<RunnerRow> = q(&db, &format!("{RUNNER_SELECT} WHERE r.id = 'rnr_mvm'"), &[])?
            .all()
            .await?;
        let row = rows.first().ok_or_else(|| not_found("Runner"))?;
        let workspaces = ["wsp_acme".to_owned()];
        let admin = RunnerView {
            user_id: Some("usr_ada"),
            workspaces: Some(&workspaces),
            admin_of: Some(&workspaces),
        };
        let member = RunnerView {
            user_id: Some("usr_bo"),
            workspaces: Some(&workspaces),
            admin_of: Some(&[]),
        };
        let live = internal::LiveRunners::default();
        let seen = row.to_runner(&live, &admin);
        let report = seen.microvms.clone().ok_or_else(|| not_found("report"))?;
        assert_eq!((report.running, report.suspended, report.warm), (2, 3, 2));
        assert!(report.vms.is_empty(), "the list leaves the microVMs out");
        assert_eq!(seen.microvms_configured, Some(true));
        let by_member = row.to_runner(&live, &member);
        assert!(by_member.microvms.is_some());
        assert_eq!(by_member.microvms_configured, None);
        Ok(())
    }

    /// Those who manage the runner see every session its microVMs run;
    /// others only their own.
    #[wasm_bindgen_test]
    async fn the_sessions_of_its_microvms_are_for_those_who_may_see_them() -> AppResult<()> {
        let db = testing::database();
        seed(&db).await?;
        let ids = [
            "ses_a".to_owned(),
            "ses_b".to_owned(),
            "ses_gone".to_owned(),
        ];
        let all = sessions(&db, &ids, true, "usr_ada").await?;
        let mut titles: Vec<&str> = all.iter().map(|s| s.title.as_str()).collect();
        titles.sort_unstable();
        assert_eq!(titles, ["Fix the login test", "Retry uploads"]);
        let mine = sessions(&db, &ids, false, "usr_bo").await?;
        let seen: Vec<(u32, &str, SessionStatus)> = mine
            .iter()
            .map(|s| (s.number, s.project_slug.as_str(), s.status))
            .collect();
        assert_eq!(seen, [(13, "web", SessionStatus::Running)]);
        assert!(sessions(&db, &[], true, "usr_ada").await?.is_empty());
        Ok(())
    }
}
