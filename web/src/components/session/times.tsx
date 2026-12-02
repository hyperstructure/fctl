// When each line of the session's transcript came (turns.tsx), for a reader who goes back to see
// about when something happened. On a computer the times hang in the margin left of the rail: a
// line's time shows where its minute differs from the line's before it, which keeps the margin
// quiet through a busy minute, and the others show where the pointer rests on their line. The
// first time of a day has the day above it, and so does the transcript's first when that isn't
// today. Each says the moment in full, to the second, where the pointer rests on it. A phone has no
// margin: there the times wait past the right edge, and a finger that swipes the transcript left
// draws them all in, as Messages does; letting go slides them away. The looks are app.css's
// (`.row-time`).

import {
  createContext,
  type RefObject,
  useContext,
  useEffect,
  useLayoutEffect,
  useSyncExternalStore,
} from "react";
import { cn } from "@/lib/cn";
import { clockParts, day, exact } from "@/lib/format";

/** Where a row's first line starts: with its icon in the rail, or with text (the agent's words). */
export type FirstLine = "rail" | "text";

/**
 * When a line came. A row's (`at`) is placed at the middle of its first line once it is laid out
 * (`useTimesInPlace`); a step's (`step`) at the middle of its icon, which a run lays out the same
 * way each time: in a run that opened (`nested`), or after another line of a run.
 */
export function RowTime({
  ts,
  lead: leadOf,
  day: dayOf,
  at,
  step,
  after,
}: {
  ts: number;
  /** Its minute differs from the line's before it: it shows without a pointer on its line. */
  lead: boolean;
  /** The day it is on, where a new one starts. */
  day?: string;
  at?: FirstLine;
  step?: "nested" | "step";
  /**
   * The run its line follows, by its first step's key: `lead` and `day` go by that step, and
   * where the run shows steps of its own (`RunEnds`), by the last of them instead.
   */
  after?: string;
}) {
  const ends = useContext(RunEndsContext);
  const end = useSyncExternalStore(ends?.subscribe ?? noSubscribe, () =>
    after ? ends?.get(after) : undefined,
  );
  const lead = end === undefined ? leadOf : newMinute(ts, end);
  const dayLabel = end === undefined || newDay(ts, end) ? dayOf : undefined;
  const { before, period, after: rest } = clockParts(ts);
  return (
    <time
      dateTime={new Date(ts).toISOString()}
      title={exact(ts)}
      data-time={at}
      // A time that shows only under a pointer says nothing the time before it didn't.
      aria-hidden={lead ? undefined : true}
      className={cn("row-time", lead && "lead", step)}
    >
      {dayLabel && <span className="row-day">{dayLabel}</span>}
      {before}
      {period && <span className="row-period">{period}</span>}
      {rest}
    </time>
  );
}

/**
 * Which times lead, as rows go by in the order they show: one leads where its minute differs
 * from the row's before it. Rows with a time of their own already (people's messages, which open
 * turns) only set the minute (`saw`). The day goes with the first time of each day, and with the
 * first of all when that isn't today.
 */
export class Leads {
  private minute?: number;
  private day?: string;
  private run?: string;
  constructor(private readonly today = new Date().toDateString()) {}

  /**
   * What a row that came at `ts` shows: whether its time leads, the day it starts, and the run it
   * follows (`RowTime`'s `after`). A run's row (`run`, its first step's key) goes by its first step.
   */
  next(ts: number, run?: string): { lead: boolean; day?: string; after?: string } {
    const minute = Math.floor(ts / 60_000);
    const d = new Date(ts).toDateString();
    const lead = minute !== this.minute;
    const starts = d !== (this.day ?? this.today);
    const after = this.run;
    this.minute = minute;
    this.day = d;
    this.run = run;
    return { lead, day: starts ? day(ts) : undefined, after };
  }

  /** A row that says when it came itself. */
  saw(ts: number) {
    this.minute = Math.floor(ts / 60_000);
    this.day = new Date(ts).toDateString();
    this.run = undefined;
  }
}

/** Whether the line at `ts` comes in another minute than the line at `before`. */
export const newMinute = (ts: number, before: number | undefined) =>
  before === undefined || Math.floor(ts / 60_000) !== Math.floor(before / 60_000);

/** Whether the line at `ts` comes on another day than the line at `before`. */
export const newDay = (ts: number, before: number | undefined) =>
  before === undefined || new Date(ts).toDateString() !== new Date(before).toDateString();

