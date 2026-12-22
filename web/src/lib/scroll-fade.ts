// A box that scrolls inside a page fades at each edge that has more past it, as far as there is more:
// the scroll-fade utility (styles/app.css) draws it from the two lengths kept here. They are set on the
// element, not through React: a scroll changes them many times a second.

/** How far a faded edge reaches in, in pixels: about a line of text and its icon. */
export const FADE = 28;

/** How far each edge of a box fades: as far as it has more past it, up to FADE. */
export function fadeOf(el: Pick<HTMLElement, "scrollTop" | "scrollHeight" | "clientHeight">) {
  // A pixel's leeway: zoomed pages scroll by fractions. Safari scrolls past the ends, and back.
  const reach = (past: number) => (past > 1 ? Math.min(past, FADE) : 0);
  return { above: reach(el.scrollTop), below: reach(el.scrollHeight - el.clientHeight - el.scrollTop) };
}

/**
 * Keeps a box's fades as it scrolls, and as it or what it holds (its one child) grows or shrinks.
 * Returns what stops it.
 */
export function followFade(el: HTMLElement): () => void {
  const set = () => {
    const { above, below } = fadeOf(el);
    el.style.setProperty("--fade-above", `${above}px`);
    el.style.setProperty("--fade-below", `${below}px`);
  };
  set();
  el.addEventListener("scroll", set, { passive: true });
  const resized = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(set);
  resized?.observe(el);
  if (el.firstElementChild) resized?.observe(el.firstElementChild);
  return () => {
    el.removeEventListener("scroll", set);
    resized?.disconnect();
  };
}

/** Whether any of `row` shows in a box. */
export function shows(box: Pick<DOMRect, "top" | "bottom">, row: Pick<DOMRect, "top" | "bottom">): boolean {
  return row.bottom > box.top && row.top < box.bottom;
}

/**
 * How far to scroll a box so that `row` in it shows whole, clear of the edges that fade: 0 when it
 * does already.
 */
export function revealBy(box: Pick<DOMRect, "top" | "bottom">, row: Pick<DOMRect, "top" | "bottom">): number {
  if (row.top < box.top + FADE) return row.top - box.top - FADE;
  // One taller than the box shows its top.
  if (row.bottom > box.bottom - FADE)
    return Math.min(row.bottom - box.bottom + FADE, row.top - box.top - FADE);
  return 0;
}
