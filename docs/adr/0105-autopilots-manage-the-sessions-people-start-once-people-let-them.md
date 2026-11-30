# 0105: Autopilots manage the sessions people start, once people let them

2026-11-30 · accepted (experimental)

## Context

An autopilot works through sessions of its own, its crew: fctl wakes it
as one ends a turn, asks something or fails, tells it what each said and
what people wrote to it, and it messages them, resumes them and sees
their pull requests merged
([ADR 0080](0080-autopilots-run-a-project-on-their-own-through-the-api-their-session-relays.md)).
The sessions people start in its places were theirs alone: its brief
listed those at work and those with a pull request open, and it asked
people before it helped get one merged, with a session of its own, but
it never heard of them as they moved on, nor wrote to them.

Carl Oscar asked for a team to run an autopilot and start sessions of
its own beside it, which the autopilot then knows of, messages and hears
from, as it does the sessions it started: so that it helps each get its
pull request merged and deployed, as it does its own work. Those
sessions are people's, though: they run on their Claude subscriptions,
the people who started them steer them, and nobody wanted an autopilot
writing to sessions it didn't start without a choice to.

## Decision

- **A power, people's to choose.** Managing people's sessions is one of
  an autopilot's powers (`others`, *Manage people's sessions*, `fctl
  autopilot set --powers …,others`), which a new autopilot goes without,
  unlike the others, and `--powers all` leaves out. It is set beside what
  else it may do, and gates what it may do to those sessions as the other
  powers gate the API, rather than being a setting of its own. Giving it,
  by someone other than its owner, runs it on their subscription unless
  its owner keeps it, as changing its check-in does: it wakes for each of
  their sessions then.
- **Which sessions.** Those people started (no autopilot role) in its
  places, but review agents' and archived ones; another autopilot's own
  sessions and crew stay that autopilot's. Each has one manager at most
  (`autopilots::manager_of`): its project's own autopilot while it isn't
  off and has the power, else its workspace's, while it has it and the
  project isn't archived. Which autopilot manages a session is read from
  D1 as it matters (the session moves on, its pull request merges, the
  autopilot writes to it), not kept with the session, so that giving or
  taking the power counts at once, for sessions already at work too.
- **As its own: it hears from them.** SessionObject tells the autopilot
  that manages one as it ends a turn, asks something or fails, by the
  same rules as for its crew (`ap::crew_wakes`: not a turn that ended to
  wait for background work), and as a pull request of one that rests
  merges or closes; their merges' checks on the base branch wake it as
  its own do. Every session people start keeps for an autopilot what its
  agent said as its last turn ended, why it said nothing and people's
  latest messages to it, as crew sessions do, so that one that comes to
  be managed has them. Wakes (the reason `others`) and the brief list them
  apart from its own, with who started each.
- **It writes to them, and no more.** It messages them (with files) and
  resumes one that failed, as its owner, marked as the autopilot's; one
  it resumes carries on on its people's Claude connection, as one a
  message resumes does. It never interrupts, stops, renames or archives
  one, and leaves one its people stopped to them, writing to it no more,
  as a message would start it again: those stay their people's to do. They count toward none of its limits, so its messages
  to them are never held for room.
- **Their people's word wins.** Its briefing has it see their pull
  requests up to date, conflicts resolved, checks passing, then merged
  (with the merge power, by the session itself, unless its people said
  they merge it; else by asking people) and shipped, and says that what
  the person who started one asks of it wins over what it asks. Their
  agents hear so too: a session whose sandbox starts while an autopilot
  manages it has a line in its system prompt (`SessionSpec.managed_by`),
  and in one that started before, each of the autopilot's messages says
  which autopilot wrote it, what it is, and that its people's word wins.
  Notifications go to those who follow the session, as before.

## Consequences

- A team can start sessions by hand, from Slack, Linear or a schedule,
  and have the autopilot see each through to merged and shipped, in
  order with its own work.
- An autopilot with the power spends its owner's plan on a wake for each
  of people's sessions that moves on, and its messages spend the plans of
  the people who started them: both are the choice of whoever gives it
  the power.
- Prompt injection that reaches an autopilot with the power can write to
  people's sessions in its places, as its owner, within a maintainer's
  role; it still can't stop or change them. Their agents take what their
  people asked over what the autopilot writes.
- Older hosts and fctl-agents leave `managed_by` out, and their agents
  see the autopilot's messages as `The autopilot wrote:` without saying
  more. Older CLIs show the power as `other`.
- D1 keeps what people's sessions said and heard for autopilots in the
  sessions' rows (`said`, `heard`, `silence`), excerpts of what their
  transcripts hold, deleted with them.
