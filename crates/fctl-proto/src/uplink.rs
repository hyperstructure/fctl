//! SessionDO ⇄ host, one WebSocket per active session, over
//! `GET /api/v1/runner/sessions/{id}/uplink` with the runner token.
//!
//! Reliability: agent events carry `agent_seq`, assigned and journaled by
//! fctl-agent. SessionDO stores each event once (ignoring `agent_seq` it has
//! already seen) and acknowledges. On (re)connect SessionDO sends `Welcome`
//! with the last acknowledged `agent_seq` and every unconfirmed delivery; the
//! host replays the journal from there and re-sends deliveries to the agent,
//! which ignores ids it has already handled.

use crate::event::{Attachment, DiffKey, EventBody, FileDiff, LogLine, Notice};
use crate::session::{RemoteControlState, SessionStats, SessionStatus, UserRef};
use crate::{DeliveryId, Millis, RunnerId};
use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

/// A host or fctl-agent that passes attachments to Claude (`UplinkUp::Hello`,
/// `AgentHello`).
pub const FEATURE_ATTACHMENTS: &str = "attachments";

/// A host or fctl-agent that changes the model and the effort level Claude
/// works at while it runs ([`DeliveryKind::Settings`]). SessionDO sends
/// those deliveries only to hosts that say so, after their hello rather
/// than in `UplinkDown::Welcome`, which older hosts couldn't read with
/// one in it, and hosts pass them only to agents that say so.
pub const FEATURE_SETTINGS: &str = "settings";

/// An event produced in the sandbox.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentEvent {
    pub agent_seq: u64,
    pub ts: Millis,
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub body: EventBody,
}

/// Something for the agent: a message, an interrupt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Delivery {
    pub id: DeliveryId,
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub kind: DeliveryKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeliveryKind {
    /// A user turn. `author` is absent for system messages.
    Message {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        author: Option<UserRef>,
        /// What agents call `author` (`SessionSpec::author_called`).
        /// Absent from older control planes; older hosts drop it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        author_called: Option<String>,
        /// Files sent with the message. The host fetches their bytes
        /// (`GET /api/v1/runner/sessions/{id}/attachments/{attachment}`) and
        /// hands them to fctl-agent before the message.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Attachment>>", optional))]
        attachments: Vec<Attachment>,
        /// The autopilot that sent it to one of its sessions, as `author`,
        /// its owner: the agent says the autopilot wrote it. Absent for
        /// other messages and from older control planes; older hosts drop
        /// it, and their agents take it for `author`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        autopilot: Option<crate::autopilot::AutopilotAuthor>,
    },
    /// Abort the current turn.
    Interrupt {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        by: Option<UserRef>,
    },
    /// Work on another model or at another effort level from Claude's next
    /// request on (`UpdateSessionRequest`), and start Claude on them if it
    /// starts again in this run. Only for hosts and agents that announce
    /// [`FEATURE_SETTINGS`].
    Settings {
        /// An alias (`opus`, `sonnet`, …) or a model's ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        model: Option<String>,
        /// `low` … `max`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        by: Option<UserRef>,
    },
}

impl DeliveryKind {
    /// A change of model or effort level, which older hosts and agents
    /// can't read.
    pub fn is_settings(&self) -> bool {
        matches!(self, Self::Settings { .. })
    }
}

/// Session facts the host reports as state (idempotent, latest wins).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SessionState {
    pub status: SessionStatus,
    pub reason: Option<String>,
    pub resume_at: Option<Millis>,
    pub branch: Option<String>,
    /// The model Claude works on: by the name it was started on or switched
    /// to (an alias such as `opus`, or an ID) while it works on the model
    /// Claude took that name for, else by the ID Claude's `system/init`
    /// gives it. Older agents always give the ID.
    pub model: Option<String>,
    /// The effort level Claude works at, as it says (`get_settings`):
    /// `low` … `max`, or empty when its model takes none. Absent until
    /// Claude has said, and from older agents.
    pub effort: Option<String>,
    pub claude_session_id: Option<String>,
    pub remote_control: Option<RemoteControlState>,
    pub stats: Option<SessionStats>,
    /// The title the agent gave the session (`fctl edit` in the sandbox).
    /// SessionDO applies it when it differs from the title the agent
    /// reported before, so a person's rename stands until the agent renames
    /// the session again.
    pub title: Option<String>,
    /// What the agent says the session is about, applied the same way; an
    /// empty string clears it.
    pub description: Option<String>,
    /// The context window Claude works in, as it says
    /// (`get_context_usage`). Absent until Claude has said, and from older
    /// agents.
    pub context: Option<ContextWindow>,
}

