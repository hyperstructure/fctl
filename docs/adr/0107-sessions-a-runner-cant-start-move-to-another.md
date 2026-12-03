# 0107: Sessions a runner can't start move to another

2026-12-02 · accepted

## Context

A workspace with two runners, one of them broken, lost every session the
broken one took. The host took the session, then couldn't make its
sandbox, and failed it: an image of the organization's own that the
runner's registry credentials don't cover ("ghcr.io/acme/agent:1 is not on
this host and can't be pulled: … unauthorized"), a Docker that left the
helper container keeping the sandbox off the cloud's metadata service
hanging for a minute, a disk that was full. The other runner could have
run each of them. The person had to resume each one, and FleetDO could
send the resume to the broken runner again.

FleetDO already queued a session again when a host declined it (it
retires, or doesn't run the session's image), up to five attempts, and
when a host handed one back because its driver stopped being ready
([ADR 0077](0077-sessions-wait-for-a-runner-whose-driver-is-ready.md)).
But a decline could go back to the same runner, and a sandbox that
failed for any other reason failed its session.

## Decision

Carl Oscar asked that the control plane try the session on another runner
when one can run it, so that a broken runner heals around itself:

- **The host hands back what it can't start.** Whatever keeps it from
  making or starting the sandbox (pulling or building the image,
  creating or starting the sandbox, putting fctl-agent in, keeping it off
  the cloud's metadata service, starting fctl-agent) hands the session
  back, declining it in a second `StartResult` with the reason, as for a
  driver that isn't ready but without `unready`. The host doesn't tell
  what is the runner's fault from what is the session's: an image that
  exists nowhere fails on every runner, and the attempts bound that.
- **FleetDO doesn't send it back there.** Each runner that declines a
  session, or hands it back, for anything but its driver, is kept with
  its reason (`queue.tried`, `assignments.tried`), and dispatch passes
  over it until the session starts. A new start (a message, a resume)
  forgets them: the runner may be fixed by then. A driver that isn't
  ready still gets the session back once it is, where its sandbox is. A
  runner that declines it because it is full or low on disk
  (`schedule::passes`), which FleetDO learns only from heartbeats, isn't
  kept either: the session tries again in a while, as after a decline for
  the driver, rather than fail in a workspace with one runner.
- **It fails once no other runner could run it now.** Of the runners
  online, if none it hasn't tried could take it however long it waited
  (none runs the workspace's sessions for its person, has its labels,
  runs its image or gives its size), it fails at once, naming each runner
  it tried and why. It waits for runners that are busy, drain, are low on
  disk or whose driver isn't ready, saying where it couldn't start. It
  doesn't wait for runners that are offline: a session that waited for a
  runner that may never come back would hold its schedule's or its
  autopilot's next run, and a person sees nothing to fix until it fails.
- **Five attempts in all.** Each try counts towards the five a session
  gets, as declines did, so a project whose image no runner can pull
  fails after five runners of a large pool, not all of them.

## Consequences

- In a workspace with a broken runner and a working one, sessions the
  broken one takes start on the other, a few seconds later, and their
  transcripts say why the first couldn't. A workspace with one runner
  sees the same failure as before, naming the runner.
- A project whose image, or build, fails everywhere is tried on up to
  five runners before it fails, each pulling or building it once; its
  reason names them, once when they all said the same.
- A resume that the runner with its sandbox can't start goes elsewhere,
  from its snapshot when it has one, rather than failing.
- Hosts of 0.40.0 and earlier still fail such sessions: they report the
  end of the run rather than hand it back.
- Failures inside the sandbox, once fctl-agent runs (a clone that fails,
  a setup script, Claude Code too old in the image), still fail the
  session: they are the agent's to report, and most would fail on any
  runner.
