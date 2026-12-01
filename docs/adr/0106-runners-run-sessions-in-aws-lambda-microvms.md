# 0106: Runners run sessions in AWS Lambda microVMs

2026-12-01 · accepted

## Context

A runner is a machine: sessions take its CPUs and memory while they
wait as much as while they work, and a workspace that wants more of them
runs more machines, or a group of them that grows and shrinks
([Runners in your cloud](../runners-in-your-cloud.md)). Most of a
session's life is waiting, though: for its people to reply, for CI to
finish, for a review.

AWS Lambda microVMs are Firecracker microVMs that Lambda runs in an AWS
account: started from an image in milliseconds, suspended with their
memory and disk kept (paying only for the snapshot's storage), resumed
in about a second, and ended 8 hours after they started at the latest.
Each one has an endpoint, which reaches a port of the microVM with a
token of the account's, WebSockets included.

Carl Oscar asked for a workspace to run its sessions in microVMs in its
own AWS account, managed by an fctl host on a machine that may manage
them, with the image, execution role, egress connector, size and the
rest chosen per workspace; for a session's microVM to suspend 90
seconds (by default) after its turn ended with no background task
running, never while it works; to be let go after 60 minutes suspended
(by default), long enough for CI to report; for anything that comes for
the agent to resume it, or, once it went, to carry the session on in a
new one from its snapshot; and for warm microVMs, started then
suspended, that any kind of session takes as it starts. Most workspaces
won't use them, so they come beside runners rather than instead of
them, unless a workspace makes them its sessions' first choice.

## Decision

- **A driver, `lambda`, on one host.** The host runs anywhere that may
  manage the account's microVMs (an instance's or a task's role, keys,
  or a role it assumes) and drives them through Lambda's API and each
  microVM's endpoint. It is a runner like any other to the control
  plane: one machine, one host, one runner, whose capacity is how many
  microVMs it may have. The control plane never talks to AWS, and needs
  no credentials of the workspace's.
- **Settings in the control plane.** People who manage the runner set
  its microVMs' image, size, roles, network and whiles on its Runners
  tab or with `fctl runners microvms set`; FleetDO hands them to the
  host, which keeps them. Hosts of many machines would otherwise each
  need the same `host.toml`, and changing a whole workspace's microVMs
  would mean editing files on a machine.
- **fctl-agent is the microVM's program.** The image's command is
  `fctl-agent microvm-serve`, which answers Lambda's lifecycle hooks
  and serves the host the same exec protocol as the Firecracker driver's
  vsock, over a WebSocket through the microVM's endpoint, only with a
  key the host gave the microVM as it started. The host doesn't need to
  reach a network of the microVM's, and the rest of the host (attaching,
  delivering, snapshots, diffs) is unchanged.
- **fctl builds the image, or the workspace names one.** From the
  host's sandbox image and fctl-agent, in a bucket of the workspace's,
  with a build role of its own; again as fctl updates. A workspace with
  an image of its own names it instead.
- **Suspended as idle, not stopped.** A session's status doesn't change
  as its microVM suspends: it waits, as any idle session does, and a
  message resumes it as it was, its processes and all. Before it
  suspends, its agent saves the session's snapshot, so that a microVM
  Lambda loses, or that goes, costs the session nothing but its
  processes. People see that it is suspended, beside its status, and
  what a message does.
- **Let go into a snapshot.** After its while suspended, or as Lambda's
  8 hours near, the host lets the microVM go and the session stops,
  saying why; a message carries it on in a new microVM, from its
  snapshot, as a session resumed on another runner does
  ([ADR 0096](0096-sessions-keep-their-conversation-in-encrypted-snapshots.md)).
- **A warm pool on the same host.** Its warm microVMs are suspended
  microVMs of no session, which the first session to start takes,
  whatever its kind; the host starts others to keep their number.
- **First, if a workspace says so.** A runner whose settings say
  `first` takes the sessions any of the workspace's runners could run
  before the others, while it has room, so that a workspace makes
  microVMs its preferred way without giving up its other runners.

## Consequences

- A workspace with microVMs pays for sessions while they work and for
  their snapshots while they wait, rather than for machines.
- A suspended session isn't using its runner's capacity: the scheduler
  doesn't count it, and a runner at its limit lets the longest-suspended
  session's microVM go for a new session.
- What runs in a session's sandbox stops as its microVM suspends:
  servers and watchers an agent started in the background count as
  background tasks and keep it running, but processes started outside
  Claude Code's tasks, which fctl doesn't see, are frozen until a
  message resumes the microVM, and gone after the let-go.
- Agents in a microVM can use its execution role's permissions: the
  settings' copy says so, and there is none by default.
- The microVMs' state lives with the host, in its data directory: a
  host whose data directory is lost loses track of its microVMs. Lambda
  ends a suspended one by itself 10 minutes after the host would have
  let it go, and any other at its 8 hours; their sessions resume from
  their snapshots.
- `cargo xtask dev --microvms` runs a stand-in for Lambda, so the whole
  path, the warm pool, suspends, resumes and let-gos, runs locally
  without AWS.
