// An icon's solid style, from its outline and duotone, as IconMCP drew it before it stopped
// offering solid (2026-12): the shapes duotone tints are filled, the lines and dots inside them are
// cut out of the fill through a mask, and those outside stay lines.
//
// An element is [tag, attrs, ...children], as scripts/project-icons.mjs parses IconMCP's SVGs.

/** Attributes that only paint a shape: the rest say where it is. */
const PAINT = new Set(["fill", "fillOpacity", "stroke", "strokeWidth", "strokeOpacity"]);
const where = ([tag, attrs]) => JSON.stringify([tag, Object.entries(attrs).filter(([k]) => !PAINT.has(k))]);

/** Whether `el` is a dot: filled, without a stroke. */
const isDot = ([, a]) => a.stroke === "none" && a.fill && a.fill !== "none";

const MASK_BOX = { x: -4, y: -4, width: 24, height: 24 };

/** The solid style of an icon drawn as `outline` and `duotone`. */
export function solidOf(outline, duotone) {
  const ctx = { ids: new Set(), masks: new Map(), made: [] };
  const own = structuredClone(outline);
  for (const el of walk(own)) if (el[0] === "mask") ctx.masks.set(el[1].id, el);
  for (const el of walk(duotone)) if (el[0] === "mask") ctx.ids.add(el[1].id);
  const out = solid(own, duotone, ctx);
  // New masks go first, as IconMCP put them, however deep the shapes they cut.
  return ctx.made.length ? [["defs", {}, ...ctx.made], ...out] : out;
}

function* walk(els) {
  for (const el of els) {
    yield el;
    yield* walk(el.slice(2));
  }
}

/**
 * `outline`'s elements filled where `duotone` tints them. `maskId` is the existing mask that a
 * group around them is drawn through: what they cut out joins it.
 */
