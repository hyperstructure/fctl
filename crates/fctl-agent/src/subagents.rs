//! Subagents: the agents the session's agent starts with Claude Code's
//! Agent tool. They read the same `~/AGENTS.md` (through
//! `~/.claude/CLAUDE.md`) and run commands with the same environment, so a
//! subagent that follows it would name the session after its own task and
//! record retrospectives of it. Claude Code tells hooks which subagent a
//! tool call is from (`agent_id`, absent for the agent's own calls), so a
//! PreToolUse hook (`fctl-agent subagent-hook`) marks the shell of each
//! Bash command a subagent runs with [`SUBAGENT_ENV`], and the sandbox's
//! `fctl` refuses there what only the session's agent may do
//! ([`fctl_proto::agent::SessionRequest::speaks_for_session`]).

use fctl_proto::agent::SUBAGENT_ENV;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// fctl-agent's command that Claude Code runs as the hook.
pub const HOOK_COMMAND: &str = "subagent-hook";

/// Puts the hook in Claude's user settings, `settings`, for fctl-agent at
/// `agent_bin`: in place of the one an earlier run put there (fctl-agent may
/// be elsewhere now), after the image's own PreToolUse hooks.
pub fn add_hook(settings: &mut Value, agent_bin: &Path) {
    let Some(settings) = settings.as_object_mut() else {
        return;
    };
    let hooks = settings.entry("hooks").or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let Some(hooks) = hooks.as_object_mut() else {
        return;
    };
    let pre = hooks.entry("PreToolUse").or_insert_with(|| json!([]));
    if !pre.is_array() {
        *pre = json!([]);
    }
    let Some(pre) = pre.as_array_mut() else {
        return;
    };
    pre.retain(|group| !is_ours(group));
    pre.push(json!({
        "matcher": "Bash",
        "hooks": [{
            "type": "command",
            "command": format!("{} {HOOK_COMMAND}", shell_quote(&agent_bin.to_string_lossy())),
            "timeout": 10
        }]
    }));
}

/// Where fctl-agent, running from `exe` (`std::env::current_exe`), is
/// installed: once the host put a newer one in its place, Linux names the
/// running binary `… (deleted)`, a path where nothing is. The new one is at
/// the path without it.
pub fn installed(exe: PathBuf) -> PathBuf {
    match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(path) => PathBuf::from(path),
        None => exe,
    }
}

/// Whether a PreToolUse group is the one [`add_hook`] puts there.
fn is_ours(group: &Value) -> bool {
    group["hooks"].as_array().is_some_and(|hooks| {
        hooks.iter().any(|h| {
            h["command"]
                .as_str()
                .is_some_and(|c| c.ends_with(&format!(" {HOOK_COMMAND}")))
        })
    })
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
    {
        return s.to_owned();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The hook's answer to Claude Code's input, `input`: for a Bash command a
/// subagent runs, the same command with [`SUBAGENT_ENV`] set to the
/// subagent's id first. Nothing for anything else, which goes on as it is.
/// It decides no permission: the tool call goes on as it would have.
pub fn mark(input: &Value) -> Option<Value> {
    if input["tool_name"] != "Bash" {
        return None;
    }
    let id = input["agent_id"].as_str().filter(|id| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })?;
    let mut tool_input = input["tool_input"].as_object()?.clone();
    let command = tool_input.get("command")?.as_str()?;
    let marked = format!("export {SUBAGENT_ENV}={id}\n{command}");
    tool_input.insert("command".into(), Value::String(marked));
    Some(json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "updatedInput": tool_input
        }
    }))
}

