//! Notifications: which changes in a session notify the people who follow
//! it, who they reach, what they say, and when they go out. Several that
//! arrive close together go out as one digest.

use crate::perm::{self, SessionAccess};
use crate::workspace::Membership;
use fctl_proto::api::{NotificationSettings, PushMessage};
use fctl_proto::autopilot::AutopilotRole;
use fctl_proto::session::{ProjectRole, SessionRole, SessionStatus};
use fctl_proto::{Millis, SessionId};
use serde::{Deserialize, Serialize};

/// The first notification of a burst waits this long for the rest of it.
pub const GATHER_MS: i64 = 10_000;
/// At most one notification a minute: what arrives within a minute of the
/// last one goes out together when the minute is up.
pub const SPACING_MS: i64 = 60_000;
/// The agent's last words in a notification, at most.
pub const EXCERPT_CHARS: usize = 140;
/// Sessions a digest names; it counts the rest.
const DIGEST_LINES: usize = 4;
/// Notifications a digest closes, at most (the latest sessions'), so that
/// it fits a push message.
const DIGEST_REPLACES: usize = 20;

/// What happened to a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The agent finished its turn and waits for a reply.
    Waiting,
    /// The agent asked a question (`fctl ask`) and waits for its answer:
    /// a finished turn with a question open, or a question asked once the
    /// turn ended. People who want to hear when it waits hear of it.
    Asking,
    /// It paused on a Claude usage limit and continues when it resets.
    Paused,
    /// It failed.
    Failed,
    /// An autopilot whose own session it is asks people something
    /// (`fctl autopilot ask`): a decision, or a secret. It goes on with
    /// other work meanwhile, so it says this whatever the session's state.
    Autopilot,
    /// fctl paused an autopilot whose sessions kept failing, as it did
    /// before autopilots kept trying: what it said then may still go out.
    AutopilotPaused,
    /// An autopilot's own sessions keep failing, which their failures
    /// don't say: fctl goes on trying every hour, and people hear of it
    /// at the fourth failure in a row and each day after
    /// (`fctl_domain::autopilot::tells`).
    AutopilotFailing,
}

impl Kind {
    /// The change from `before` to `after` that notifies, if it does: a
    /// finished turn, a pause and a failure. Idle without a turn (a resumed
    /// session that has nothing to do yet) does not.
    pub fn of(before: SessionStatus, after: SessionStatus) -> Option<Self> {
        use SessionStatus::*;
        match (before, after) {
            (Running, Idle) => Some(Self::Waiting),
            (b, Paused) if b != Paused => Some(Self::Paused),
            (b, Failed) if b != Failed => Some(Self::Failed),
            _ => None,
        }
    }

    /// Whether it notifies the people who follow a session whose news is
    /// for `audience`: an autopilot's sessions only when they ask
    /// something, and a review's not when its turn ends.
    pub fn notifies(self, audience: Audience) -> bool {
        match self {
            Self::Asking | Self::Autopilot | Self::AutopilotPaused | Self::AutopilotFailing => true,
            Self::Waiting => audience == Audience::People,
            Self::Paused | Self::Failed => audience != Audience::Autopilot,
        }
    }

    /// Whether `settings` ask for it.
    pub fn wanted(self, settings: &NotificationSettings) -> bool {
        match self {
            Self::Waiting | Self::Asking | Self::Autopilot => settings.waiting,
            Self::Paused => settings.paused,
            Self::Failed | Self::AutopilotPaused | Self::AutopilotFailing => settings.failed,
        }
    }

    /// Whether a session in `status` is still what this says: one that got a
    /// reply meanwhile no longer waits for it.
    pub fn still(self, status: SessionStatus) -> bool {
        status
            == match self {
                Self::Waiting | Self::Asking => SessionStatus::Idle,
                Self::Paused => SessionStatus::Paused,
                Self::Failed => SessionStatus::Failed,
                Self::Autopilot | Self::AutopilotPaused | Self::AutopilotFailing => return true,
            }
    }
}