function solid(outline, duotone, ctx, maskId) {
  // A group is the same in both, around its own shapes and tints.
  const groups = new Map(duotone.filter(([tag]) => tag === "g").map((g) => [where(g), g]));
  const tints = duotone.filter(([, a]) => a.stroke === "none" && a.fillOpacity !== undefined);
  const tinted = new Set(tints.map(where));
  const bodies = outline.filter((el) => tinted.has(where(el)));
  // A tint without its shape among the lines is filled as it is.
  const loose = tints.filter((t) => !outline.some((el) => where(el) === where(t)));
  const fills = [...bodies, ...loose].map(polygonsOf);
  // A line or dot is cut out of the fills when all of it is in them or on their edges, and some
  // of it is well within: a line along an edge stays a line, one where two fills meet is cut.
  const within = (el) => {
    const pts = samplesOf(el);
    return pts.every((p) => near(p, fills)) && pts.some((p) => covered(p, fills));
  };
  const cut = [];
  const kept = loose.map(([tag, a]) => [tag, { ...strip(a), fill: "currentColor", stroke: "none" }]);
  for (const el of outline) {
    const [tag, a, ...kids] = el;
    const group = tag === "g" && groups.get(where(el));
    if (group) {
      const through = /^url\(#(.+)\)$/.exec(String(a.mask ?? ""))?.[1];
      kept.push([tag, a, ...solid(kids, group.slice(2), ctx, ctx.masks.has(through) ? through : maskId)]);
    } else if (tinted.has(where(el))) kept.push(fill(el));
    else if (tag !== "defs" && fills.length && within(el)) cut.push(el);
    else kept.push(el);
  }
  if (!cut.length) return kept;
  const black = ([tag, a, ...kids]) =>
    isDot([tag, a])
      ? [tag, { ...a, fill: "#000" }, ...kids]
      : [tag, { ...a, stroke: "#000", fill: "none" }, ...kids];
  const existing = maskId && ctx.masks.get(maskId);
  if (existing) {
    // After its white ground, before what it already hides.
    existing.splice(3, 0, ...cut.map(black));
    return kept;
  }
  let id = "$m";
  for (let n = 2; ctx.ids.has(id); n++) id = `$m${n}`;
  ctx.ids.add(id);
  ctx.made.push([
    "mask",
    { id, maskUnits: "userSpaceOnUse", ...MASK_BOX },
    ["rect", { ...MASK_BOX, fill: "#fff", stroke: "none" }],
    ...cut.map(black),
  ]);
  return [["g", { mask: `url(#${id})` }, ...kept]];
}

const strip = (a) => Object.fromEntries(Object.entries(a).filter(([k]) => !PAINT.has(k)));
const fill = ([tag, a, ...kids]) => [tag, { ...strip(a), fill: "currentColor" }, ...kids];

// Geometry, coarse enough to tell inside from outside on a 16-unit grid.

const STEPS = 12;

/** An element's outline as closed polygons (lists of [x, y]). */
function polygonsOf([tag, a]) {
  const n = (k, d = 0) => Number(a[k] ?? d);
  switch (tag) {
    case "rect": {
      const [x, y, w, h] = [n("x"), n("y"), n("width"), n("height")];
      return [
        [
          [x, y],
          [x + w, y],
          [x + w, y + h],
          [x, y + h],
        ],
      ];
    }
    case "circle":
      return [ellipse(n("cx"), n("cy"), n("r"), n("r"))];
    case "ellipse":
      return [ellipse(n("cx"), n("cy"), n("rx"), n("ry"))];
    case "polygon":
    case "polyline":
      return [points(a.points)];
    case "path":
      return subpaths(a.d);
    case "line":
      return [
        [
          [n("x1"), n("y1")],
          [n("x2"), n("y2")],
        ],
      ];
    default:
      return [];
  }
}

/** Points along an element, to see whether it is inside the fills: a dot's is its middle. */
function samplesOf(el) {
  const [tag, a] = el;
  if (tag === "circle" && isDot(el)) return [[Number(a.cx), Number(a.cy)]];
  const out = [];
  for (const poly of polygonsOf(el)) {
    const closed = tag !== "line" && tag !== "polyline" && (tag !== "path" || /z/i.test(a.d ?? ""));
    const segs = closed ? poly.length : poly.length - 1;
    for (let i = 0; i < segs; i++) {
      const [x1, y1] = poly[i];
      const [x2, y2] = poly[(i + 1) % poly.length];
      // Midpoints of segments, never the ends, which often touch a fill's edge.
      for (let k = 0; k < 4; k++) {
        const t = (k + 0.5) / 4;
        out.push([x1 + (x2 - x1) * t, y1 + (y2 - y1) * t]);
      }
    }
  }
  if (isDot(el) && out.length) {
    const [sx, sy] = out.reduce(([sx, sy], [x, y]) => [sx + x, sy + y], [0, 0]);
    return [[sx / out.length, sy / out.length]];
  }
  return out;
}

const ellipse = (cx, cy, rx, ry) =>
  Array.from({ length: 4 * STEPS }, (_, i) => {
    const t = (i / (4 * STEPS)) * 2 * Math.PI;
    return [cx + rx * Math.cos(t), cy + ry * Math.sin(t)];
  });

function points(s = "") {
  const ns = s
    .trim()
    .split(/[\s,]+/)
    .map(Number);
  const out = [];
  for (let i = 0; i + 1 < ns.length; i += 2) out.push([ns[i], ns[i + 1]]);
  return out;
}

/** A path's subpaths, flattened: curves and arcs become STEPS segments each. */
function subpaths(d = "") {
  const tokens = d.match(/[a-zA-Z]|-?(?:\d+\.?\d*|\.\d+)(?:e-?\d+)?/g) ?? [];
  const polys = [];
  let poly = [];
  let cmd = "";
  let i = 0;
  let [x, y] = [0, 0];
  let [sx, sy] = [0, 0];
  // The last curve's second control point, for S and T.
  let [cx, cy] = [0, 0];
  let prev = "";
  const num = () => Number(tokens[i++]);
  const start = (nx, ny) => {
    if (poly.length > 1) polys.push(poly);
    poly = [[nx, ny]];
    [x, y, sx, sy] = [nx, ny, nx, ny];
  };
  const to = (nx, ny) => {
    poly.push([nx, ny]);
    [x, y] = [nx, ny];
  };
  const cubic = (x1, y1, x2, y2, ex, ey) => {
    const [x0, y0] = [x, y];
    for (let k = 1; k <= STEPS; k++) {
      const t = k / STEPS;
      const u = 1 - t;
      to(
        u * u * u * x0 + 3 * u * u * t * x1 + 3 * u * t * t * x2 + t * t * t * ex,
        u * u * u * y0 + 3 * u * u * t * y1 + 3 * u * t * t * y2 + t * t * t * ey,
      );
    }
    [cx, cy] = [x2, y2];
  };
  const quad = (x1, y1, ex, ey) => {
    const [x0, y0] = [x, y];
    for (let k = 1; k <= STEPS; k++) {
      const t = k / STEPS;
      const u = 1 - t;
      to(u * u * x0 + 2 * u * t * x1 + t * t * ex, u * u * y0 + 2 * u * t * y1 + t * t * ey);
    }
    [cx, cy] = [x1, y1];
  };
  while (i < tokens.length) {
    if (/[a-zA-Z]/.test(tokens[i])) cmd = tokens[i++];
    const rel = cmd === cmd.toLowerCase();
    const [ox, oy] = rel ? [x, y] : [0, 0];
    switch (cmd.toUpperCase()) {
      case "M": {
        start(ox + num(), oy + num());
        // Pairs after a moveto are linetos.
        cmd = rel ? "l" : "L";
        break;
      }
      case "L":
        to(ox + num(), oy + num());
        break;
      case "H":
        to((rel ? x : 0) + num(), y);
        break;
      case "V":
        to(x, (rel ? y : 0) + num());
        break;
      case "C":
        cubic(ox + num(), oy + num(), ox + num(), oy + num(), ox + num(), oy + num());
        break;
      case "S": {
        const [x1, y1] = /[CS]/i.test(prev) ? [2 * x - cx, 2 * y - cy] : [x, y];
        cubic(x1, y1, ox + num(), oy + num(), ox + num(), oy + num());
        break;
      }
      case "Q":
        quad(ox + num(), oy + num(), ox + num(), oy + num());
        break;
      case "T": {
        const [x1, y1] = /[QT]/i.test(prev) ? [2 * x - cx, 2 * y - cy] : [x, y];
        quad(x1, y1, ox + num(), oy + num());
        break;
      }
      case "A": {
        const [rx, ry, rot, large, sweep] = [num(), num(), num(), num(), num()];
        arc(x, y, rx, ry, rot, large, sweep, ox + num(), oy + num(), to);
        break;
      }
      case "Z":
        if (poly.length) to(sx, sy);
        // A Z takes no numbers: a number after it would never be read.
        if (i < tokens.length && !/[a-zA-Z]/.test(tokens[i])) throw new Error(`path ${d}: numbers after Z`);
        break;
      default:
        throw new Error(`path ${d}: no command ${cmd}`);
    }
    prev = cmd;
  }
  if (poly.length > 1) polys.push(poly);
  return polys;
}

/** An SVG arc from (x1, y1) to (x2, y2), flattened (SVG 1.1, appendix F.6). */
function arc(x1, y1, rx, ry, rotDeg, large, sweep, x2, y2, to) {
  if (!rx || !ry) return to(x2, y2);
  const phi = (rotDeg * Math.PI) / 180;
  const [cos, sin] = [Math.cos(phi), Math.sin(phi)];
  const dx = (x1 - x2) / 2;
  const dy = (y1 - y2) / 2;
  const xp = cos * dx + sin * dy;
  const yp = -sin * dx + cos * dy;
  rx = Math.abs(rx);
  ry = Math.abs(ry);
  const lambda = (xp * xp) / (rx * rx) + (yp * yp) / (ry * ry);
  if (lambda > 1) {
    rx *= Math.sqrt(lambda);
    ry *= Math.sqrt(lambda);
  }
  const num = rx * rx * ry * ry - rx * rx * yp * yp - ry * ry * xp * xp;
  const den = rx * rx * yp * yp + ry * ry * xp * xp;
  const coef = (large === sweep ? -1 : 1) * Math.sqrt(Math.max(0, num / den));
  const cxp = (coef * rx * yp) / ry;
  const cyp = (-coef * ry * xp) / rx;
  const cx = cos * cxp - sin * cyp + (x1 + x2) / 2;
  const cy = sin * cxp + cos * cyp + (y1 + y2) / 2;
  const angle = (ux, uy, vx, vy) => Math.atan2(ux * vy - uy * vx, ux * vx + uy * vy);
  const t1 = angle(1, 0, (xp - cxp) / rx, (yp - cyp) / ry);
  let dt = angle((xp - cxp) / rx, (yp - cyp) / ry, (-xp - cxp) / rx, (-yp - cyp) / ry);
  if (!sweep && dt > 0) dt -= 2 * Math.PI;
  if (sweep && dt < 0) dt += 2 * Math.PI;
  for (let k = 1; k <= STEPS; k++) {
    const t = t1 + (dt * k) / STEPS;
    const [ex, ey] = [rx * Math.cos(t), ry * Math.sin(t)];
    to(cos * ex - sin * ey + cx, sin * ex + cos * ey + cy);
  }
}

/** How far around a point the fills must reach for it to count as within them. */
const AROUND = 0.1;

/** Whether `p` is in one of the fills or on its edge. */
const near = (p, fills) =>
  fills.some((polys) => inPolygons(p, polys) || polys.some((poly) => edgeDistance(p, poly) <= AROUND));

/** Whether the fills cover `p` and what's just around it, as they don't a point on an edge. */
const covered = ([x, y], fills) =>
  [
    [x, y],
    [x - AROUND, y],
    [x + AROUND, y],
    [x, y - AROUND],
    [x, y + AROUND],
  ].every((q) => fills.some((polys) => inPolygons(q, polys)));

function edgeDistance([px, py], poly) {
  let best = Number.POSITIVE_INFINITY;
  for (let i = 0; i < poly.length; i++) {
    const [x1, y1] = poly[i];
    const [x2, y2] = poly[(i + 1) % poly.length];
    const [dx, dy] = [x2 - x1, y2 - y1];
    const len = dx * dx + dy * dy;
    const t = len ? Math.max(0, Math.min(1, ((px - x1) * dx + (py - y1) * dy) / len)) : 0;
    best = Math.min(best, Math.hypot(px - x1 - t * dx, py - y1 - t * dy));
  }
  return best;
}

/** Whether `p` is inside `polys`, by the nonzero rule SVG fills with. */
function inPolygons([px, py], polys) {
  let winding = 0;
  for (const poly of polys)
    for (let i = 0; i < poly.length; i++) {
      const [x1, y1] = poly[i];
      const [x2, y2] = poly[(i + 1) % poly.length];
      const side = (x2 - x1) * (py - y1) - (px - x1) * (y2 - y1);
      if (y1 <= py && y2 > py && side > 0) winding++;
      else if (y1 > py && y2 <= py && side < 0) winding--;
    }
  return winding !== 0;
}
