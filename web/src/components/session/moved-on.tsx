// An earlier session of an autopilot's own, at its message box. A fresh session of its own takes
// over after 12 hours (or past its handoff size, as people ask, or as the runner that keeps its
// sandbox drains or is gone), and from then on the earlier one's agent no longer acts as the
// autopilot: its `fctl` reaches nothing, so a message there gets the work done in that session
// alone, rather than planned and handed to sessions. Above the box a line says where the autopilot
// works now, and a message asks first, in a card over the box: send it there, and go with it, or
// here anyway. Once sent here anyway, the page asks no more. While the autopilot is paused, sending
// it there wakes it too, for those who steer it (paused-pilot.tsx).

import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useAutopilot, useNow } from "@/components/project/autopilot";
import { AutopilotIcon, toast } from "@/components/ui";
import type * as G from "@/gen";
import { ApiFailure, api } from "@/lib/api";
import { movedOn, sessionWord } from "@/lib/autopilot";
import { cn } from "@/lib/cn";
import { agoShortWords, stamp } from "@/lib/format";
import { keys } from "@/lib/queries";
import type { SentFiles } from "./attachments";
import { refreshAutopilot } from "./paused-pilot";
import { WaysCard } from "./ways";

/** Where the autopilot works now, for an earlier session of its own: what its message box needs. */
export interface MovedOn {
  /** The session it works in now. */
  session: G.AutopilotSession;
  /** The autopilot is paused: it acts again once someone resumes it. */
  paused: boolean;
  /** Paused, and the reader steers it: the message there resumes it. */
  wakes: boolean;
  /** How that session stands, beside its dot. */
  word: ReturnType<typeof sessionWord>;
  /** Why the message can't go there, when it can't; until that session loads, the reader may try. */
  blocked?: string;
  /** Sends the message there, then goes there. */
  send: (text: string, files: SentFiles) => Promise<void>;
}

/** Where the autopilot works now, when `session` is an earlier session of its own. */
export function useMovedOn(session: G.Session | undefined): MovedOn | undefined {
  const navigate = useNavigate();
  const pilot = session?.autopilot?.role === "pilot";
  const a = useAutopilot(session?.autopilot?.project_slug ?? "", pilot).data;
  const to = pilot && session ? movedOn(a, session.id) : undefined;
  // Whether the reader may write there; the page it goes to has it at once.
  const there = useQuery({
    queryKey: keys.session(to?.id ?? ""),
    queryFn: () => api.session(to?.id ?? ""),
    enabled: !!to,
    staleTime: 30_000,
  });
  if (!a || !to) return;
  const paused = a.state === "paused";
  const wakes = paused && a.can.steer;
  return {
    session: to,
    paused,
    wakes,
    word: sessionWord(a),
    blocked: blockedOf(to, there.data?.role, there.error, paused),
    send: async (text, files) => {
      const r = await api.sendMessage(to.id, {
        text,
        client_id: `web-${Date.now().toString(36)}-moved`,
        attachments: files.attachments.map((f) => f.id),
        wake_autopilot: wakes || undefined,
      });
      for (const url of Object.values(files.previews)) URL.revokeObjectURL(url);
      if (r.woke_autopilot) refreshAutopilot(a);
      toast(
        r.woke_autopilot
          ? `Woke the autopilot in #${to.number} with your message`
          : `Sent to #${to.number}, where the autopilot works now`,
      );
      void navigate({ to: "/s/$id", params: { id: to.id } });
    },
  };
}

/** Why a message can't go to the session the autopilot works in now, when it can't. */
export function blockedOf(
  to: Pick<G.AutopilotSession, "status">,
  role: G.SessionRole | undefined,
  error: unknown,
  paused?: boolean,
): string | undefined {
  if (to.status === "failed")
    return paused
      ? "It failed: fctl starts the autopilot a fresh session once someone resumes it."
      : "It failed: fctl starts the autopilot a fresh session at its next wake.";
  if (error instanceof ApiFailure && (error.status === 403 || error.status === 404))
    return "You can't open that session, so you can't message it.";
  if (role && role !== "editor" && role !== "owner")
    return "You can follow it, but not message it: ask its owner for the editor role.";
}