/// The context window Claude works in, from its answer to
/// `get_context_usage`.
#[skip_serializing_none]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ContextWindow {
    /// How many tokens the context holds at most: the model's window, or
    /// the smaller one Claude's settings or environment set for it.
    pub tokens: u64,
    /// The context size at which Claude compacts the conversation on its
    /// own. Absent when it doesn't before the window is full: auto-compact
    /// is off, or Claude compacts once the API says the prompt is too long.
    pub compact_at: Option<u64>,
}

/// The host has no working link to fctl-agent in the session's sandbox: the
/// last one broke, and attaching again hasn't worked yet. The agent may
/// well be working; its events wait in its journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentUnreachable {
    /// When the host last heard from fctl-agent, or began attaching to it.
    pub since: Millis,
    /// What went wrong last, as the host saw it.
    pub reason: String,
}

/// The host paused the session's sandbox, a VM, because its runner is
/// nearly out of disk: what the VM writes would be lost. It holds what the
/// agent wrote in its memory, and the host doesn't reach the agent until it
/// resumes the VM, once there is room.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SandboxPaused {
    pub since: Millis,
    /// Why, as the host says it.
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UplinkUp {
    Hello {
        runner_id: RunnerId,
        protocol: u32,
        /// What this host can do beyond the protocol version, for example
        /// [`FEATURE_ATTACHMENTS`]. Older hosts send none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        features: Vec<String>,
    },
    /// Events in `agent_seq` order. SessionDO ignores ones it already has.
    Events {
        events: Vec<AgentEvent>,
    },
    /// A Claude message that goes to viewers live and isn't stored: a
    /// `stream_event`, a tool heartbeat (`tool_progress`) or how far its
    /// thinking got (`system/thinking_tokens`).
    Stream {
        #[cfg_attr(feature = "ts", ts(type = "unknown"))]
        event: serde_json::Value,
    },
    State {
        state: SessionState,
    },
    /// A best-effort log line from the host itself (before the agent runs).
    Log {
        line: LogLine,
    },
    /// The agent handled a delivery.
    Delivered {
        delivery_id: DeliveryId,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        error: Option<String>,
    },
    /// The diffs of the session's changes, for its viewers: every changed
    /// file's key and digest (`keep`), and the diffs SessionDO lacks
    /// (`files`). Over a new uplink the host sends them all, then those
    /// that changed since, in frames of at most
    /// `fctl_domain::diffs::MAX_FRAME_BYTES`, each with all of `keep`.
    /// SessionDO keeps the diffs it gets and forgets the files `keep`
    /// doesn't list. Older hosts never send it.
    Diff {
        keep: Vec<DiffKey>,
        files: Vec<FileDiff>,
    },
    /// Whether the host reaches fctl-agent: sent when that changes, and
    /// again after every reconnect. SessionDO forgets it when the uplink
    /// closes. Older hosts never send it.
    AgentLink {
        /// Absent once the host reaches the agent again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        unreachable: Option<AgentUnreachable>,
        /// The host paused the sandbox, and doesn't try to reach the agent
        /// until it resumes it. Absent while it runs, and from older hosts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        paused: Option<SandboxPaused>,
        /// The host suspended the sandbox, a microVM, as the session waited
        /// with nothing running, and resumes it for whatever comes for the
        /// agent. Absent while it runs, and from other hosts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        suspended: Option<crate::microvm::SandboxSuspended>,
    },
    /// Something the host itself says in the transcript, such as that it
    /// paused the sandbox (`sandbox_paused`). Older hosts send none, and
    /// older control planes ignore it.
    Notice {
        notice: Notice,
    },
    Ping,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UplinkDown {
    Welcome {
        /// The last `agent_seq` SessionDO has stored (0 if none).
        acked_agent_seq: u64,
        /// Deliveries the agent has not confirmed yet, oldest first.
        pending: Vec<Delivery>,
    },
    Ack {
        agent_seq: u64,
    },
    Deliver {
        delivery: Delivery,
    },
    Pong,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_report_whether_they_reach_the_agent() -> serde_json::Result<()> {
        let down = UplinkUp::AgentLink {
            unreachable: Some(AgentUnreachable {
                since: 1_000,
                reason: "nothing came from fctl-agent for a minute".into(),
            }),
            paused: None,
            suspended: None,
        };
        let json = serde_json::to_value(&down)?;
        assert_eq!(json["type"], "agent_link");
        assert_eq!(json["unreachable"]["since"], 1_000);
        assert_eq!(serde_json::from_value::<UplinkUp>(json)?, down);

        // Reachable again: nothing but the tag, as older hosts send it.
        let up = UplinkUp::AgentLink {
            unreachable: None,
            paused: None,
            suspended: None,
        };
        assert_eq!(
            serde_json::to_string(&up)?,
            r#"{"type":"agent_link"}"#.to_owned()
        );
        assert_eq!(
            serde_json::from_str::<UplinkUp>(r#"{"type":"agent_link"}"#)?,
            up
        );
        Ok(())
    }

    #[test]
    fn hosts_say_when_they_pause_the_sandbox() -> serde_json::Result<()> {
        let paused = UplinkUp::AgentLink {
            unreachable: None,
            paused: Some(SandboxPaused {
                since: 2_000,
                reason: "it is nearly out of disk, with 800 MiB free".into(),
            }),
            suspended: None,
        };
        let json = serde_json::to_value(&paused)?;
        assert_eq!(json["paused"]["since"], 2_000);
        assert!(json.get("unreachable").is_none());
        assert_eq!(serde_json::from_value::<UplinkUp>(json)?, paused);
        let notice: UplinkUp = serde_json::from_value(serde_json::json!({
            "type": "notice",
            "notice": { "level": "error", "code": "sandbox_paused", "message": "Paused" }
        }))?;
        assert!(matches!(notice, UplinkUp::Notice { notice } if notice.code == "sandbox_paused"));
        Ok(())
    }

    #[test]
    fn agents_report_the_effort_claude_works_at() -> serde_json::Result<()> {
        // An older agent says nothing about it.
        let old: SessionState = serde_json::from_str(r#"{"status":"running","model":"opus"}"#)?;
        assert_eq!(old.effort, None);
        let state = SessionState {
            effort: Some("high".into()),
            ..old
        };
        let json = serde_json::to_value(&state)?;
        assert_eq!(json["effort"], "high");
        assert_eq!(serde_json::from_value::<SessionState>(json)?, state);
        Ok(())
    }

    #[test]
    fn settings_say_only_what_changes() -> serde_json::Result<()> {
        let effort = Delivery {
            id: crate::DeliveryId("dlv_1".into()),
            kind: DeliveryKind::Settings {
                model: None,
                effort: Some("medium".into()),
                by: None,
            },
        };
        assert_eq!(
            serde_json::to_string(&effort)?,
            r#"{"id":"dlv_1","kind":"settings","effort":"medium"}"#
        );
        assert!(effort.kind.is_settings());
        let both: Delivery = serde_json::from_str(
            r#"{"id":"dlv_2","kind":"settings","model":"sonnet","effort":"high"}"#,
        )?;
        assert_eq!(
            both.kind,
            DeliveryKind::Settings {
                model: Some("sonnet".into()),
                effort: Some("high".into()),
                by: None,
            }
        );
        assert!(!DeliveryKind::Interrupt { by: None }.is_settings());
        Ok(())
    }

    #[test]
    fn messages_say_what_to_call_their_author() -> serde_json::Result<()> {
        // From an older control plane: the author alone.
        let old: Delivery = serde_json::from_str(
            r#"{"id":"dlv_1","kind":"message","text":"hi","author":{"id":"usr_2","name":"Carl Oscar Aaro"}}"#,
        )?;
        let DeliveryKind::Message { author_called, .. } = &old.kind else {
            panic!("not a message: {old:?}");
        };
        assert_eq!(author_called, &None);
        // Nothing more on the wire when fctl doesn't know.
        let json = serde_json::to_value(&old)?;
        assert!(json.get("author_called").is_none());
        let called = Delivery {
            kind: DeliveryKind::Message {
                text: "hi".into(),
                author: None,
                author_called: Some("Carl Oscar".into()),
                attachments: Vec::new(),
                autopilot: None,
            },
            ..old
        };
        let json = serde_json::to_value(&called)?;
        assert_eq!(json["author_called"], "Carl Oscar");
        // Nor an autopilot for a person's message.
        assert!(json.get("autopilot").is_none());
        assert_eq!(serde_json::from_value::<Delivery>(json)?, called);
        Ok(())
    }
}
