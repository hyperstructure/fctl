import { describe, expect, it } from "vitest";
import { ICONS } from "../src/lib/project-icon-data";
import { solidOf } from "./project-icon-solid.mjs";

describe("solid icons", () => {
  // The icons drawn before 2026-12 have IconMCP's own solid: the derivation draws each the same.
  it("draws every icon's solid from its outline and duotone as the set has it", () => {
    for (const i of ICONS) expect(solidOf(i.outline, i.duotone), i.name).toEqual(i.solid);
  });

  it("fills tinted shapes, cuts out the lines within them and keeps the rest", () => {
    const body = ["rect", { x: 2, y: 2, width: 12, height: 12, rx: 2 }];
    const tint = ["rect", { ...body[1], fill: "currentColor", fillOpacity: 0.22, stroke: "none" }];
    const inner = ["line", { x1: 5, y1: 8, x2: 11, y2: 8 }];
    const edge = ["line", { x1: 2, y1: 14, x2: 14, y2: 14 }];
    const outside = ["line", { x1: 0, y1: 1, x2: 1, y2: 0 }];
    const outline = [body, inner, edge, outside];
    expect(solidOf(outline, [tint, ...outline])).toEqual([
      [
        "defs",
        {},
        [
          "mask",
          { id: "$m", maskUnits: "userSpaceOnUse", x: -4, y: -4, width: 24, height: 24 },
          ["rect", { x: -4, y: -4, width: 24, height: 24, fill: "#fff", stroke: "none" }],
          ["line", { ...inner[1], stroke: "#000", fill: "none" }],
        ],
      ],
      ["g", { mask: "url(#$m)" }, ["rect", { ...body[1], fill: "currentColor" }], edge, outside],
    ]);
    // Nothing tinted: solid is the outline.
    expect(solidOf(outline, outline)).toEqual(outline);
  });
});
