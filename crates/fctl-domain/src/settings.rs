//! What a project's settings mean for its sessions.

use fctl_proto::session::{DEFAULT_PULL_REQUEST_INSTRUCTIONS, ProjectSettings, Session};
use serde_json::Value;
use std::collections::BTreeMap;

/// Claude Code leaves out claude.ai connectors when this is `false` (or `0`,
/// `no`, `off`).
pub const CLAUDE_AI_CONNECTORS_ENV: &str = "ENABLE_CLAUDEAI_MCP_SERVERS";

/// How long a session that finished its turn keeps its sandbox, and its
/// slot on the host, when its project sets no idle timeout.
pub const DEFAULT_IDLE_TIMEOUT_MINUTES: u32 = 10;

/// Seconds an idle session waits for a message before it stops, so that its
/// host can take other work. A message resumes it.
pub fn idle_timeout_secs(settings: &ProjectSettings) -> u64 {
    u64::from(
        settings
            .idle_timeout_minutes
            .unwrap_or(DEFAULT_IDLE_TIMEOUT_MINUTES),
    ) * 60
}

/// The environment a session gets from its project's settings: the
/// project's variables, `ENABLE_CLAUDEAI_MCP_SERVERS=false` when claude.ai
/// connectors are off and Claude Code's auto-compact window where the
/// project chose one ([`crate::context::env`]), whatever the variables say.
/// Every fctl-agent passes these variables to Claude, including those from
/// before `claude_ai_connectors` and `compact_window` existed.
pub fn session_env(settings: &ProjectSettings) -> BTreeMap<String, String> {
    let mut env = settings.env.clone();
    if !settings.claude_ai_connectors {
        env.insert(CLAUDE_AI_CONNECTORS_ENV.into(), "false".into());
    }
    if let Some((key, value)) = crate::context::env(settings) {
        env.insert(key.into(), value);
    }
    env
}

/// The model, or the effort level, a session shows before its Claude says
/// which it works on: the one the session asked for, else its project's,
/// as its agent passes them to Claude (`fctl-agent`'s launch spec), so
/// that it shows what it will start on while its sandbox is still being
/// made. `None`: Claude's own default, which only Claude can tell.
pub fn starts_on(asked: Option<&str>, project: Option<&str>) -> Option<String> {
    asked.or(project).map(str::to_owned)
}

/// The model and the effort level D1 keeps of a session's summary
/// (`sessions.model`, `sessions.claude_effort`): Claude's, once it has
/// started. Before, none: what it shows then comes from its project's
/// settings ([`starts_on`]), which D1 would otherwise keep as its own, so
/// that it started on them even after its project changed.
pub fn kept_of(session: &Session) -> (Option<&str>, Option<&str>) {
    kept(
        session.started_at.is_some(),
        session.model.as_deref(),
        session.effort.as_deref(),
    )
}

fn kept<'a>(
    started: bool,
    model: Option<&'a str>,
    effort: Option<&'a str>,
) -> (Option<&'a str>, Option<&'a str>) {
    if started {
        (model, effort)
    } else {
        (None, None)
    }
}

/// A new project starts with claude.ai connectors off, so that people opt
/// in: a create request that leaves `claude_ai_connectors` out (or sends no
/// settings at all) gets `false`, though a `ProjectSettings` read without
/// the field is `true` (projects from before it keep their connectors).
/// Its follow-ups start on, each one the request leaves out, though a
/// `FollowUps` read without one is off (projects from before it, which
/// `crate::pull_requests::moved_onto`'s SQL reads the same way); the
/// project then stores each of them. `sent` is the request's `settings` as
/// it arrived.
pub fn for_new_project(settings: &mut ProjectSettings, sent: &Value) {
    if sent.get("claude_ai_connectors").is_none() {
        settings.claude_ai_connectors = false;
    }
    let follow_ups = sent.get("follow_ups");
    let unsent = |key: &str| follow_ups.and_then(|f| f.get(key)).is_none();
    if unsent("comments") {
        settings.follow_ups.comments = true;
    }
    if unsent("checks") {
        settings.follow_ups.checks = true;
    }
    if unsent("closed") {
        settings.follow_ups.closed = true;
    }
    if unsent("conflicts") {
        settings.follow_ups.conflicts = true;
    }
}

