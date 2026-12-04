// A card over the message box that asks where, or how, a message goes before it does: an earlier
// session of an autopilot's own (moved-on.tsx), or the session of an autopilot that is paused
// (paused-pilot.tsx); and under an answer to what a paused autopilot asks, whether it wakes it
// (project/paused-answer.tsx). Its ways are full-width rows, each what it does over a line of what follows,
// with a round send arrow at its end. The first way that can go takes the focus as it opens and as
// people send again, so Enter, then Enter again, takes it; ↑↓ move between the ways, and Escape,
// or ×, goes back to the message as it was.

import { ArrowUp, X } from "lucide-react";
import { type KeyboardEvent, type ReactNode, useEffect, useId, useRef } from "react";
import { IconButton, Spinner } from "@/components/ui";
import { cn } from "@/lib/cn";

/** One way a message can go. */
export interface Way {
  key: string;
  /** What it does: "Send to #20", "Wake it and send". */
  title: string;
  /** Beside the title: how the session it goes to stands. */
  meta?: ReactNode;
  /** What follows. */
  line: ReactNode;
  /** The first, raised, its arrow in an ink circle as the composer's Send is. */
  primary?: boolean;
  disabled?: boolean;
  /** On its way. */
  busy?: boolean;
  onClick: () => void;
}

/** The card's colors: amber for caution, pink for an autopilot that is paused. */
const TONES = {
  amber: {
    card: "border-amber/30 bg-[linear-gradient(to_bottom,var(--c-amber-soft),transparent_70%)]",
    tile: "bg-amber-soft text-amber",
    eyebrow: "text-amber",
  },
  pink: {
    card: "border-pink/30 bg-[linear-gradient(to_bottom,var(--c-pink-soft),transparent_70%)]",
    tile: "bg-pink-soft text-pink",
    eyebrow: "text-pink",
  },
} as const;

export function WaysCard({
  tone,
  icon,
  eyebrow,
  title,
  children,
  ways,
  nudge,
  back = "your message",
  onClose,
}: {
  tone: keyof typeof TONES;
  /** In the round tile at its start. */
  icon: ReactNode;
  eyebrow: ReactNode;
  title: ReactNode;
  /** What happened, and why it matters, under the title. */
  children: ReactNode;
  ways: Way[];
  /** Changes as people send again while it asks: the focus comes back to it. */
  nudge?: number;
  /** What Escape goes back to: "your message", "your answer". */
  back?: string;
  onClose: () => void;
}) {
  const titleId = useId();
  const textId = useId();
  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  // As it opens, and as people send again, the first way that can go has the focus.
  // biome-ignore lint/correctness/useExhaustiveDependencies: nudge is what brings it back.
  useEffect(() => {
    refs.current.find((b) => b && !b.disabled)?.focus();
  }, [nudge]);
  const onKey = (e: KeyboardEvent<HTMLElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      const open = refs.current.filter((b): b is HTMLButtonElement => !!b && !b.disabled);
      const at = open.indexOf(document.activeElement as HTMLButtonElement);
      const next = open[(at + (e.key === "ArrowDown" ? 1 : open.length - 1)) % open.length];
      if (!next) return;
      e.preventDefault();
      next.focus();
    }
  };
  const t = TONES[tone];
  return (
    <section
      role="alertdialog"
      aria-labelledby={titleId}
      aria-describedby={textId}
      onKeyDown={onKey}
      className={cn(
        "animate-rise rounded-2xl border bg-surface/95 p-4 shadow-[0_10px_40px_rgb(0_0_0/0.22)] backdrop-blur-xl",
        t.card,
      )}
    >
      <div className="flex items-start gap-3">
        <span className={cn("mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-full", t.tile)}>
          {icon}
        </span>
        <div className="min-w-0 flex-1">
          <p className={cn("text-[12px] font-medium", t.eyebrow)}>{eyebrow}</p>
          <h2 id={titleId} className="mt-1 text-[15px] leading-snug font-medium text-ink">
            {title}
          </h2>
          <div id={textId} className="mt-1 text-[13px] leading-relaxed text-ink-3">
            {children}
          </div>
        </div>
        <IconButton label="Keep editing" onClick={onClose} className="-mt-1 -mr-1.5 size-7 shrink-0">
          <X className="size-4" />
        </IconButton>
      </div>
      <div className="mt-3 flex flex-col gap-1.5 md:pl-10">
        {ways.map((w, i) => (
          <WayRow
            key={w.key}
            ref={(b) => {
              refs.current[i] = b;
            }}
            way={w}
          />
        ))}
      </div>
      <p className="mt-2.5 text-[11.5px] text-ink-4 max-sm:hidden md:pl-10">
        ↑↓ choose · ↵ send · esc back to {back}
      </p>
    </section>
  );
}

/** One way the message can go: what it does, a line of what follows, and the send circle. */
function WayRow({ way: w, ref }: { way: Way; ref: (b: HTMLButtonElement | null) => void }) {
  return (
    <button
      ref={ref}
      type="button"
      disabled={w.disabled}
      onClick={w.onClick}
      className={cn(
        "group flex w-full items-center gap-3 rounded-xl border px-3.5 py-2.5 text-left",
        "transition-[background-color,border-color,transform] duration-150 active:scale-[0.99] disabled:active:scale-100",
        w.primary
          ? "border-line-strong bg-raised hover:border-ink-4 focus-visible:border-ink-3"
          : "border-line hover:border-line-strong hover:bg-hover/60",
        w.disabled && !w.busy && "opacity-60",
      )}
    >
      <span className="min-w-0 flex-1">
        <span className="flex min-w-0 flex-wrap items-center gap-x-2.5 gap-y-0.5">
          <span className="text-[13.5px] font-medium text-ink">{w.title}</span>
          {w.meta}
        </span>
        <span className="mt-0.5 block text-[12.5px] leading-snug text-ink-3">{w.line}</span>
      </span>
      <span
        aria-hidden="true"
        className={cn(
          "flex size-7 shrink-0 items-center justify-center rounded-full transition-transform duration-200 ease-[var(--ease-spring)]",
          w.primary
            ? "bg-ink text-canvas group-enabled:group-hover:scale-105"
            : "border border-line-strong text-ink-3 group-enabled:group-hover:text-ink",
        )}
      >
        {w.busy ? <Spinner className="size-3.5" /> : <ArrowUp className="size-3.5" />}
      </span>
    </button>
  );
}