/**
 * When the last step each run of a transcript shows came, by its first step's key: a run that
 * opens, or shows steps as they come or as find gets to them, has their times, and the line after
 * it goes on from the last. A run that shows none has none here: the line after it goes on from
 * the run's own line. Each run says what it shows as it changes (`Run` in tool.tsx).
 */
export class RunEnds {
  private ends = new Map<string, number>();
  private subs = new Set<() => void>();

  set(run: string, ts: number | undefined) {
    if (this.ends.get(run) === ts) return;
    if (ts === undefined) this.ends.delete(run);
    else this.ends.set(run, ts);
    for (const f of this.subs) f();
  }

  get = (run: string) => this.ends.get(run);

  subscribe = (f: () => void) => {
    this.subs.add(f);
    return () => {
      this.subs.delete(f);
    };
  };
}

/** The transcript's runs' ends (turns.tsx gives them): none for runs outside one. */
export const RunEndsContext = createContext<RunEnds | null>(null);

const noSubscribe = () => () => {};

/**
 * Puts the rows' times that came since the last render at the middle of their row's first line:
 * of its icon in the rail, or of its first line of text. A row keeps its first line where it is as
 * it changes, so each time is placed once, all of them after one layout of the page.
 */
export function useTimesInPlace(list: RefObject<HTMLElement | null>) {
  useLayoutEffect(() => {
    const times = list.current?.querySelectorAll<HTMLElement>("time[data-time]");
    if (!times) return;
    const due = [...times].filter((t) => t.dataset.placed !== t.dataset.time);
    if (!due.length) return;
    // All the measuring first, then all the placing.
    const ys = due.map((t) =>
      t.parentElement ? firstLineMiddle(t.parentElement, t.dataset.time) : undefined,
    );
    due.forEach((t, i) => {
      const y = ys[i];
      // Nothing laid out yet (a row that shows nothing for now): the next render tries again.
      if (y === undefined) return;
      t.style.setProperty("--time-y", `${y}px`);
      t.dataset.placed = t.dataset.time;
    });
  });
}

/** How far down `row` (px, from its padding box's top) the middle of its first line is. */
function firstLineMiddle(row: HTMLElement, at: string | undefined): number | undefined {
  if (at === "rail") {
    const icon = row.querySelector<HTMLElement>("[data-rail]");
    if (icon?.offsetParent) return offsetIn(icon, row) + icon.offsetHeight / 2;
  }
  // Its first text, which starts the first line of the block it is in.
  const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT, {
    acceptNode: (n) =>
      n.textContent?.trim() && !n.parentElement?.closest("time[data-time]")
        ? NodeFilter.FILTER_ACCEPT
        : NodeFilter.FILTER_REJECT,
  });
  let block = walker.nextNode()?.parentElement ?? null;
  while (block && block !== row && getComputedStyle(block).display.startsWith("inline")) {
    block = block.parentElement;
  }
  if (!block || block === row || !block.offsetParent) return undefined;
  const s = getComputedStyle(block);
  const line = Number.parseFloat(s.lineHeight) || Number.parseFloat(s.fontSize) * 1.2;
  const top = (Number.parseFloat(s.borderTopWidth) || 0) + (Number.parseFloat(s.paddingTop) || 0);
  return offsetIn(block, row) + top + line / 2;
}

/**
 * How far down `row`'s padding box `el`'s top is, as laid out: a row that rises as it comes is
 * placed where it lands, not where it is in the middle of rising.
 */
function offsetIn(el: HTMLElement, row: HTMLElement): number {
  let y = 0;
  for (let e: HTMLElement = el; e !== row; ) {
    y += e.offsetTop;
    const parent = e.offsetParent;
    if (!(parent instanceof HTMLElement) || !row.contains(parent)) {
      // Laid out against something outside the row: measured on the screen instead.
      return el.getBoundingClientRect().top - row.getBoundingClientRect().top - row.clientTop;
    }
    if (parent !== row) y += parent.clientTop;
    e = parent;
  }
  return y;
}

/** Below this width (Tailwind's `md`) the times wait past the right edge for a swipe. */
const NARROW = "(width < 48rem)";
/** How far a finger moves (px) before it swipes: less, and it taps. */
const SLOP = 10;
/** A finger that rests this long (ms) before it moves is selecting text. */
const HOLD = 350;
/** Past where every time shows, the transcript follows the finger this much of the way. */
const STRETCH = 0.25;