/// Who looks after what a session does, which decides what of it notifies
/// its followers ([`Kind::notifies`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audience {
    /// People: a finished turn waits for their reply.
    People,
    /// A review agent's: its turn's end is its review's, and waits for
    /// nobody.
    Review,
    /// An autopilot's: its own session, which fctl wakes again, or one it
    /// started while it is on. People hear only what they ask: the
    /// autopilot hears when they finish a turn or fail, and goes on by
    /// itself; a pause on a usage limit continues by itself when the limit
    /// resets. Should its own sessions keep failing, fctl says so, and again
    /// each day they go on, and goes on trying ([`Kind::AutopilotFailing`]);
    /// its own session's other failures, while the autopilot is paused or
    /// off, go unheard.
    Autopilot,
}

impl Audience {
    /// The audience of a session: a review's (`review`), or one of an
    /// autopilot's in `role` whose autopilot is on (`autopilot_on`) or not.
    /// Its own session is the autopilot's whatever its state: it only
    /// plans and steers. One it started is its starter's while it is paused
    /// or off, as *Needs you* sees it.
    pub fn of(review: bool, role: Option<AutopilotRole>, autopilot_on: bool) -> Self {
        match role {
            _ if review => Self::Review,
            Some(AutopilotRole::Pilot) => Self::Autopilot,
            Some(_) if autopilot_on => Self::Autopilot,
            _ => Self::People,
        }
    }
}

/// A change in a session that its followers hear about.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub session_id: SessionId,
    /// `my-app#12`.
    pub reference: String,
    pub title: String,
    pub kind: Kind,
    /// The agent's last words (waiting) or what went wrong (failed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub at: Millis,
    /// Where the notification leads, in place of the session's page: an
    /// autopilot's tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Someone who follows a session.
#[derive(Clone, Debug)]
pub struct Follower {
    pub user_id: String,
    /// Their membership of the session's workspace.
    pub membership: Option<Membership>,
    pub project_role: Option<ProjectRole>,
    pub share_role: Option<SessionRole>,
    pub is_creator: bool,
    pub settings: NotificationSettings,
}

/// Who hears about `kind`: followers who can still see the session and want
/// to, except `except` (who see it right now, or caused the change).
pub fn recipients<'a>(followers: &'a [Follower], kind: Kind, except: &[String]) -> Vec<&'a str> {
    followers
        .iter()
        .filter(|f| {
            perm::session_role(SessionAccess {
                membership: f.membership,
                project_role: f.project_role,
                share_role: f.share_role,
                is_creator: f.is_creator,
            })
            .is_some()
        })
        .filter(|f| kind.wanted(&f.settings))
        .filter(|f| !except.contains(&f.user_id))
        .map(|f| f.user_id.as_str())
        .collect()
}

/// When notifications pending since `first` go out, given when the last one
/// went out: after the burst gathered, and a minute after the last one.
pub fn due(first: Millis, last_sent: Option<Millis>) -> Millis {
    let gathered = first + GATHER_MS;
    last_sent.map_or(gathered, |t| gathered.max(t + SPACING_MS))
}

/// The start of a message from the agent, on one line, for a notification:
/// Markdown emphasis, code marks, heading and list markers go, and it is cut
/// at a word after `max` characters.
pub fn excerpt(text: &str, max: usize) -> Option<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(|line| {
            let line = line.trim_start();
            let line = line.trim_start_matches('#').trim_start();
            ["- ", "* ", "+ "]
                .iter()
                .find_map(|m| line.strip_prefix(m))
                .unwrap_or(line)
        })
        .collect();
    let plain = lines
        .join(" ")
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let words: Vec<&str> = plain.split_whitespace().collect();
    let one_line = words.join(" ");
    if one_line.is_empty() {
        return None;
    }
    if one_line.chars().count() <= max {
        return Some(one_line);
    }
    let mut out = String::new();
    for word in words {
        let next = out.chars().count() + usize::from(!out.is_empty()) + word.chars().count();
        if next > max.saturating_sub(1) {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        // One long word: cut it.
        out = one_line.chars().take(max.saturating_sub(1)).collect();
    }
    out.push('…');
    Some(out)
}