/** The dot and word of how that session stands, in the status colors sessions have everywhere. */
const WORD_TONES = {
  accent: { dot: "bg-accent", word: "text-accent" },
  pink: { dot: "bg-pink", word: "text-pink" },
  ink: { dot: "bg-ink-4", word: "text-ink-3" },
  danger: { dot: "bg-danger", word: "text-danger" },
} as const;

/** The line above the message box: where the autopilot works now, a link there. */
export function MovedOnLine({ to }: { to: MovedOn }) {
  return (
    <span className="animate-fade flex min-w-0 items-center gap-1.5 text-ink-3">
      <AutopilotIcon className="size-3 shrink-0 text-amber" />
      <span className="shrink-0">The autopilot works in</span>
      <Link
        to="/s/$id"
        params={{ id: to.session.id }}
        title="Go to the session the autopilot works in now"
        className="shrink-0 rounded font-mono font-medium text-ink-2 underline decoration-ink-4/60 underline-offset-2 transition-colors hover:text-ink hover:decoration-ink"
      >
        #{to.session.number}
      </Link>
      <span className="truncate">now, not in this earlier session</span>
    </span>
  );
}

/**
 * Asks before a message goes to an earlier session of the autopilot's own: send it to the one it
 * works in now (first, and focused: Enter again sends it there), waking the autopilot when it is
 * paused and the reader may, or here anyway. Escape, or ×, goes back to the message, as it was.
 */
export function MovedOnCard({
  to,
  nudge,
  sending,
  resume,
  onThere,
  onHere,
  onClose,
}: {
  to: MovedOn;
  /** Changes as people send again while it asks: the focus comes back to it. */
  nudge?: number;
  /** Where the message is on its way to. */
  sending?: "here" | "there";
  /** Sending it here resumes this failed session. */
  resume?: boolean;
  onThere: () => void;
  onHere: () => void;
  onClose: () => void;
}) {
  const now = useNow(30_000);
  const n = `#${to.session.number}`;
  const there = to.blocked
    ? to.blocked
    : to.wakes
      ? "The autopilot is paused: it resumes, and takes your message up there as the autopilot. You go with your message."
      : to.paused
        ? "The autopilot is paused, and acts again once someone resumes it. You go with your message."
        : "The autopilot takes it up there, and you go with your message.";
  return (
    <WaysCard
      tone="amber"
      icon={<AutopilotIcon className="size-4" />}
      eyebrow="An earlier session of the autopilot"
      title={
        <>
          The autopilot works in <span className="font-mono">{n}</span> now
        </>
      }
      nudge={nudge}
      onClose={onClose}
      ways={[
        {
          key: "there",
          primary: true,
          disabled: !!to.blocked || !!sending,
          busy: sending === "there",
          onClick: onThere,
          title: to.wakes && !to.blocked ? `Wake it and send to ${n}` : `Send to ${n}`,
          meta: (
            <span className="flex min-w-0 items-center gap-1.5 text-[12px] font-normal text-ink-4">
              <span className={cn("size-1.5 shrink-0 rounded-full", WORD_TONES[to.word.tone].dot)} />
              <span className={WORD_TONES[to.word.tone].word}>{to.word.word}</span>
              <span className="truncate" title={stamp(to.session.started_at)}>
                · started {agoShortWords(to.session.started_at, now)}
              </span>
            </span>
          ),
          line: there,
        },
        {
          key: "here",
          disabled: !!sending,
          busy: sending === "here",
          onClick: onHere,
          title: resume ? "Resume here anyway" : "Send here anyway",
          line: "This session's agent takes it up on its own.",
        },
      ]}
    >
      This session's agent no longer acts as the autopilot: it can't start sessions or steer them, so it would
      take your message on alone.
    </WaysCard>
  );
}