/// Keeps the stored value of settings that an update leaves out. An update
/// replaces all settings, so a client from before a setting existed (a tab
/// opened before a deploy, an older CLI) would reset it to its default
/// without having shown it: for `claude_ai_connectors`, `credit_people`,
/// `credit_claude`, `project_memory` and `retrospectives`, on; for
/// `publish_screenshots` and `package_caches`, off; for `screenshot_days`,
/// 30 days (send `null` to choose the default); for `stale_note_days`,
/// keeping stale notes until someone deletes them, which would bring back
/// the notes the project lets go of (send `null` to keep them); for
/// `github_access`, push,
/// which would let agents push again; for `pull_request_descriptions`,
/// balanced; for `pull_request_instructions`, fctl's defaults (send `null`
/// to choose them); for each of `follow_ups`, off; for `tickets`, GitHub
/// Issues of the repositories agents write to, which would reach issues the
/// project keeps its agents away from; for the Linear teams of `tickets`
/// besides the first (`more_teams`), none, while the first stays in the same
/// Linear workspace (send `[]` for none); for `id_tokens`, on, which would
/// let agents mint identity tokens again; for `cloud_access`, no cloud; for
/// `runner_labels`, any runner, which would move its sessions out of their
/// pool (send `[]` for any); for `runner_fallback_minutes`, waiting for
/// those labels for ever (send `null` for that). An
/// `image_build` it leaves out stays unless it chooses an image instead
/// (send `null` for none). `sent` is the update's `settings` object as it
/// arrived.
pub fn keep_unsent(settings: &mut ProjectSettings, stored: &ProjectSettings, sent: &Value) {
    let follow_ups = sent.get("follow_ups");
    let unsent = |key: &str| follow_ups.and_then(|f| f.get(key)).is_none();
    if unsent("comments") {
        settings.follow_ups.comments = stored.follow_ups.comments;
    }
    if unsent("checks") {
        settings.follow_ups.checks = stored.follow_ups.checks;
    }
    if unsent("closed") {
        settings.follow_ups.closed = stored.follow_ups.closed;
    }
    if unsent("conflicts") {
        settings.follow_ups.conflicts = stored.follow_ups.conflicts;
    }
    if sent.get("image_build").is_none() && settings.image.is_none() {
        settings.image_build = stored.image_build.clone();
    }
    if sent.get("claude_ai_connectors").is_none() {
        settings.claude_ai_connectors = stored.claude_ai_connectors;
    }
    if sent.get("credit_people").is_none() {
        settings.credit_people = stored.credit_people;
    }
    if sent.get("credit_claude").is_none() {
        settings.credit_claude = stored.credit_claude;
    }
    if sent.get("publish_screenshots").is_none() {
        settings.publish_screenshots = stored.publish_screenshots;
    }
    if sent.get("package_caches").is_none() {
        settings.package_caches = stored.package_caches;
    }
    if sent.get("screenshot_days").is_none() {
        settings.screenshot_days = stored.screenshot_days;
    }
    if sent.get("stale_note_days").is_none() {
        settings.stale_note_days = stored.stale_note_days;
    }
    if sent.get("compact_window").is_none() {
        settings.compact_window = stored.compact_window;
    }
    if sent.get("project_memory").is_none() {
        settings.project_memory = stored.project_memory;
    }
    if sent.get("retrospectives").is_none() {
        settings.retrospectives = stored.retrospectives;
    }
    if sent.get("github_access").is_none() {
        settings.github_access = stored.github_access;
    }
    if sent.get("pull_request_descriptions").is_none() {
        settings.pull_request_descriptions = stored.pull_request_descriptions;
    }
    if sent.get("pull_request_instructions").is_none() {
        settings
            .pull_request_instructions
            .clone_from(&stored.pull_request_instructions);
    }
    if sent.get("tickets").is_none() {
        settings.tickets = stored.tickets.clone();
    }
    if sent.get("id_tokens").is_none() {
        settings.id_tokens = stored.id_tokens;
    }
    if sent.get("slack").is_none() {
        settings.slack = stored.slack.clone();
    }
    if sent.get("cloud_access").is_none() {
        settings.cloud_access = stored.cloud_access.clone();
    }
    if sent.get("runner_labels").is_none() {
        settings.runner_labels = stored.runner_labels.clone();
    }
    if sent.get("runner_fallback_minutes").is_none() {
        settings.runner_fallback_minutes = stored.runner_fallback_minutes;
    }
    if let (Some(l), Some(was)) = (settings.tickets.linear.as_mut(), &stored.tickets.linear)
        && l.more_teams.is_none()
        && l.organization == was.organization
    {
        // Less the one it makes the first, which it may have been.
        l.more_teams = was
            .more_teams
            .as_ref()
            .map(|more| more.iter().filter(|c| c.team != l.team).cloned().collect());
    }
}