/**
 * Lets a finger on a phone swipe the transcript left to see when each line came: it follows the
 * finger as far as the times are wide, a little further with resistance, and slides back as it
 * lets go. Only sideways, and leftward: up and down still scroll, the browser's (`touch-action`,
 * app.css), and the drawer comes in from the left edge to the right. Not on what scrolls sideways
 * itself (code, diffs), nor on what takes typing.
 */
export function useTimeSwipe(list: RefObject<HTMLElement | null>) {
  useEffect(() => {
    const el = list.current;
    if (!el) return;
    const narrow = matchMedia(NARROW);
    const off = new AbortController();
    const on = { signal: off.signal, passive: true } as const;
    // The finger that touched, from where it pulls once it does, and how far the times are wide.
    let touch: { id: number; x: number; y: number; at: number } | undefined;
    let reach = 0;
    let pulling = false;

    const letGo = (clicked: boolean) => {
      touch = undefined;
      if (!pulling) return;
      pulling = false;
      el.dataset.swipe = "back";
      el.style.removeProperty("translate");
      el.style.removeProperty("--reveal");
      // The finger that swiped clicks nothing as it lets go. A swipe mostly brings no click at
      // all: the next touch's click is that touch's own.
      if (clicked) {
        const done = () => {
          clearTimeout(timer);
          window.removeEventListener("click", swallow, { capture: true });
          window.removeEventListener("pointerdown", done, { capture: true });
        };
        const swallow = (e: MouseEvent) => {
          e.preventDefault();
          e.stopPropagation();
          done();
        };
        window.addEventListener("click", swallow, { capture: true });
        window.addEventListener("pointerdown", done, { capture: true });
        const timer = setTimeout(done, 400);
      }
    };

    el.addEventListener(
      "pointerdown",
      (e) => {
        if (e.pointerType !== "touch" || !e.isPrimary || !narrow.matches) return;
        const target = e.target instanceof Element ? e.target : null;
        if (!target || takesTyping(target) || scrollsSideways(target, el)) return;
        touch = { id: e.pointerId, x: e.clientX, y: e.clientY, at: e.timeStamp };
      },
      on,
    );
    el.addEventListener(
      "pointermove",
      (e) => {
        if (!touch || e.pointerId !== touch.id) return;
        if (!pulling) {
          const dx = e.clientX - touch.x;
          const dy = e.clientY - touch.y;
          if (Math.hypot(dx, dy) < SLOP) return;
          if (-dx <= Math.abs(dy) || e.timeStamp - touch.at > HOLD) {
            touch = undefined;
            return;
          }
          // As far as the times end past the lines: then they end where the lines did.
          const time = el.querySelector<HTMLElement>(".row-time");
          const line = time?.parentElement?.getBoundingClientRect().right;
          reach = time && line !== undefined ? time.getBoundingClientRect().right - line : 0;
          if (reach <= 0) {
            touch = undefined;
            return;
          }
          pulling = true;
          touch.x = e.clientX;
          el.dataset.swipe = "held";
        }
        const d = Math.max(0, touch.x - e.clientX);
        const shift = d <= reach ? d : reach + (d - reach) * STRETCH;
        el.style.translate = `${-shift}px 0`;
        el.style.setProperty("--reveal", String(Math.min(1, shift / reach)));
      },
      on,
    );
    el.addEventListener(
      "pointerup",
      (e) => {
        if (touch && e.pointerId === touch.id) letGo(true);
      },
      on,
    );
    el.addEventListener(
      "pointercancel",
      (e) => {
        if (touch && e.pointerId === touch.id) letGo(false);
      },
      on,
    );
    // Once it has slid back, it is the transcript as it was: the times fade before it is back.
    el.addEventListener(
      "transitionend",
      (e) => {
        if (e.target === el && e.propertyName === "translate" && el.dataset.swipe === "back")
          delete el.dataset.swipe;
      },
      on,
    );
    return () => {
      off.abort();
      el.style.removeProperty("translate");
      el.style.removeProperty("--reveal");
      delete el.dataset.swipe;
    };
  }, [list]);
}

/** Whether a touch on `target` is for typing, where a sideways move selects. */
const takesTyping = (target: Element) =>
  !!target.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])");

/** Whether `target`, or what holds it inside `list`, scrolls sideways: the finger scrolls that. */
function scrollsSideways(target: Element, list: Element): boolean {
  for (let el: Element | null = target; el && el !== list; el = el.parentElement) {
    if (el.scrollWidth > el.clientWidth + 1) {
      const x = getComputedStyle(el).overflowX;
      if (x === "auto" || x === "scroll") return true;
    }
  }
  return false;
}
