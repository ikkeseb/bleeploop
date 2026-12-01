import type { FaceKind } from './face-store';

/**
 * Where a unit's pedal face stands and how large it is (`UnitFace.tsx`), as plain arithmetic. Each built-in
 * effect has its own stompbox footprint (OTT double-wide flagship, ECHO delay with division bank, REVERB
 * single-knob hall, RING MOD carrier mod) in two layouts: full and narrow reflow (shorter glass, smaller
 * knobs, every legend at >= 12 px). A pedal opens at its home, centred under its plate (clamped inside the
 * window); the player may move it anywhere in the window and scale it from its corner. The scale never takes
 * the type under its base size (`ui`): where the full pedal would go under it, the narrow layout takes over,
 * and the narrow layout at `ui` is the floor. Where home has no room for the narrow pedal at `ui` (a short
 * window) or the scrolled plate puts home above the viewport margin, the pedal detaches and fits the window
 * from home's place; only a window that cannot hold the narrow pedal at `ui` at all scales it under.
 */

export interface FaceLayout {
  w: number;
  h: number;
}

export const FACE_LAYOUTS: Record<FaceKind, { wide: FaceLayout; narrow: FaceLayout }> = {
  ott: { wide: { w: 600, h: 520 }, narrow: { w: 600, h: 374 } },
  echo: { wide: { w: 452, h: 560 }, narrow: { w: 452, h: 382 } },
  reverb: { wide: { w: 368, h: 520 }, narrow: { w: 368, h: 374 } },
  ring: { wide: { w: 416, h: 520 }, narrow: { w: 416, h: 374 } },
};

/** Default layout pair (ECHO) kept for callers that need a fallback. */
export const WIDE: FaceLayout = FACE_LAYOUTS.echo.wide;
export const NARROW: FaceLayout = FACE_LAYOUTS.echo.narrow;

export function faceLayouts(kind: FaceKind): { wide: FaceLayout; narrow: FaceLayout } {
  return FACE_LAYOUTS[kind];
}

/** The gap from the plate's foot to a pedal at home, and the window's margin round a pedal. */
const DROP = 16;
const MARGIN = 8;
/** A move released this close to home lands home. */
const SNAP = 12;

/** The size the player picked: the layout and its scale. */
interface FaceSize {
  narrow: boolean;
  scale: number;
}
/** Where the player put the face: its top-left in the window (CSS pixels). */
export interface FaceAt {
  x: number;
  y: number;
}
/** A face as drawn: its top-left, scale and layout, and whether it hangs at home. */
export interface FaceBox {
  left: number;
  top: number;
  scale: number;
  narrow: boolean;
  home: boolean;
}
/** What a placement reads: the pedal kind, the plate's box, the window, the size step, the player's size and place. */
export interface FaceInput {
  kind: FaceKind;
  plate: { left: number; width: number; bottom: number };
  win: { w: number; h: number };
  ui: number;
  size: FaceSize | null;
  at: FaceAt | null;
}

const clamp = (x: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, x));

/** The layout and scale for `want` where a layout fits at most `room(l)`. */
function fit(
  want: FaceSize,
  ui: number,
  layouts: { wide: FaceLayout; narrow: FaceLayout },
  room: (l: FaceLayout) => number,
): { narrow: boolean; scale: number } {
  if (!want.narrow) {
    const s = Math.min(want.scale, room(layouts.wide));
    if (s >= ui - 1e-9) return { narrow: false, scale: s };
  }
  const r = room(layouts.narrow);
  return { narrow: true, scale: r >= ui ? clamp(want.scale, ui, r) : Math.max(FLOOR, r) };
}
/** The smallest scale a window too small for the narrow pedal at `ui` may take (never zero). */
const FLOOR = 0.05;

/** Home's top-left for a pedal of `scale` and layout `l`: centred under its plate, clamped into the window. */
function homeOf(i: FaceInput, l: FaceLayout, scale: number): { left: number; top: number } {
  const centre = i.plate.left + i.plate.width / 2;
  const tieAt = l.w / 2;
  return { left: Math.max(MARGIN, Math.min(centre - tieAt * scale, i.win.w - MARGIN - l.w * scale)), top: i.plate.bottom + DROP };
}

