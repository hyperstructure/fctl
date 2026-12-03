# 0108: Sessions don't wait for a runner that went silent

2026-12-03 · accepted

## Context

A runner on a laptop that went to sleep kept its control connection open:
nothing closed it, and nothing came through it. FleetDO counted a runner
online for as long as its socket was open, so for that laptop it did for
as long as anyone watched. The runners list said "online" 11 minutes
after its last heartbeat. Dispatch passed it over only because it never
answered. And the ten minutes after which a runner that went away loses
its sessions never began counting. SessionDO already counted an uplink
that went quiet for a minute as away, for the session page, but FleetDO,
which decides, didn't.

An autopilot's own session was on that laptop. A follow-up woke the
autopilot, and the wake went to that session, as it rested between its
turns, and stayed in its outbox. *Stop* sent the host a stop it never got,
and the session stayed "Stopping". *Hand off to a fresh session* waited for
the session's turn to end, which it never did. Carl Oscar asked that the
autopilot carry on, seamlessly, on a runner that can be reached.

## Decision

- **A runner silent for a minute is offline.** Once FleetDO has heard
  nothing from a runner for a minute (four 15-second heartbeats, as
  SessionDO's uplinks), it counts the runner offline as of when it last
  heard from it, as if its connection had closed then, and closes the
  connection. A host that comes back says hello on a new one, and its
  sessions are reconciled with what was decided meanwhile. Runners'
  heartbeats notice each other's silence, and the alarm ticks while any
  session is assigned, for a runner that goes silent alone.
- **A stop doesn't wait for a runner that is offline.** A session someone
  stops then stops at once, as it did when the socket had closed. One
  whose stop was on its way as the runner went stops once the runner has
  been offline a minute, rather than ten. Its host stops the sandbox if
  it comes back.
- **An autopilot's own session doesn't wait either.** Once its runner has
  been offline a minute, and another runner online would run it, a wake
  moves it, whatever it was doing, waiting for a message or mid-turn
  (`fctl_domain::autopilot::stranded`). fctl stops it and starts a fresh
  session on another runner, as it does off a runner that drains. A hand-off
  people ask for doesn't wait for its turn to end. A wake that reached the
  session in the minute before FleetDO knew, or a person's message to it
  after, wakes the autopilot again, with the new wake reason `away`. A
  turn cut off, which nothing else would wake it for, wakes it once the
  ten minutes have stopped the session.
- **Other sessions keep the ten minutes**, as their conversation is in the
  sandbox on that runner, which may come back. Messages sent to them
  meanwhile now resume them on another runner once the ten minutes are
  up, rather than wait for one more message.
- **People can move a session off its runner** (`fctl move`, *Move to
  another runner*). A laptop with its lid closed wakes for a moment now
  and then, says hello and sleeps again: it is online for those moments,
  which keeps its sessions from stopping, but gets no further with them,
  and a stop sent to it isn't carried out. The move doesn't wait for it:
  FleetDO keeps the session off that runner until it has started on
  another, asks a runner online to stop it first, for a minute at most,
  so that its agent saves a snapshot, and lets one offline go at once.
  A second stop, a minute after a first that wasn't carried out, lets go
  of the runner too, rather than leave the session "Stopping".

## Consequences

- A laptop that sleeps shows as offline within a minute, and its
  sessions stop ten minutes after its last heartbeat, as they did for a
  runner whose connection closed.
- An autopilot whose runner went away carries on elsewhere within about a
  minute of something waking it. It starts from its plan, log and files,
  without the conversation of the session it leaves, which `fctl logs`
  still shows.
- A host stalled for a minute (a frozen process, a network that drops
  everything for a minute) is offline for that while. It reconnects as
  soon as it can, and its sessions carry on there, but an autopilot woken
  meanwhile has moved on, and stops the one it left once the host is back.
- FleetDO's alarm ticks every 30 seconds while any session runs, rather
  than only while one waits or a runner is offline.
- A session moved off a runner whose agent saved no snapshot of its last
  run starts again from its branch with a new conversation, as one does
  after ten minutes away: what it hadn't pushed stays on that runner,
  whose host removes it with its other stopped sandboxes.