/// A question as a notification shows it: its text on one line, cut at a
/// word after [`QUESTION_CHARS`], and its answers to click on the next.
fn question_lines(detail: &str) -> String {
    let (text, options) = detail
        .split_once(QUESTION_OPTIONS_MARK)
        .unwrap_or((detail, ""));
    let text = excerpt(text, QUESTION_CHARS).unwrap_or_default();
    let options: Vec<&str> = options
        .split('\n')
        .map(str::trim)
        .filter(|o| !o.is_empty())
        .collect();
    if options.is_empty() {
        text
    } else {
        format!("{text}\n{}", options.join(" · "))
    }
}

/// An agent's question in a notification, at most: more than its last words.
pub const QUESTION_CHARS: usize = 300;
/// Where a question's text ends and its answers to click begin, one a line,
/// in an [`Event`]'s detail ([`question_detail`]).
const QUESTION_OPTIONS_MARK: &str = "\n\u{1f}\n";

/// The detail of an [`Kind::Asking`] event: the question, then its answers.
pub fn question_detail(text: &str, options: &[String]) -> String {
    if options.is_empty() {
        text.to_owned()
    } else {
        format!("{text}{QUESTION_OPTIONS_MARK}{}", options.join("\n"))
    }
}

/// The first line of a notification that an autopilot keeps failing.
const AUTOPILOT_FAILING: &str = "The autopilot keeps failing: fctl tries again every hour until it works, or you pause the autopilot";

fn says(kind: Kind) -> &'static str {
    match kind {
        Kind::Waiting => "waits for your reply",
        Kind::Asking => "asks you",
        Kind::Paused => "paused on a usage limit",
        Kind::Failed => "failed",
        Kind::Autopilot => "asks you",
        Kind::AutopilotPaused => "is paused",
        Kind::AutopilotFailing => "keeps failing",
    }
}

/// The notification for `events` (oldest first): one session's own, or a
/// digest of several that closes theirs. `None` for no events.
pub fn compose(events: &[Event]) -> Option<PushMessage> {
    let last = events.last()?;
    let [only] = events else {
        return Some(digest(events, last.at));
    };
    let detail = only
        .detail
        .as_deref()
        .and_then(|d| excerpt(d, EXCERPT_CHARS));
    let body = match (only.kind, detail) {
        (Kind::Waiting, Some(words)) => format!("{} waits for your reply\n{words}", only.reference),
        (Kind::Waiting, None) => format!("{} waits for your reply", only.reference),
        // The question whole, as far as a notification shows it: it's what
        // they answer.
        (Kind::Asking, _) => match only
            .detail
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            Some(q) => format!("{} asks you\n{}", only.reference, question_lines(q)),
            None => format!("{} asks you", only.reference),
        },
        (Kind::Paused, _) => format!(
            "{} paused on a Claude usage limit and continues when it resets",
            only.reference
        ),
        (Kind::Failed, Some(why)) => format!("{} failed: {why}", only.reference),
        (Kind::Failed, None) => format!("{} failed", only.reference),
        (Kind::Autopilot, _) => match only
            .detail
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            Some(q) => format!("The autopilot asks you\n{}", question_lines(q)),
            None => "The autopilot asks you something".to_owned(),
        },
        (Kind::AutopilotPaused, _) => match only
            .detail
            .as_deref()
            .and_then(|why| excerpt(why, QUESTION_CHARS))
        {
            Some(why) => format!("fctl paused the autopilot\n{why}"),
            None => "fctl paused the autopilot".to_owned(),
        },
        // Its sessions failed, or fctl couldn't wake it: either way it
        // can't get on, and fctl tries again, which comes first, as a long
        // reason is cut short.
        (Kind::AutopilotFailing, _) => match only
            .detail
            .as_deref()
            .and_then(|why| excerpt(why, QUESTION_CHARS))
        {
            Some(why) => format!("{AUTOPILOT_FAILING}\n{why}"),
            None => AUTOPILOT_FAILING.to_owned(),
        },
    };
    Some(PushMessage {
        title: only.title.clone(),
        body,
        tag: only.session_id.0.clone(),
        url: only
            .url
            .clone()
            .unwrap_or_else(|| format!("/s/{}", only.session_id)),
        replaces: Vec::new(),
        at: only.at,
    })
}