/** Place a face: at home under its plate, or where the player put it, pulled into the window. */
export function placeFace(i: FaceInput): FaceBox {
  const layouts = faceLayouts(i.kind);
  const want = i.size ?? { narrow: false, scale: i.ui };
  if (!i.at) {
    const top = i.plate.bottom + DROP;
    const room = (l: FaceLayout) => Math.min((i.win.w - 2 * MARGIN) / l.w, (i.win.h - top - MARGIN) / l.h);
    if (top >= MARGIN && room(layouts.narrow) >= i.ui - 1e-9) {
      const { narrow, scale } = fit(want, i.ui, layouts, room);
      const home = homeOf(i, narrow ? layouts.narrow : layouts.wide, scale);
      return { ...home, scale, narrow, home: true };
    }
    // no room under the plate, or plate scrolled above the margin: detach and fit to the window
    return placeFace({ ...i, at: { x: i.plate.left + i.plate.width / 2 - (layouts.wide.w / 2) * i.ui, y: top } });
  }
  const room = (l: FaceLayout) => Math.min((i.win.w - 2 * MARGIN) / l.w, (i.win.h - 2 * MARGIN) / l.h);
  const { narrow, scale } = fit(want, i.ui, layouts, room);
  const l = narrow ? layouts.narrow : layouts.wide;
  const left = Math.max(MARGIN, Math.min(i.at.x, i.win.w - MARGIN - l.w * scale));
  const top = Math.max(MARGIN, Math.min(i.at.y, i.win.h - MARGIN - l.h * scale));
  return { left, top, scale, narrow, home: false };
}

/** Whether a face released at `box` is close enough to its home to land there. */
export function nearHome(i: FaceInput, box: FaceBox): boolean {
  const home = placeFace({ ...i, at: null, size: { narrow: box.narrow, scale: box.scale } });
  return home.narrow === box.narrow && Math.abs(home.left - box.left) <= SNAP && Math.abs(home.top - box.top) <= SNAP;
}

/**
 * The size a corner drag asks for: the pedal's bottom-right corner lands nearest the pointer (`cx`, `cy`).
 */
export function sizeFromCorner(start: FaceBox, i: FaceInput, cx: number, cy: number): FaceSize {
  const layouts = faceLayouts(i.kind);
  const px = Math.min(cx, i.win.w - MARGIN);
  const py = cy;
  const centre = i.plate.left + i.plate.width / 2;
  const corner = (l: FaceLayout, s: number): [number, number] => {
    const tieAt = l.w / 2;
    const want = start.home ? centre - tieAt * s : start.left;
    const left = Math.max(MARGIN, Math.min(want, i.win.w - MARGIN - l.w * s));
    return [left + l.w * s, start.top + l.h * s];
  };
  const wide = nearest((s) => corner(layouts.wide, s), px, py);
  const narrow = nearest((s) => corner(layouts.narrow, s), px, py);
  if (start.narrow) {
    const startBottom = start.top + layouts.narrow.h * start.scale;
    const tallEnough = py - start.top >= layouts.wide.h * Math.max(i.ui, start.scale * 0.95);
    if (wide.scale >= i.ui && py - startBottom >= 48 * i.ui && (tallEnough || wide.dist < narrow.dist)) {
      return { narrow: false, scale: Math.max(i.ui, wide.scale) };
    }
    return { narrow: true, scale: Math.max(i.ui, narrow.scale) };
  }
  if (wide.scale < i.ui * 0.97) return { narrow: true, scale: Math.max(i.ui, narrow.scale) };
  return { narrow: false, scale: Math.max(i.ui, wide.scale) };
}

function nearest(at: (s: number) => [number, number], px: number, py: number): { scale: number; dist: number } {
  const LO = 0.1;
  const HI = 6;
  const N = 120;
  let best = LO;
  let bestD = Infinity;
  for (let k = 0; k < N; k++) {
    const s0 = LO + ((HI - LO) * k) / N;
    const s1 = LO + ((HI - LO) * (k + 1)) / N;
    const [x0, y0] = at(s0);
    const [x1, y1] = at(s1);
    const bx = (x1 - x0) / (s1 - s0);
    const by = (y1 - y0) / (s1 - s0);
    const t = clamp(s0 + (bx * (px - x0) + by * (py - y0)) / (bx * bx + by * by || 1), s0, s1);
    const [x, y] = at(t);
    const d = (x - px) ** 2 + (y - py) ** 2;
    if (d < bestD) [best, bestD] = [t, d];
  }
  return { scale: best, dist: bestD };
}

/** One keyboard step of the face's size: up or down by a tenth. */
export function stepSize(cur: FaceSize, ui: number, up: boolean): FaceSize {
  if (up) return cur.narrow && cur.scale <= ui + 1e-9 ? { narrow: false, scale: ui } : { narrow: cur.narrow, scale: cur.scale * 1.1 };
  const s = cur.scale / 1.1;
  if (!cur.narrow && s < ui - 1e-9) return { narrow: true, scale: ui };
  return { narrow: cur.narrow, scale: Math.max(ui, s) };
}
