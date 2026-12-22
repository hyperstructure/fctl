import { describe, expect, it } from "vitest";
import { FADE, fadeOf, followFade, revealBy, shows } from "./scroll-fade";

/** A box 300 px high that holds 700 px, scrolled to `scrollTop`. */
const at = (scrollTop: number) => ({ scrollTop, clientHeight: 300, scrollHeight: 700 });

describe("the fades of a box that scrolls", () => {
  it("reach in at the edges with more past them", () => {
    expect(fadeOf(at(0))).toEqual({ above: 0, below: FADE });
    expect(fadeOf(at(200))).toEqual({ above: FADE, below: FADE });
    expect(fadeOf(at(400))).toEqual({ above: FADE, below: 0 });
  });

  it("grow with what is past an edge", () => {
    expect(fadeOf(at(10)).above).toBe(10);
    expect(fadeOf(at(395)).below).toBe(5);
  });

  it("leave a box that holds it all alone, and one zoomed or bounced a little past its ends", () => {
    expect(fadeOf({ scrollTop: 0, clientHeight: 300, scrollHeight: 300 })).toEqual({ above: 0, below: 0 });
    expect(fadeOf(at(399.5)).below).toBe(0);
    expect(fadeOf(at(-20)).above).toBe(0);
    expect(fadeOf(at(420)).below).toBe(0);
  });

  it("follow the box as it scrolls, until they are told to stop", () => {
    const box = document.createElement("div");
    Object.defineProperties(box, { clientHeight: { value: 300 }, scrollHeight: { value: 700 } });
    const fades = () => ["--fade-above", "--fade-below"].map((edge) => box.style.getPropertyValue(edge));
    const stop = followFade(box);
    expect(fades()).toEqual(["0px", `${FADE}px`]);
    box.scrollTop = 400;
    box.dispatchEvent(new Event("scroll"));
    expect(fades()).toEqual([`${FADE}px`, "0px"]);
    stop();
    box.scrollTop = 0;
    box.dispatchEvent(new Event("scroll"));
    expect(fades()).toEqual([`${FADE}px`, "0px"]);
  });
});

describe("bringing a row of it into view", () => {
  const box = { top: 100, bottom: 400 };

  it("scrolls no further than it takes to show it whole, clear of the fades", () => {
    expect(revealBy(box, { top: 200, bottom: 260 })).toBe(0);
    expect(revealBy(box, { top: 380, bottom: 440 })).toBe(40 + FADE);
    expect(revealBy(box, { top: 80, bottom: 140 })).toBe(-20 - FADE);
  });

  it("tells a row that shows, if only in part, from one past an edge", () => {
    expect(shows(box, { top: 390, bottom: 450 })).toBe(true);
    expect(shows(box, { top: 400, bottom: 460 })).toBe(false);
    expect(shows(box, { top: 40, bottom: 100 })).toBe(false);
  });

  it("shows the top of one taller than the box", () => {
    expect(revealBy(box, { top: 300, bottom: 900 })).toBe(200 - FADE);
  });
});
