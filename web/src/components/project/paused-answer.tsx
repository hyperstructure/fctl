// What an answer to a paused autopilot's ask does. While it's paused, fctl wakes it no more, so an
// answer, a secret or a no waits unheard until someone resumes it: an autopilot that paused itself to
// wait for people waits for just that. So, as a message to its session does (paused-pilot.tsx),
// answering asks first, in the same pink card, under the answer: wake it with the answer (first, and
// focused: ⌘↩, then ↩, wakes it), which resumes it as the answer goes
// (`AnswerAutopilotAskRequest.wake_autopilot`), or answer and leave it paused. Each answer asks
// afresh: people answering three asks may wake it only with the last.

import { runsOnWhenWoken } from "@/components/session/paused-pilot";
import { WaysCard } from "@/components/session/ways";
import { AutopilotIcon, toast } from "@/components/ui";
import type * as G from "@/gen";
import { paused as pausedOf } from "@/lib/autopilot";
import { useMe } from "@/lib/queries";

/** What people send to what it asks: an answer, a secret, or a no. */
export type Reply = "answer" | "secret" | "decline";

/** Whether a reply to what `a` asks asks first whether to wake it: paused, for those who steer it. */
export function asksToWake(a: Pick<G.Autopilot, "state" | "can">): boolean {
  return a.state === "paused" && a.can.steer;
}

/** Each reply's ways, and what follows each. */
const WORDS: Record<
  Reply,
  { wake: string; not: string; woken: string; itself: string; unwoken: string; back: string; held: string }
> = {
  answer: {
    wake: "Wake the autopilot and answer",
    not: "Answer without waking the autopilot",
    woken: "The autopilot resumes and takes your answer up at once, with what happened while it was paused.",
    itself: "The autopilot resumes and takes your answer up at once, as what it waited for.",
    unwoken: "The autopilot stays paused, and hears your answer once someone resumes it.",
    back: "your answer",
    held: "While the autopilot is paused, fctl doesn't wake it, not even for an answer.",
  },
  secret: {
    wake: "Wake the autopilot and save the secret",
    not: "Save without waking the autopilot",
    woken: "The autopilot resumes and hears at once that the secret is set, never what it is.",
    itself: "The autopilot resumes and hears at once that the secret is set, as what it waited for.",
    unwoken:
      "The secret is saved, and the autopilot stays paused: it hears that the secret is set once someone resumes it.",
    back: "the secret",
    held: "The secret is saved either way. While the autopilot is paused, fctl doesn't wake it to hear that the secret is set.",
  },
  decline: {
    wake: "Wake the autopilot and decline",
    not: "Decline without waking the autopilot",
    woken: "The autopilot resumes and hears your no at once, and finds another way or leaves that part.",
    itself: "The autopilot resumes and hears your no at once, and finds another way or leaves that part.",
    unwoken: "The autopilot stays paused, and hears your no once someone resumes it.",
    back: "declining",
    held: "While the autopilot is paused, fctl doesn't wake it, not even for a no.",
  },
};

/**
 * Asks, under a reply to what the paused autopilot `a` asks, whether it wakes it: wake it (first,
 * and focused: Enter again sends it so) or send it without waking it. Escape, or ×, goes back to
 * the reply, as it was.
 */
export function WakeOrNot({
  a,
  reply,
  nudge,
  sending,
  onWake,
  onNot,
  onClose,
}: {
  a: G.Autopilot;
  reply: Reply;
  /** Changes as people send again while it asks: the focus comes back to it. */
  nudge?: number;
  /** How the reply is on its way. */
  sending?: "wake" | "not";
  onWake: () => void;
  onNot: () => void;
  onClose: () => void;
}) {
  const me = useMe().data?.user.id;
  const p = pausedOf(a);
  const w = WORDS[reply];
  const runsOn = runsOnWhenWoken(a, me);
  return (
    <div className="mt-2.5">
      <WaysCard
        tone="pink"
        icon={<AutopilotIcon className="size-4" />}
        eyebrow="The autopilot is paused"
        title={`${p.who}${p.when ? ` ${p.when}` : ""}`}
        nudge={nudge}
        back={w.back}
        onClose={onClose}
        ways={[
          {
            key: "wake",
            primary: true,
            disabled: !!sending,
            busy: sending === "wake",
            onClick: onWake,
            title: w.wake,
            line: [p.itself ? w.itself : w.woken, runsOn].filter(Boolean).join(" "),
          },
          {
            key: "not",
            disabled: !!sending,
            busy: sending === "not",
            onClick: onNot,
            title: w.not,
            line: w.unwoken,
          },
        ]}
      >
        {p.reason && (
          <blockquote className="mb-1.5 border-l-2 border-pink/40 pl-2.5 text-ink-2 [overflow-wrap:anywhere]">
            <span className="line-clamp-3">{p.reason}</span>
          </blockquote>
        )}
        <p>{w.held}</p>
      </WaysCard>
    </div>
  );
}

/** The line under an answer's box while the autopilot is paused: when it hears it, and how it can now. */
export function PausedHint({ more }: { more?: string }) {
  return (
    <span className="flex min-w-0 items-start gap-1.5">
      <AutopilotIcon className="mt-px size-3 shrink-0 text-pink" />
      <span>
        <span className="text-ink-3">The autopilot is paused,</span> so it hears your answer once resumed:
        sending asks whether to wake it now.
        {more && ` ${more}`}
      </span>
    </span>
  );
}

/**
 * Says what a reply did, as the autopilot `x` it came back with stands: `done` ("Answered", "Sent
 * shop#41 the file", "Declined"), then whether it hears now (`hears` while it's on), woke, or waits
 * for a resume. `wake` asked to wake it: one still paused after all didn't.
 */
export function sayHeard(x: G.Autopilot, wake: boolean, done: string, hears = "the autopilot hears now") {
  if (x.state === "on")
    toast(wake ? `${done}, and woke the autopilot: it takes this up now` : `${done}: ${hears}`);
  else if (x.state === "paused" && wake)
    toast(`${done}, but the autopilot is still paused: resume it to wake it`, "error");
  else if (x.state === "paused") toast(`${done}: the autopilot hears once it's resumed`);
  else toast(done);
}