fn digest(events: &[Event], at: Millis) -> PushMessage {
    let n = events.len();
    let kind = events.first().map(|e| e.kind);
    let same = events.iter().all(|e| Some(e.kind) == kind);
    let title = match kind {
        Some(Kind::Waiting) if same => format!("{n} sessions wait for your reply"),
        Some(Kind::Asking) if same => format!("{n} sessions ask you"),
        Some(Kind::Paused) if same => format!("{n} sessions paused on a usage limit"),
        Some(Kind::Failed) if same => format!("{n} sessions failed"),
        _ => format!("{n} sessions need you"),
    };
    let mut lines: Vec<String> = events
        .iter()
        .take(DIGEST_LINES)
        .map(|e| {
            if same {
                format!("{} · {}", e.reference, e.title)
            } else {
                format!("{} {} · {}", e.reference, says(e.kind), e.title)
            }
        })
        .collect();
    if n > DIGEST_LINES {
        lines.push(format!("and {} more", n - DIGEST_LINES));
    }
    PushMessage {
        title,
        body: lines.join("\n"),
        // Its own tag: a digest that is still shown keeps its sessions.
        tag: format!("digest-{at}"),
        url: "/".into(),
        replaces: events
            .iter()
            .rev()
            .take(DIGEST_REPLACES)
            .map(|e| e.session_id.0.clone())
            .collect(),
        at,
    }
}

