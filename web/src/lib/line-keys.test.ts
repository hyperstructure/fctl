import { afterEach, describe, expect, it, vi } from "vitest";
import { homeEndInTextBoxes, lineKey, shownLine } from "./line-keys";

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

/**
 * Lays out text as a textarea `width` characters wide would: lines wrap after the last space
 * that fits (which hangs at the line's end), or inside a word longer than the line. Each line is
 * 20 px tall, and the copy of the textarea reads how far down a character shows from it.
 */
function wrapAt(width: number) {
  const starts = (text: string) => {
    const out = [0];
    let pos = 0;
    for (const line of text.split("\n")) {
      let at = pos;
      while (pos + line.length - at > width) {
        const space = line.lastIndexOf(" ", at - pos + width);
        at = space > at - pos ? pos + space + 1 : at + width;
        out.push(at);
      }
      pos += line.length + 1;
      out.push(pos);
    }
    return out;
  };
  vi.spyOn(Element.prototype, "getClientRects").mockImplementation(function (this: Element) {
    const before = this.previousSibling instanceof Text ? this.previousSibling.data : "";
    const i = before.length;
    const line = starts(before + (this.textContent ?? "")).filter((s) => s <= i).length - 1;
    return [{ top: line * 20 }] as unknown as DOMRectList;
  });
}

describe("shownLine", () => {
  // Wrapped 10 characters wide: "the quick " | "brown fox " | "jumps" / "https://ex" | "ample.com/" | "path" / "end"
  const WRAPPED = "the quick brown fox jumps\nhttps://example.com/path\nend";

  it("finds the line a long one wraps to, ending before the space it wraps at", () => {
    wrapAt(10);
    const el = box(WRAPPED, 0);
    expect(shownLine(el, 0)).toEqual([0, 9]);
    expect(shownLine(el, 4)).toEqual([0, 9]);
    // At a wrap, the caret shows at the start of the next line.
    expect(shownLine(el, 10)).toEqual([10, 19]);
    expect(shownLine(el, 22)).toEqual([20, 25]);
    expect(shownLine(el, 25)).toEqual([20, 25]);
  });

  it("ends a line that wraps inside a word before its last character, where the caret still shows on it", () => {
    wrapAt(10);
    const el = box(WRAPPED, 0);
    expect(shownLine(el, 28)).toEqual([26, 35]);
    expect(shownLine(el, 40)).toEqual([36, 45]);
    expect(shownLine(el, 47)).toEqual([46, 50]);
  });

  it("keeps to the first line at the start and the last at the end", () => {
    wrapAt(10);
    const el = box("\nabc def ghi jkl", 0);
    expect(shownLine(el, 0)).toEqual([0, 0]);
    expect(shownLine(el, el.value.length)).toEqual([9, 16]);
    expect(shownLine(box("", 0), 0)).toEqual([0, 0]);
  });

  it("moves along a wrapped line with Home and End in Firefox", () => {
    on(MAC_FIREFOX);
    wrapAt(10);
    const el = box(WRAPPED, 13);
    press(el, "Home");
    expect(selection(el)).toEqual([10, 10, "forward"]);
    press(el, "End", { shiftKey: true });
    expect(selection(el)).toEqual([10, 19, "forward"]);
    // Home at the very start of a text that starts with a new line stays there.
    const blank = box("\nabc", 0);
    press(blank, "Home", { shiftKey: true });
    expect(selection(blank)).toEqual([0, 0, "forward"]);
  });
});

describe("homeEndInTextBoxes", () => {
  it("takes the keys in any text box, unless the box took them first", () => {
    on(MAC);
    const stop = homeEndInTextBoxes();
    const el = box(TEXT, 15);
    const end = new KeyboardEvent("keydown", { key: "End", metaKey: true, bubbles: true, cancelable: true });
    el.dispatchEvent(end);
    expect(end.defaultPrevented).toBe(true);
    expect(el.selectionStart).toBe(TEXT.length);
    el.addEventListener("keydown", (e) => e.preventDefault(), { once: true });
    el.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Home", metaKey: true, bubbles: true, cancelable: true }),
    );
    expect(el.selectionStart).toBe(TEXT.length);
    stop();
  });

  it("listens for nothing on other systems", () => {
    on(WINDOWS);
    const stop = homeEndInTextBoxes();
    const el = box(TEXT, 15);
    const end = new KeyboardEvent("keydown", { key: "End", metaKey: true, bubbles: true, cancelable: true });
    el.dispatchEvent(end);
    expect(end.defaultPrevented).toBe(false);
    stop();
  });
});
