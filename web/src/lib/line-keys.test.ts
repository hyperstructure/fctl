import { afterEach, describe, expect, it, vi } from "vitest";
import { lineKey } from "./line-keys";

const MAC = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)";
const MAC_FIREFOX = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:140.0) Gecko/20100101 Firefox/140.0";
const WINDOWS = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140";

const on = (ua: string) => vi.spyOn(navigator, "userAgent", "get").mockReturnValue(ua);

afterEach(() => {
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

/** A textarea holding `value`, with `start` to `end` selected. */
function box(value: string, start: number, end = start, direction: "forward" | "backward" = "forward") {
  const el = document.createElement("textarea");
  el.value = value;
  document.body.append(el);
  el.focus();
  el.setSelectionRange(start, end, direction);
  return el;
}

function press(el: HTMLTextAreaElement, key: string, mods: KeyboardEventInit = {}) {
  const e = new KeyboardEvent("keydown", { key, cancelable: true, ...mods });
  return { taken: lineKey(e, el), prevented: e.defaultPrevented };
}

const selection = (el: HTMLTextAreaElement) => [el.selectionStart, el.selectionEnd, el.selectionDirection];

const TEXT = "first line\nsecond line\nthird line";

describe("lineKey", () => {
  it("leaves Home and End to the browser on other systems", () => {
    on(WINDOWS);
    const el = box(TEXT, 15);
    expect(press(el, "Home")).toEqual({ taken: false, prevented: false });
    expect(press(el, "End", { metaKey: true })).toEqual({ taken: false, prevented: false });
    expect(selection(el)).toEqual([15, 15, "forward"]);
  });

  it("leaves other keys, ⌥ and a key another handler took alone", () => {
    on(MAC);
    const el = box(TEXT, 15);
    expect(press(el, "ArrowUp").taken).toBe(false);
    expect(press(el, "Home", { altKey: true }).taken).toBe(false);
    const e = new KeyboardEvent("keydown", { key: "Home", cancelable: true });
    e.preventDefault();
    expect(lineKey(e, el)).toBe(false);
    expect(selection(el)).toEqual([15, 15, "forward"]);
  });

  it("goes to the start or end of the whole text with ⌘ or Ctrl", () => {
    on(MAC);
    const el = box(TEXT, 15);
    expect(press(el, "End", { metaKey: true })).toEqual({ taken: true, prevented: true });
    expect(selection(el)).toEqual([TEXT.length, TEXT.length, "forward"]);
    press(el, "Home", { ctrlKey: true });
    expect(selection(el)).toEqual([0, 0, "forward"]);
  });

  it("extends the selection from its anchor with Shift", () => {
    on(MAC);
    const el = box(TEXT, 15, 18);
    press(el, "Home", { metaKey: true, shiftKey: true });
    expect(selection(el)).toEqual([0, 15, "backward"]);
    press(el, "End", { metaKey: true, shiftKey: true });
    expect(selection(el)).toEqual([15, TEXT.length, "forward"]);
    // A selection made backwards keeps its end.
    const back = box(TEXT, 15, 18, "backward");
    press(back, "End", { metaKey: true, shiftKey: true });
    expect(selection(back)).toEqual([18, TEXT.length, "forward"]);
  });

  it("moves along the line with Firefox, which can't move a text box's selection itself", () => {
    on(MAC_FIREFOX);
    // happy-dom lays out no text: every line shows whole.
    const el = box(TEXT, 15);
    press(el, "Home");
    expect(selection(el)).toEqual([11, 11, "forward"]);
    press(el, "End");
    expect(selection(el)).toEqual([22, 22, "forward"]);
    press(el, "Home", { shiftKey: true });
    expect(selection(el)).toEqual([11, 22, "backward"]);
  });

  it("asks the browser to move along the line as shown elsewhere", () => {
    on(MAC);
    const modify = vi.fn();
    vi.spyOn(document, "getSelection").mockReturnValue({ modify } as unknown as Selection);
    const el = box(TEXT, 15);
    press(el, "End", { shiftKey: true });
    expect(modify).toHaveBeenCalledWith("extend", "forward", "lineboundary");
    press(el, "Home");
    expect(modify).toHaveBeenLastCalledWith("move", "backward", "lineboundary");
  });
});