/// The notification `POST /me/notifications/test` sends.
pub fn test_message(now: Millis) -> PushMessage {
    PushMessage {
        title: "Notifications work".into(),
        body: "This browser shows a notification when a session you follow waits for your reply, pauses on a usage limit or fails.".into(),
        tag: "test".into(),
        url: "/settings?tab=notifications".into(),
        replaces: Vec::new(),
        at: now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SessionStatus::*;
    use fctl_proto::api::BaseRole;
    use fctl_proto::session::WorkspaceRole;

    #[test]
    fn an_autopilots_ask_leads_to_its_tab() {
        let e = Event {
            title: "Shop's autopilot".into(),
            url: Some("/p/shop?tab=autopilot".into()),
            ..event(3, Kind::Autopilot, Some("Which payment provider?"))
        };
        let m = compose(&[e]);
        assert_eq!(
            m.as_ref().map(|m| m.url.as_str()),
            Some("/p/shop?tab=autopilot")
        );
        assert_eq!(
            m.map(|m| m.body),
            Some("The autopilot asks you\nWhich payment provider?".into())
        );
        assert!(Kind::Autopilot.still(SessionStatus::Running));
    }

    #[test]
    fn an_autopilot_whose_sessions_keep_failing_says_why() {
        let why = crate::autopilot::failing(4, "the runner is gone", false);
        let e = Event {
            title: "Shop's autopilot".into(),
            url: Some("/p/shop?tab=autopilot".into()),
            ..event(3, Kind::AutopilotFailing, Some(&why))
        };
        assert_eq!(
            compose(&[e]).map(|m| m.body),
            Some(format!(
                "The autopilot keeps failing: fctl tries again every hour until it works, or you pause the autopilot\n{why}"
            ))
        );
        // A long reason is cut short, below what says that fctl tries again.
        let long = crate::autopilot::failing(4, &"fatal: unable to access ".repeat(30), true);
        let e = Event {
            title: "Shop's autopilot".into(),
            ..event(3, Kind::AutopilotFailing, Some(&long))
        };
        let body = compose(&[e]).map(|m| m.body).unwrap_or_default();
        assert!(
            body.starts_with(&format!(
                "{AUTOPILOT_FAILING}\nfctl couldn't wake the autopilot 4 times"
            )),
            "{body}"
        );
        assert!(body.chars().count() < long.chars().count(), "{body}");
        assert!(Kind::AutopilotFailing.notifies(Audience::Autopilot));
        assert!(Kind::AutopilotFailing.still(SessionStatus::Failed));
        assert!(!Kind::AutopilotFailing.wanted(&NotificationSettings {
            failed: false,
            ..Default::default()
        }));
    }

    #[test]
    fn an_autopilot_fctl_paused_says_why() {
        let why = "The autopilot's last 3 sessions failed, the last because the runner is gone. Resume it once that's fixed.";
        let e = Event {
            title: "Shop's autopilot".into(),
            url: Some("/p/shop?tab=autopilot".into()),
            ..event(3, Kind::AutopilotPaused, Some(why))
        };
        assert_eq!(
            compose(&[e]).map(|m| m.body),
            Some(format!("fctl paused the autopilot\n{why}"))
        );
        assert!(Kind::AutopilotPaused.notifies(Audience::Autopilot));
        assert!(Kind::AutopilotPaused.still(SessionStatus::Failed));
        assert!(!Kind::AutopilotPaused.wanted(&NotificationSettings {
            failed: false,
            ..Default::default()
        }));
    }

    fn event(n: u32, kind: Kind, detail: Option<&str>) -> Event {
        Event {
            session_id: SessionId(format!("ses_{n}")),
            reference: format!("my-app#{n}"),
            title: format!("Task {n}"),
            kind,
            detail: detail.map(str::to_owned),
            at: i64::from(n) * 1000,
            url: None,
        }
    }

    #[test]
    fn an_autopilots_sessions_notify_only_when_they_ask() {
        use AutopilotRole::*;
        let ours = Audience::of(false, Some(Pilot), true);
        assert_eq!(ours, Audience::Autopilot);
        // Its own session, paused or off, still waits for nobody.
        assert_eq!(Audience::of(false, Some(Pilot), false), Audience::Autopilot);
        assert_eq!(Audience::of(false, Some(Crew), true), Audience::Autopilot);
        // Its crew is its starter's while it is paused or off.
        assert_eq!(Audience::of(false, Some(Crew), false), Audience::People);
        assert_eq!(Audience::of(false, None, true), Audience::People);
        assert_eq!(Audience::of(true, None, false), Audience::Review);

        assert!(Kind::Asking.notifies(ours));
        assert!(Kind::Autopilot.notifies(ours));
        assert!(!Kind::Waiting.notifies(ours));
        assert!(!Kind::Paused.notifies(ours));
        assert!(!Kind::Failed.notifies(ours));

        assert!(!Kind::Waiting.notifies(Audience::Review));
        assert!(Kind::Asking.notifies(Audience::Review));
        assert!(Kind::Failed.notifies(Audience::Review));
        for kind in [Kind::Waiting, Kind::Asking, Kind::Paused, Kind::Failed] {
            assert!(kind.notifies(Audience::People));
        }
    }

    #[test]
    fn finished_turns_pauses_and_failures_notify() {
        assert_eq!(Kind::of(Running, Idle), Some(Kind::Waiting));
        assert_eq!(Kind::of(Running, Paused), Some(Kind::Paused));
        assert_eq!(Kind::of(Queued, Failed), Some(Kind::Failed));
        assert_eq!(Kind::of(Idle, Failed), Some(Kind::Failed));
        // A resumed session that has nothing to do yet, or one that is
        // already where it was, does not.
        assert_eq!(Kind::of(Preparing, Idle), None);
        assert_eq!(Kind::of(Paused, Paused), None);
        assert_eq!(Kind::of(Failed, Failed), None);
        assert_eq!(Kind::of(Idle, Running), None);
        assert_eq!(Kind::of(Running, Stopped), None);
        assert_eq!(Kind::of(Paused, Running), None);

        assert!(Kind::Waiting.still(Idle));
        assert!(!Kind::Waiting.still(Running));
        assert!(Kind::Asking.still(Idle));
        assert!(!Kind::Asking.still(Running));
        assert!(Kind::Asking.wanted(&NotificationSettings::default()));
        assert!(!Kind::Asking.wanted(&NotificationSettings {
            waiting: false,
            ..Default::default()
        }));
        assert!(Kind::Failed.still(Failed));
        assert!(!Kind::Paused.still(Queued));
    }

    #[test]
    fn followers_who_can_see_it_and_want_it() {
        let follower = |id: &str, project_role, settings| Follower {
            user_id: id.into(),
            membership: Some(Membership {
                role: WorkspaceRole::Member,
                base_role: BaseRole::None,
                blocked: false,
            }),
            project_role,
            share_role: None,
            is_creator: false,
            settings,
        };
        let quiet = NotificationSettings {
            waiting: false,
            ..Default::default()
        };
        let followers = [
            follower("usr_ada", Some(ProjectRole::Editor), Default::default()),
            follower("usr_bob", Some(ProjectRole::Viewer), quiet),
            // Left the project: no access, no notifications.
            follower("usr_cy", None, Default::default()),
            follower("usr_dee", Some(ProjectRole::Owner), Default::default()),
            // Left the workspace: neither, whatever their project role was.
            Follower {
                membership: None,
                ..follower("usr_eve", Some(ProjectRole::Owner), Default::default())
            },
        ];
        let watching = vec!["usr_dee".to_owned()];
        assert_eq!(
            recipients(&followers, Kind::Waiting, &watching),
            ["usr_ada"]
        );
        assert_eq!(
            recipients(&followers, Kind::Failed, &[]),
            ["usr_ada", "usr_bob", "usr_dee"]
        );
    }

    #[test]
    fn bursts_gather_and_go_out_a_minute_apart() {
        assert_eq!(due(100_000, None), 110_000);
        assert_eq!(due(100_000, Some(20_000)), 110_000);
        assert_eq!(due(100_000, Some(80_000)), 140_000);
    }

    #[test]
    fn excerpts_are_one_plain_line() {
        let text = "## Done\n\nI fixed the **race** in `redirect()` and opened #45.\n\n- tests pass\n- docs updated";
        assert_eq!(
            excerpt(text, 200).as_deref(),
            Some("Done I fixed the race in redirect() and opened #45. tests pass docs updated")
        );
        assert_eq!(
            excerpt("one two three four", 12).as_deref(),
            Some("one two…")
        );
        assert_eq!(excerpt("abcdefghijkl", 6).as_deref(), Some("abcde…"));
        assert_eq!(excerpt(" \n ", 10), None);
        let cut = excerpt(&"word ".repeat(100), EXCERPT_CHARS).unwrap_or_default();
        assert!(cut.chars().count() <= EXCERPT_CHARS);
        assert!(cut.ends_with("word…"));
    }

    #[test]
    fn one_session_says_what_happened() {
        let waiting = compose(&[event(12, Kind::Waiting, Some("Shall I add tests?"))]);
        assert_eq!(
            waiting,
            Some(PushMessage {
                title: "Task 12".into(),
                body: "my-app#12 waits for your reply\nShall I add tests?".into(),
                tag: "ses_12".into(),
                url: "/s/ses_12".into(),
                replaces: vec![],
                at: 12_000,
            })
        );
        let body = |e: Event| compose(&[e]).map(|m| m.body).unwrap_or_default();
        assert_eq!(
            body(event(
                3,
                Kind::Failed,
                Some("The runner declined the session")
            )),
            "my-app#3 failed: The runner declined the session"
        );
        assert_eq!(
            body(event(
                4,
                Kind::Paused,
                Some("Waiting for the usage limit to reset")
            )),
            "my-app#4 paused on a Claude usage limit and continues when it resets"
        );
        assert_eq!(compose(&[]), None);
    }

    #[test]
    fn several_become_a_digest() {
        let same: Vec<Event> = (1..=6).map(|n| event(n, Kind::Failed, None)).collect();
        let m = compose(&same).unwrap_or_else(|| test_message(0));
        assert_eq!(m.title, "6 sessions failed");
        assert_eq!(
            m.body,
            "my-app#1 · Task 1\nmy-app#2 · Task 2\nmy-app#3 · Task 3\nmy-app#4 · Task 4\nand 2 more"
        );
        assert_eq!(m.tag, "digest-6000");
        assert_eq!(m.url, "/");
        assert_eq!(m.replaces.len(), 6);
        assert_eq!(m.at, 6000);

        let mixed = [
            event(1, Kind::Waiting, Some("Done")),
            event(2, Kind::Failed, None),
        ];
        let m = compose(&mixed).unwrap_or_else(|| test_message(0));
        assert_eq!(m.title, "2 sessions need you");
        assert_eq!(
            m.body,
            "my-app#1 waits for your reply · Task 1\nmy-app#2 failed · Task 2"
        );
        assert_eq!(m.replaces, ["ses_2", "ses_1"]);
    }

    #[test]
    fn messages_fit_a_push() -> Result<(), serde_json::Error> {
        // The longest titles and project slugs, real ids, and a failure
        // that explains itself at length.
        let title = "Ü".repeat(80);
        let slug = "x".repeat(48);
        let reason = "Something went wrong ".repeat(100);
        let events: Vec<Event> = (1..=500)
            .map(|n| Event {
                session_id: SessionId(format!("ses_01JABCDEFGHJKMNPQRST{n:06}")),
                reference: format!("{slug}#{n}"),
                title: title.clone(),
                ..event(n, Kind::Failed, Some(&reason))
            })
            .collect();
        let single = compose(events.get(..1).unwrap_or_default()).map(|m| m.body);
        assert!(single.is_some_and(|b| b.chars().count() < 250));
        for n in [1, 2, 5, 500] {
            let m = compose(events.get(..n).unwrap_or_default()).unwrap_or_else(|| test_message(0));
            assert!(serde_json::to_vec(&m)?.len() < crate::webpush::MAX_PLAINTEXT / 2);
        }
        Ok(())
    }

    #[test]
    fn questions_say_what_they_ask_and_the_answers_to_click() {
        let detail = question_detail(
            "Round Danish prices to whole kroner, or keep øre?",
            &["Round to whole kroner".into(), "Keep øre".into()],
        );
        let asking = compose(&[event(231, Kind::Asking, Some(&detail))]);
        assert_eq!(
            asking.map(|m| m.body),
            Some(
                "my-app#231 asks you\nRound Danish prices to whole kroner, or keep øre?\nRound to whole kroner · Keep øre"
                    .into()
            )
        );
        let plain = compose(&[event(7, Kind::Asking, Some("Which region?"))]);
        assert_eq!(
            plain.map(|m| m.body),
            Some("my-app#7 asks you\nWhich region?".into())
        );
        let digest = compose(&[
            event(1, Kind::Asking, Some("A?")),
            event(2, Kind::Asking, Some("B?")),
        ]);
        assert_eq!(digest.map(|m| m.title), Some("2 sessions ask you".into()));
        let mixed = compose(&[
            event(1, Kind::Asking, Some("A?")),
            event(2, Kind::Failed, None),
        ]);
        assert!(mixed.is_some_and(|m| m.body.contains("my-app#1 asks you · Task 1")));
    }
}