/// A project's `pull_request_instructions` as it keeps them, from the text
/// an update sends: none, which stands for fctl's defaults, when they say
/// what the defaults say, so that its agents follow the defaults as fctl
/// changes them rather than a copy. An empty text, which tells agents
/// nothing, stays.
pub fn pull_request_instructions(sent: &str) -> Option<String> {
    let text = sent.replace("\r\n", "\n");
    let text = text.trim();
    (text != DEFAULT_PULL_REQUEST_INSTRUCTIONS).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_session_starts_on_what_it_asked_for_else_its_projects() {
        assert_eq!(
            starts_on(Some("opus"), Some("sonnet")).as_deref(),
            Some("opus")
        );
        assert_eq!(starts_on(None, Some("sonnet")).as_deref(), Some("sonnet"));
        // As its agent passes it to Claude.
        assert_eq!(starts_on(Some(""), Some("sonnet")).as_deref(), Some(""));
        assert_eq!(starts_on(None, None), None);
    }

    #[test]
    fn d1_keeps_a_sessions_model_and_effort_only_once_it_started() {
        assert_eq!(kept(false, Some("sonnet"), Some("high")), (None, None));
        assert_eq!(
            kept(true, Some("sonnet"), Some("high")),
            (Some("sonnet"), Some("high"))
        );
        // Its model takes no effort level.
        assert_eq!(kept(true, Some("haiku"), None), (Some("haiku"), None));
    }

    fn settings(connectors: bool, env: &[(&str, &str)]) -> ProjectSettings {
        ProjectSettings {
            claude_ai_connectors: connectors,
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn connectors_on_leave_the_environment_alone() {
        let s = settings(true, &[("NODE_ENV", "test")]);
        assert_eq!(session_env(&s), s.env);
        // A project may still turn them off with the variable itself.
        let s = settings(true, &[(CLAUDE_AI_CONNECTORS_ENV, "0")]);
        assert_eq!(session_env(&s), s.env);
    }

    #[test]
    fn new_projects_start_without_connectors_unless_asked() {
        let mut s = ProjectSettings::default();
        for_new_project(&mut s, &Value::Null);
        assert!(!s.claude_ai_connectors);
        let mut s = ProjectSettings::default();
        for_new_project(&mut s, &json!({ "setup_script": "npm ci" }));
        assert!(!s.claude_ai_connectors);
        let mut s = ProjectSettings::default();
        for_new_project(&mut s, &json!({ "claude_ai_connectors": true }));
        assert!(s.claude_ai_connectors);
    }

    #[test]
    fn new_projects_start_with_follow_ups_on_unless_asked() {
        use fctl_proto::session::FollowUps;
        let mut s = ProjectSettings::default();
        for_new_project(&mut s, &Value::Null);
        assert_eq!(s.follow_ups, FollowUps::ALL);
        let mut s = ProjectSettings::default();
        for_new_project(&mut s, &json!({ "setup_script": "npm ci" }));
        assert_eq!(s.follow_ups, FollowUps::ALL);
        // What a request sends stays; the rest are on.
        let sent = json!({ "follow_ups": { "checks": false, "closed": false } });
        let mut s: ProjectSettings = serde_json::from_value(sent.clone()).unwrap_or_default();
        for_new_project(&mut s, &sent);
        assert_eq!(
            s.follow_ups,
            FollowUps {
                comments: true,
                checks: false,
                closed: false,
                conflicts: true,
            }
        );
        let sent = serde_json::to_value(ProjectSettings::default()).unwrap_or_default();
        let mut s = ProjectSettings::default();
        for_new_project(&mut s, &sent);
        assert_eq!(s.follow_ups, FollowUps::default());
        // Stored, each one is there, so a project reads them back as on.
        let stored = serde_json::to_value(&ProjectSettings {
            follow_ups: FollowUps::ALL,
            ..Default::default()
        })
        .unwrap_or_default();
        assert_eq!(stored["follow_ups"]["conflicts"], json!(true));
    }

    #[test]
    fn connectors_off_set_the_variable() {
        let env = session_env(&settings(false, &[("NODE_ENV", "test")]));
        assert_eq!(env.len(), 2);
        assert_eq!(env["NODE_ENV"], "test");
        assert_eq!(env[CLAUDE_AI_CONNECTORS_ENV], "false");
        // The setting wins over a project variable that turns them on.
        let env = session_env(&settings(false, &[(CLAUDE_AI_CONNECTORS_ENV, "true")]));
        assert_eq!(env[CLAUDE_AI_CONNECTORS_ENV], "false");
    }

    #[test]
    fn a_compact_window_reaches_claude() {
        use crate::context::COMPACT_WINDOW_ENV;
        // Claude's default: a project variable of the same name stays.
        let s = settings(true, &[(COMPACT_WINDOW_ENV, "300k")]);
        assert_eq!(session_env(&s), s.env);
        // The setting wins over it.
        let mut s = settings(true, &[(COMPACT_WINDOW_ENV, "300k"), ("A", "1")]);
        s.compact_window = Some(250_000);
        let env = session_env(&s);
        assert_eq!(env[COMPACT_WINDOW_ENV], "250000");
        assert_eq!(env["A"], "1");
    }

    #[test]
    fn updates_without_the_compact_window_keep_it() {
        let stored = ProjectSettings {
            compact_window: Some(400_000),
            ..Default::default()
        };
        // An older client's update, which doesn't know it.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "model": "opus" }));
        assert_eq!(s.compact_window, Some(400_000));
        // `null` is Claude's default again.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "compact_window": null }));
        assert_eq!(s.compact_window, None);
        // Sent whole, as the web app and the CLI send settings, it's there.
        let sent = serde_json::to_value(ProjectSettings::default()).unwrap_or_default();
        assert_eq!(sent.get("compact_window"), Some(&Value::Null));
    }

    #[test]
    fn updates_without_the_field_keep_the_stored_choice() {
        let stored = settings(false, &[]);
        let mut s = settings(true, &[("A", "1")]);
        keep_unsent(&mut s, &stored, &json!({ "env": { "A": "1" } }));
        assert!(!s.claude_ai_connectors);
        assert_eq!(s.env["A"], "1");

        let mut s = settings(true, &[]);
        keep_unsent(&mut s, &stored, &json!({ "claude_ai_connectors": true }));
        assert!(s.claude_ai_connectors);

        let mut s = settings(false, &[]);
        keep_unsent(
            &mut s,
            &settings(true, &[]),
            &json!({ "claude_ai_connectors": false }),
        );
        assert!(!s.claude_ai_connectors);
    }

    #[test]
    fn updates_without_github_access_keep_agents_held_to_it() {
        use fctl_proto::session::GithubAccess;
        let stored = ProjectSettings {
            github_access: Some(GithubAccess::Comment),
            ..Default::default()
        };
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "auto_pull_request": true }));
        assert_eq!(s.github_access, Some(GithubAccess::Comment));
        let mut s = ProjectSettings {
            github_access: Some(GithubAccess::Push),
            ..Default::default()
        };
        keep_unsent(&mut s, &stored, &json!({ "github_access": "push" }));
        assert_eq!(s.github_access, Some(GithubAccess::Push));
    }

    #[test]
    fn updates_without_identity_tokens_keep_them_as_they_were() {
        let stored = ProjectSettings {
            id_tokens: false,
            cloud_access: fctl_proto::identity::CloudAccess {
                aws: Some(fctl_proto::identity::AwsAccess {
                    role_arn: "arn:aws:iam::123456789012:role/agents".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..ProjectSettings::default()
        };
        // An older client sends neither: tokens stay off, AWS stays.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "auto_pull_request": true }));
        assert!(!s.id_tokens);
        assert_eq!(s.cloud_access, stored.cloud_access);
        // One that sends them changes them.
        let mut s = ProjectSettings::default();
        keep_unsent(
            &mut s,
            &stored,
            &json!({ "id_tokens": true, "cloud_access": {} }),
        );
        assert!(s.id_tokens);
        assert!(!s.cloud_access.any());
    }

    #[test]
    fn updates_without_the_tracker_keep_agents_away_from_issues() {
        use fctl_proto::session::{Tickets, Tracker};
        let stored = ProjectSettings {
            tickets: Tickets {
                tracker: Tracker::None,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "auto_pull_request": true }));
        assert_eq!(s.tickets.tracker, Tracker::None);
        let mut s = ProjectSettings::default();
        keep_unsent(
            &mut s,
            &stored,
            &json!({ "tickets": { "tracker": "github" } }),
        );
        assert_eq!(s.tickets.tracker, Tracker::Github);
    }

    #[test]
    fn updates_keep_the_follow_ups_they_leave_out() {
        use fctl_proto::session::FollowUps;
        let stored = ProjectSettings {
            follow_ups: FollowUps {
                comments: true,
                checks: true,
                closed: false,
                conflicts: true,
            },
            ..Default::default()
        };
        // An older client knows none of them.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "auto_pull_request": true }));
        assert_eq!(s.follow_ups, stored.follow_ups);
        // Each one sent counts on its own; one a newer version adds stays,
        // as conflicts do for a tab from before them.
        let sent = json!({ "follow_ups": { "checks": false, "closed": true } });
        let mut s: ProjectSettings = serde_json::from_value(sent.clone()).unwrap_or_default();
        keep_unsent(&mut s, &stored, &sent);
        assert_eq!(
            s.follow_ups,
            FollowUps {
                comments: true,
                checks: false,
                closed: true,
                conflicts: true,
            }
        );
        let sent = json!({ "follow_ups": { "comments": true, "checks": true, "closed": false, "conflicts": false } });
        let mut s: ProjectSettings = serde_json::from_value(sent.clone()).unwrap_or_default();
        keep_unsent(&mut s, &stored, &sent);
        assert!(!s.follow_ups.conflicts);
    }

    #[test]
    fn updates_without_the_credit_settings_keep_them_off() {
        let stored = ProjectSettings {
            credit_people: false,
            credit_claude: false,
            ..Default::default()
        };
        // An older client sends settings without the fields: their defaults, on.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "auto_pull_request": true }));
        assert!(!s.credit_people && !s.credit_claude);

        // Each one sent counts on its own.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "credit_claude": true }));
        assert!(!s.credit_people && s.credit_claude);
    }

    #[test]
    fn updates_without_the_screenshot_settings_keep_them() {
        let stored = ProjectSettings {
            publish_screenshots: true,
            screenshot_days: Some(2),
            ..Default::default()
        };
        // An older client would turn publishing off and keep links for 30 days.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "credit_claude": true }));
        assert!(s.publish_screenshots);
        assert_eq!(s.screenshot_days, Some(2));

        // Sent, they count, and `null` chooses the default.
        let mut s = ProjectSettings::default();
        keep_unsent(
            &mut s,
            &stored,
            &json!({ "publish_screenshots": false, "screenshot_days": null }),
        );
        assert!(!s.publish_screenshots);
        assert_eq!(s.screenshot_days, None);
    }

    #[test]
    fn updates_without_how_long_stale_notes_stay_keep_it() {
        let stored = ProjectSettings {
            stale_note_days: Some(7),
            ..Default::default()
        };
        // An older client would keep stale notes for good.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "project_memory": true }));
        assert_eq!(s.stale_note_days, Some(7));
        // Sent, it counts, and `null` keeps them until someone deletes them.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "stale_note_days": null }));
        assert_eq!(s.stale_note_days, None);
        let mut s = ProjectSettings {
            stale_note_days: Some(1),
            ..Default::default()
        };
        keep_unsent(&mut s, &stored, &json!({ "stale_note_days": 1 }));
        assert_eq!(s.stale_note_days, Some(1));
    }

    #[test]
    fn updates_without_the_build_keep_it_unless_they_choose_an_image() {
        let stored = ProjectSettings {
            image_build: Some(fctl_proto::session::ImageBuild {
                file: "Dockerfile".into(),
                context: None,
            }),
            ..Default::default()
        };
        // An older client, which doesn't know builds.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "credit_claude": true }));
        assert_eq!(s.image_build, stored.image_build);
        // One that chooses an image replaces the build with it.
        let mut s = ProjectSettings {
            image: Some("ghcr.io/acme/agent:1".into()),
            ..Default::default()
        };
        keep_unsent(&mut s, &stored, &json!({ "image": "ghcr.io/acme/agent:1" }));
        assert_eq!(s.image_build, None);
        // `null` stops building.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "image_build": null }));
        assert_eq!(s.image_build, None);
        // Settings as this version sends them always say.
        let sent = serde_json::to_value(ProjectSettings::default()).unwrap_or_default();
        assert_eq!(sent.get("image_build"), Some(&Value::Null));
    }

    #[test]
    fn updates_without_memory_and_retrospectives_keep_them_off() {
        let stored = ProjectSettings {
            project_memory: false,
            retrospectives: false,
            ..Default::default()
        };
        // An older client sends settings without the fields: their defaults, on.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "auto_pull_request": true }));
        assert!(!s.project_memory && !s.retrospectives);
        // Each one sent counts on its own.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "project_memory": true }));
        assert!(s.project_memory && !s.retrospectives);
    }

    #[test]
    fn updates_without_package_caches_keep_them_on() {
        let stored = ProjectSettings {
            package_caches: true,
            ..Default::default()
        };
        // An older client sends settings without the field: its default, off.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "auto_pull_request": true }));
        assert!(s.package_caches);
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "package_caches": false }));
        assert!(!s.package_caches);
    }

    #[test]
    fn updates_without_pull_request_descriptions_keep_the_choice() {
        use fctl_proto::session::Verbosity;
        let stored = ProjectSettings {
            pull_request_descriptions: Verbosity::Brief,
            ..Default::default()
        };
        // An older client sends settings without the field: its default, balanced.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "auto_pull_request": true }));
        assert_eq!(s.pull_request_descriptions, Verbosity::Brief);
        let sent = json!({ "pull_request_descriptions": "balanced" });
        let mut s: ProjectSettings = serde_json::from_value(sent.clone()).unwrap_or_default();
        keep_unsent(&mut s, &stored, &sent);
        assert_eq!(s.pull_request_descriptions, Verbosity::Balanced);
    }

    #[test]
    fn updates_without_pull_request_instructions_keep_the_projects_own() {
        let stored = ProjectSettings {
            pull_request_instructions: Some("Open pull requests as drafts.".into()),
            ..Default::default()
        };
        // An older client sends settings without the field: fctl's defaults.
        let mut s = ProjectSettings::default();
        keep_unsent(&mut s, &stored, &json!({ "auto_pull_request": true }));
        assert_eq!(
            s.pull_request_instructions,
            stored.pull_request_instructions
        );
        // `null` chooses the defaults, and an empty text none at all.
        for sent in [
            json!({ "pull_request_instructions": null }),
            json!({ "pull_request_instructions": "" }),
        ] {
            let mut s: ProjectSettings = serde_json::from_value(sent.clone()).unwrap_or_default();
            keep_unsent(&mut s, &stored, &sent);
            assert_eq!(
                s.pull_request_instructions,
                sent["pull_request_instructions"]
                    .as_str()
                    .map(str::to_owned)
            );
        }
    }

    #[test]
    fn updates_without_more_linear_teams_keep_them_in_the_same_linear_workspace() {
        let tickets = |organization: &str, team: &str, more: Option<&[&str]>| {
            json!({ "tracker": "linear", "linear": {
                "organization": organization, "team": team,
                "more_teams": more.map(|m| m.iter().map(|t| json!({ "team": t })).collect::<Vec<_>>()),
            } })
        };
        let parse = |sent: &Value| -> ProjectSettings {
            serde_json::from_value(sent.clone()).unwrap_or_default()
        };
        let stored = parse(&json!({ "tickets": tickets("acme", "eng", Some(&["des", "ops"])) }));
        let more = |s: &ProjectSettings| -> Option<Vec<String>> {
            s.tickets
                .linear
                .as_ref()?
                .more_teams
                .as_ref()
                .map(|m| m.iter().map(|c| c.team.clone()).collect())
        };
        // An older client changes the first team without knowing the others:
        // they stay, less the one it makes the first.
        let sent = json!({ "tickets": tickets("acme", "des", None) });
        let mut s = parse(&sent);
        keep_unsent(&mut s, &stored, &sent);
        assert_eq!(more(&s), Some(vec!["ops".to_owned()]));
        // A newer one says which, none included.
        for (list, kept) in [(&["ops"][..], vec!["ops".to_owned()]), (&[][..], vec![])] {
            let sent = json!({ "tickets": tickets("acme", "eng", Some(list)) });
            let mut s = parse(&sent);
            keep_unsent(&mut s, &stored, &sent);
            assert_eq!(more(&s), Some(kept));
        }
        // Another Linear workspace's teams are none of these.
        let sent = json!({ "tickets": tickets("other", "eng", None) });
        let mut s = parse(&sent);
        keep_unsent(&mut s, &stored, &sent);
        assert_eq!(more(&s), None);
    }

    #[test]
    fn pull_request_instructions_that_say_what_fctls_say_are_fctls() {
        assert_eq!(
            pull_request_instructions(DEFAULT_PULL_REQUEST_INSTRUCTIONS),
            None
        );
        // As a browser or another system may send them.
        let sent = format!(
            "\n{}\n",
            DEFAULT_PULL_REQUEST_INSTRUCTIONS.replace('\n', "\r\n")
        );
        assert_eq!(pull_request_instructions(&sent), None);
        // Changed, they are the project's own, and empty, nothing.
        let own = format!("{DEFAULT_PULL_REQUEST_INSTRUCTIONS}\n- Open them as drafts.");
        assert_eq!(pull_request_instructions(&own), Some(own.clone()));
        assert_eq!(pull_request_instructions(" \n"), Some(String::new()));
    }

    #[test]
    fn idle_sessions_stop_after_ten_minutes_unless_the_project_says_otherwise() {
        assert_eq!(idle_timeout_secs(&ProjectSettings::default()), 600);
        let s = ProjectSettings {
            idle_timeout_minutes: Some(120),
            ..Default::default()
        };
        assert_eq!(idle_timeout_secs(&s), 7200);
    }
}