/// `fctl-agent subagent-hook`: reads Claude Code's input on stdin and
/// writes [`mark`]'s answer, if any, on stdout. It never fails: a hook that
/// did would only leave the command unmarked.
pub fn run() {
    let mut text = String::new();
    if std::io::stdin().read_to_string(&mut text).is_err() {
        return;
    }
    let Some(answer) = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|input| mark(&input))
    else {
        return;
    };
    let _ = writeln!(std::io::stdout(), "{answer}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash(agent_id: Option<&str>, command: &str) -> Value {
        let mut input = json!({
            "session_id": "0b4c…",
            "hook_event_name": "PreToolUse",
            "permission_mode": "bypassPermissions",
            "tool_name": "Bash",
            "tool_input": { "command": command, "description": "List files", "timeout": 60000 },
            "tool_use_id": "toolu_016KmRsJWE6g5y9EcDcoZorV"
        });
        if let Some(id) = agent_id {
            input["agent_id"] = json!(id);
            input["agent_type"] = json!("general-purpose");
        }
        input
    }

    #[test]
    fn marks_a_subagents_commands_alone() {
        let answer = mark(&bash(Some("af7edac778d315e1b"), "fctl edit --title x"));
        assert_eq!(
            answer,
            Some(json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "updatedInput": {
                        "command": "export FCTL_SUBAGENT=af7edac778d315e1b\nfctl edit --title x",
                        "description": "List files",
                        "timeout": 60000
                    }
                }
            }))
        );
        // The session's agent's own commands, and other tools.
        assert_eq!(mark(&bash(None, "fctl edit --title x")), None);
        let mut read = bash(Some("af7edac778d315e1b"), "");
        read["tool_name"] = json!("Read");
        read["tool_input"] = json!({ "file_path": "/etc/hosts" });
        assert_eq!(mark(&read), None);
        // An id that isn't one never reaches the shell.
        assert_eq!(mark(&bash(Some("a; rm -rf ~"), "ls")), None);
        assert_eq!(mark(&bash(Some(""), "ls")), None);
    }

    #[test]
    fn the_hook_runs_the_installed_fctl_agent() {
        assert_eq!(
            installed(PathBuf::from("/opt/fctl/bin/fctl-agent (deleted)")),
            PathBuf::from("/opt/fctl/bin/fctl-agent")
        );
        assert_eq!(
            installed(PathBuf::from("/opt/fctl/bin/fctl-agent")),
            PathBuf::from("/opt/fctl/bin/fctl-agent")
        );
    }

    #[test]
    fn the_hook_stays_one_beside_the_images() {
        let image = json!({
            "hooks": {
                "PreToolUse": [{ "matcher": "Edit", "hooks": [{ "type": "command", "command": "lint" }] }],
                "PostToolUse": []
            },
            "model": "sonnet"
        });
        let mut s = image.clone();
        add_hook(&mut s, Path::new("/opt/fctl/bin/fctl-agent"));
        assert_eq!(s["model"], "sonnet");
        assert_eq!(s["hooks"]["PostToolUse"], json!([]));
        assert_eq!(
            s["hooks"]["PreToolUse"],
            json!([
                { "matcher": "Edit", "hooks": [{ "type": "command", "command": "lint" }] },
                {
                    "matcher": "Bash",
                    "hooks": [{
                        "type": "command",
                        "command": "/opt/fctl/bin/fctl-agent subagent-hook",
                        "timeout": 10
                    }]
                }
            ])
        );
        // A resume, with fctl-agent elsewhere: still one.
        add_hook(&mut s, Path::new("/tmp/fctl dev/fctl-agent"));
        let pre = s["hooks"]["PreToolUse"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(pre.len(), 2);
        assert_eq!(
            pre.last().map(|g| g["hooks"][0]["command"].clone()),
            Some(json!("'/tmp/fctl dev/fctl-agent' subagent-hook"))
        );
        // No hooks, or hooks that aren't an object.
        for settings in [json!({}), json!({ "hooks": [1] })] {
            let mut s = settings;
            add_hook(&mut s, Path::new("/opt/fctl/bin/fctl-agent"));
            assert_eq!(s["hooks"]["PreToolUse"].as_array().map(Vec::len), Some(1));
        }
    }
}
