// The session a paused autopilot works in, at its message box. While an autopilot is paused, its
// agent's `fctl` reaches nothing, so a message there reaches the agent alone: it can't start or
// steer sessions, or keep the plan and log, and does the work in that one session itself ("Because
// the autopilot is paused, fctl won't let me start a session or update the plan and log, so I'm
// doing it directly in this session."). An autopilot often pauses itself to wait for people, and
// what they send next is what it waited for. So above the box a line says it is paused, and a
// message asks first, in a card over the box: wake it with the message (first, and focused), which
// resumes it as the message goes (`SendMessageRequest.wake_autopilot`), or send it without waking
// it. Once sent without, the page asks no more until the reader leaves.

import { useAutopilot, useNow } from "@/components/project/autopilot";
import { AutopilotIcon } from "@/components/ui";
import type * as G from "@/gen";
import { type Paused, pausedHere, paused as pausedOf, sentence } from "@/lib/autopilot";
import { keys, queryClient, useMe } from "@/lib/queries";
import { WaysCard } from "./ways";

/** A paused autopilot's own session, at its message box: what the box needs to ask. */
export interface PausedPilot {
  autopilot: G.Autopilot;
  /** Who paused it, when and why. */
  paused: Paused;
  /** Why the reader can't wake it with a message, when they can't. */
  blocked?: string;
  /** Whose Claude subscription it runs on once woken, when the reader should know: a sentence. */
  runsOn?: string;
}

/** The paused autopilot `session` is the session of, while it works in it. */
export function usePausedPilot(session: G.Session | undefined): PausedPilot | undefined {
  const pilot = session?.autopilot?.role === "pilot";
  const a = useAutopilot(session?.autopilot?.project_slug ?? "", pilot).data;
  const me = useMe().data?.user.id;
  useNow(60_000);
  if (!a || !session || !pilot || !pausedHere(a, session.id)) return;
  return {
    autopilot: a,
    paused: pausedOf(a),
    blocked: wakeBlocked(a, session.status),
    runsOn: runsOnWhenWoken(a, me),
  };
}

/** Why the reader can't wake `a` with a message to its session, of `status`, when they can't. */
export function wakeBlocked(
  a: Pick<G.Autopilot, "can" | "scope">,
  status: G.SessionStatus | undefined,
): string | undefined {
  if (!a.can.steer)
    return a.scope === "workspace"
      ? "Only the workspace's admins resume its autopilot: ask one of them to wake it."
      : "Only the project's maintainers and owners resume its autopilot: ask one of them to wake it.";
  if (status === "failed")
    return "This session failed: resume the autopilot from its details, and fctl starts it a fresh session.";
}

/**
 * Whose Claude subscription `a` runs on once the reader (`me`) wakes it, when it isn't theirs
 * already: as resuming it does on its tab.
 */
export function runsOnWhenWoken(
  a: Pick<G.Autopilot, "owner" | "keep_owner">,
  me: G.UserId | undefined,
): string | undefined {
  if (!me || a.owner?.id === me) return;
  if (a.keep_owner && a.owner) return `It runs on ${a.owner.name}'s Claude subscription, as they keep it.`;
  return "From now on it runs on your Claude subscription.";
}

/** Who paused it, when and why, in a sentence: "It paused itself 2 minutes ago: Waiting for the keys." */
export function pausedSaid(p: Paused): string {
  return `${p.who}${p.when ? ` ${p.when}` : ""}${p.reason ? `: ${sentence(p.reason)}` : ""}`;
}

/** What changed once a message woke it: its tab, its mark in the lists, its details. */
export function refreshAutopilot(a: Pick<G.Autopilot, "project_id" | "project_slug">) {
  void queryClient.invalidateQueries({ queryKey: keys.autopilot(a.project_id) });
  void queryClient.invalidateQueries({ queryKey: keys.autopilot(a.project_slug) });
  void queryClient.invalidateQueries({ queryKey: keys.projects });
  void queryClient.invalidateQueries({ queryKey: ["project"] });
}

/** The line above the message box: the autopilot is paused, and a message can wake it. */
export function PausedLine({ to }: { to: PausedPilot }) {
  return (
    <span className="animate-fade flex min-w-0 items-center gap-1.5 text-ink-3">
      <AutopilotIcon className="size-3 shrink-0 text-pink" />
      <span className="shrink-0">The autopilot is paused</span>
      <span className="truncate text-ink-4">
        {to.blocked ? "· it acts again once someone resumes it" : "· your message can wake it"}
      </span>
    </span>
  );
}

/**
 * Asks before a message goes to the session of a paused autopilot: wake it and send (first, and
 * focused: Enter again sends it so), or send without waking it. Escape, or ×, goes back to the
 * message, as it was.
 */
export function PausedCard({
  to,
  nudge,
  sending,
  resume,
  onWake,
  onHere,
  onClose,
}: {
  to: PausedPilot;
  /** Changes as people send again while it asks: the focus comes back to it. */
  nudge?: number;
  /** How the message is on its way. */
  sending?: "wake" | "here";
  /** Sending it without waking resumes this failed session. */
  resume?: boolean;
  onWake: () => void;
  onHere: () => void;
  onClose: () => void;
}) {
  const p = to.paused;
  const wake = to.blocked
    ? to.blocked
    : [
        p.itself
          ? "It resumes and takes your message up as the autopilot, as what it waited for: it plans, starts and steers sessions, and hears what happened while it was paused."
          : "It resumes and takes your message up as the autopilot: it plans, starts and steers sessions, and hears what happened while it was paused.",
        to.runsOn,
      ]
        .filter(Boolean)
        .join(" ");
  return (
    <WaysCard
      tone="pink"
      icon={<AutopilotIcon className="size-4" />}
      eyebrow="The autopilot is paused"
      title={`${p.who}${p.when ? ` ${p.when}` : ""}`}
      nudge={nudge}
      onClose={onClose}
      ways={[
        {
          key: "wake",
          primary: true,
          disabled: !!to.blocked || !!sending,
          busy: sending === "wake",
          onClick: onWake,
          title: "Wake it and send",
          line: wake,
        },
        {
          key: "here",
          disabled: !!sending,
          busy: sending === "here",
          onClick: onHere,
          title: resume ? "Resume here without waking it" : "Send without waking it",
          line: "This session's agent takes it up on its own, and the autopilot stays paused.",
        },
      ]}
    >
      {p.reason && (
        <blockquote className="mb-1.5 border-l-2 border-pink/40 pl-2.5 text-ink-2 [overflow-wrap:anywhere]">
          <span className="line-clamp-3">{p.reason}</span>
        </blockquote>
      )}
      <p>
        While it's paused, this session's agent can't start or steer sessions, or keep the plan and log: it
        would take your message up on its own, here.
      </p>
    </WaysCard>
  );
}
