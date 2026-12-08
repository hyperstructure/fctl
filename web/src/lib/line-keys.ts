// Home and End in a text box on a Mac. There macOS's own key bindings make them scroll the
// document to its top or its bottom (scrollToBeginningOfDocument:), which browsers follow
// even in a text box: on a keyboard that has them (an external one; a MacBook's has none),
// Home in a task box scrolled the list behind it. Text boxes take them here instead, as
// other systems' browsers do: to the start or end of the line as it is shown (where a long
// line wraps), with Shift extending the selection, and with ⌘ or Ctrl to the start or end of
// the whole text. Other systems keep their browsers' own behavior.

/**
 * Takes Home and End in every text box on the page, on a Mac. It listens on the document, after
 * the boxes' own handlers, so that a box that gives the keys a meaning of its own (by preventing
 * their default) keeps it.
 */
export function homeEndInTextBoxes(): () => void {
  if (!homeEndScrolls()) return () => {};
  const onKey = (e: KeyboardEvent) => {
    const t = e.target;
    if (t instanceof HTMLTextAreaElement || t instanceof HTMLInputElement) lineKey(e, t);
  };
  document.addEventListener("keydown", onKey);
  return () => document.removeEventListener("keydown", onKey);
}

/** Whether Home and End scroll the page from a text box, as they do on a Mac. */
export const homeEndScrolls = () => /Macintosh/.test(navigator.userAgent);

/**
 * Moves the caret, or extends the selection, for Home or End in a text box on a Mac, and
 * says whether it did (the key is then taken, and the event's default prevented).
 */
export function lineKey(e: KeyboardEvent, el: HTMLTextAreaElement | HTMLInputElement): boolean {
  if ((e.key !== "Home" && e.key !== "End") || e.altKey || e.isComposing || e.defaultPrevented) return false;
  const { selectionStart: start, selectionEnd: end, selectionDirection: direction } = el;
  // Fields with no caret to move (a number's, an email address's) keep the key.
  if (start === null || end === null || !homeEndScrolls()) return false;
  e.preventDefault();
  const forward = e.key === "End";
  const anchor = direction === "backward" ? end : start;
  const focus = direction === "backward" ? start : end;
  if (e.metaKey || e.ctrlKey) {
    const to = forward ? el.value.length : 0;
    select(el, e.shiftKey ? anchor : to, to);
    // Its text may be taller than the box.
    el.scrollTop = forward ? el.scrollHeight : 0;
    return true;
  }
  // Chrome's and Safari's own movement knows where lines wrap, and which of two lines a
  // caret at a wrap is on (the end of one or the start of the next). Firefox's moves only a
  // document's selection, not a text box's.
  if (!/Firefox\//.test(navigator.userAgent)) {
    document
      .getSelection()
      ?.modify(e.shiftKey ? "extend" : "move", forward ? "forward" : "backward", "lineboundary");
    return true;
  }
  const from = e.shiftKey ? focus : forward ? end : start;
  const to = shownLine(el, from)[forward ? 1 : 0];
  select(el, e.shiftKey ? anchor : to, to);
  return true;
}

/** Selects from `anchor` to `focus`, which may come before it. */
function select(el: HTMLTextAreaElement | HTMLInputElement, anchor: number, focus: number) {
  if (focus < anchor) el.setSelectionRange(focus, anchor, "backward");
  else el.setSelectionRange(anchor, focus, "forward");
}

/**
 * Where the line shown with the caret at `at` starts and ends in a text box's value, measured
 * in a copy of the box laid out as it is. A line that wraps ends before the space it wraps at,
 * where a caret still shows on it: after it, the caret would show at the next line's start. A
 * line that wraps inside a word (a long link) ends before its last character for the same
 * reason: a textarea can't show a caret at the end of one line rather than the start of the next.
 */
export function shownLine(el: HTMLTextAreaElement | HTMLInputElement, at: number): [number, number] {
  const value = el.value;
  // lastIndexOf counts a start before 0 as 0, where it would find a newline the text starts with.
  const first = at === 0 ? 0 : value.lastIndexOf("\n", at - 1) + 1;
  let last = value.indexOf("\n", at);
  if (last < 0) last = value.length;
  if (el instanceof HTMLInputElement) return [first, last];
  const top = mirror(el);
  try {
    const line = top(at);
    // The first character on the line: tops only grow along the text.
    let lo = first;
    let hi = at;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (top(mid) < line) lo = mid + 1;
      else hi = mid;
    }
    const start = lo;
    // The last character on it.
    lo = at;
    hi = last;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (top(mid) > line) hi = mid - 1;
      else lo = mid;
    }
    return [start, lo];
  } finally {
    top.remove();
  }
}

const COPIED = [
  "box-sizing",
  "font-family",
  "font-size",
  "font-style",
  "font-weight",
  "font-stretch",
  "font-variant",
  "font-feature-settings",
  "font-variation-settings",
  "font-kerning",
  "font-optical-sizing",
  "letter-spacing",
  "word-spacing",
  "line-height",
  "text-transform",
  "text-indent",
  "tab-size",
  "white-space",
  "word-break",
  "overflow-wrap",
  "hyphens",
  "direction",
  "padding-left",
  "padding-right",
] as const;

/** A copy of a textarea's text, out of sight, and how far down it shows each character. */
function mirror(el: HTMLTextAreaElement) {
  const style = getComputedStyle(el);
  const copy = document.createElement("div");
  for (const name of COPIED) copy.style.setProperty(name, style.getPropertyValue(name));
  // As wide as the textarea's text, without its scrollbar.
  copy.style.boxSizing = "border-box";
  copy.style.width = `${el.clientWidth}px`;
  copy.style.position = "absolute";
  copy.style.top = "0";
  copy.style.left = "-10000px";
  copy.style.visibility = "hidden";
  copy.style.border = "0";
  copy.style.whiteSpace = style.whiteSpace === "pre" ? "pre" : "pre-wrap";
  copy.style.overflowWrap = style.overflowWrap === "normal" ? "break-word" : style.overflowWrap;
  const before = document.createTextNode("");
  const after = document.createElement("span");
  copy.append(before, after);
  document.body.append(copy);
  const top = (i: number) => {
    before.data = el.value.slice(0, i);
    // The rest of the text, so that the word at `i` wraps as it does in the textarea; at
    // the end, a character that takes no room.
    after.textContent = el.value.slice(i) || "​";
    return after.getClientRects()[0]?.top ?? 0;
  };
  top.remove = () => copy.remove();
  return top;
}
