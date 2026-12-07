# 0109: Subagents leave the session to its agent

2026-12-07 · accepted

## Context

An agent can start subagents with Claude Code's Agent tool. They run in
the same sandbox, read the same `~/.claude/CLAUDE.md`, and with it the
`~/AGENTS.md` that tells the session's agent to name the session as soon
as it understands the task and to record a retrospective before it ends
its turn. Nothing there said those lines were for the session's agent
alone, so subagents followed them. Carl Oscar's session ran four trial
agents with the Agent tool: one renamed the session after the trial's
task, and two recorded retrospectives, which fctl showed under Carl
Oscar's name like the agent's own (fctl#684).

The sandbox's `fctl` couldn't tell them apart either: a subagent's Bash
commands run with exactly the environment of the agent's, and talk to the
same session socket. Claude Code does tell hooks: their input has the
subagent's `agent_id` for its tool calls, and none for the agent's own.

## Decision

- **`~/AGENTS.md` says so.** A subagent does the task its agent gave it,
  leaves the session to that agent, and says in its report what it would
  have done. A review session's file says the same of its review.
- **A hook marks a subagent's commands.** fctl-agent adds a PreToolUse
  hook for Bash to Claude's user settings, after the image's own hooks:
  `fctl-agent subagent-hook`, which for a subagent's command answers with
  the same command after `export FCTL_SUBAGENT=<agent_id>`. It decides no
  permission, and leaves every other call as it is.
- **`fctl` refuses there what speaks for the session**
  (`SessionRequest::speaks_for_session`): naming it, publishing, memory
  notes, retrospectives, questions, resolving threads, reading or posting
  in its Slack thread (`fctl slack thread` marks what's new as read, for
  the agent), a review and its summary. Other reads, tickets, the
  autopilot's API and identity tokens serve a subagent's work, and go on.

## Consequences

- A subagent that follows its instructions can no longer rename the
  session or record a retrospective, a note or a question in its name.
  It isn't a boundary: a subagent that unsets the variable gets through,
  as would one that reaches the socket some other way, and a repository
  whose settings turn hooks off goes without the mark.
- It needs an fctl-agent and a sandbox `fctl` from this release; custom
  images with an older `fctl` have only the instructions.
- Every Bash call starts the hook, a few milliseconds each.
- Records still don't say which agent made them: there is only one that
  may.
