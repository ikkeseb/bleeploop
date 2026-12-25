import { OUT_HISTORY, unitMeters, type UnitMeterView } from './unit-meters';

/**
 * Shared canvas, rAF-loop and meter-drawing helpers for the built-in unit faces (`ott-loop.ts`,
 * `echo-loop.ts`, `reverb-loop.ts`, `ring-loop.ts`). Pure of Solid (invariant 6; `verify/guards/stage-draw.mjs`
 * walks this via those loops).
 */

export const rgba = (c: readonly number[], a: number): string => `rgba(${c[0]},${c[1]},${c[2]},${a})`;
export const clamp = (x: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, x));

const MET = { g: [79, 217, 143], y: [255, 176, 46], r: [255, 74, 90] } as const;
const MET_OFF = { g: '#1b2620', y: '#2e2716', r: '#4a2026' } as const;

/** Whether the faces are covered (the stage view, the tuner): every loop below then queues nothing. */
let suspended = false;
const loops: (() => void)[] = [];
export function suspendUnitDraw(on: boolean): void {
  suspended = on;
  for (const sync of loops) sync();
}

/** One requestAnimationFrame loop over the items added to it, queued only while it holds any and is not
 * suspended. Returns its `add`, which returns the item's removal. */
export function createDrawLoop<T>(name: string, onFrame: (items: Set<T>) => void): (item: T) => () => void {
  const items = new Set<T>();
  let rafId = 0;
  function sync(): void {
    const run = items.size > 0 && !suspended;
    if (run && rafId === 0) rafId = requestAnimationFrame(frame);
    else if (!run && rafId !== 0) {
      cancelAnimationFrame(rafId);
      rafId = 0;
    }
  }
  function frame(): void {
    rafId = 0;
    onFrame(items);
    sync();
  }
  Object.defineProperty(frame, 'name', { value: name });
  loops.push(sync);
  return (item) => {
    items.add(item);
    sync();
    return () => {
      items.delete(item);
      sync();
    };
  };
}

/** One face's glass, a plain record the face's effect writes (`UnitFace.tsx`): its size in CSS pixels and the
 * face's scale, so the loop never reads the layout, and what its drawing reads of the unit's params. */
export interface Glass<V> {
  canvas: HTMLCanvasElement;
  unit: number;
  view: V;
  W: number;
  H: number;
  scale: number;
  /** The effect wrote something since the last draw. */
  stale: boolean;
}
type GlassState = { drawn: number; src: UnitMeterView | undefined; dpr: number; lit: boolean };
export type GlassLoop<V> = (glass: Glass<V>) => () => void;

/**
 * A kind of face's draw loop: each glass drawn when its size or view changed, when its meters have news, and
 * for as long as `draw` answers that something on it still moves. News is a frame that was not silent, or
 * any frame for a glass that scrolls with them (`everyFrame`, the OTT's). `now` is `performance.now()`.
 */
export function createGlassLoop<V>(
  name: string,
  draw: (g: CanvasRenderingContext2D, glass: Glass<V>, v: UnitMeterView | undefined, now: number) => boolean,
  everyFrame = false,
): GlassLoop<V> {
  const add = createDrawLoop<Glass<V> & GlassState>(name, (glasses) => {
    const now = performance.now();
    const dpr = window.devicePixelRatio || 1;
    for (const glass of glasses) {
      const v = unitMeters.get(glass.unit);
      const news = v !== glass.src || (v !== undefined && (everyFrame ? v.version : v.loud) > glass.drawn);
      if (!glass.stale && !glass.lit && !news && dpr === glass.dpr) continue;
      const g = prepCanvas(glass, dpr);
      if (!g) continue;
      glass.lit = draw(g, glass, v, now);
      glass.drawn = v?.version ?? 0;
      glass.src = v;
      glass.dpr = dpr;
      glass.stale = false;
    }
  });
  return (glass) => add(Object.assign(glass, { drawn: -1, src: undefined, dpr: 0, lit: false }));
}

/** Size the glass's backing store to its rendered DPR and clear it, returning its 2D context. */
function prepCanvas({ canvas, W, H, scale }: Glass<unknown>, screen: number): CanvasRenderingContext2D | null {
  const dpr = screen * Math.max(1, scale);
  const bw = Math.round(W * dpr);
  const bh = Math.round(H * dpr);
  if (canvas.width !== bw || canvas.height !== bh) {
    canvas.width = bw;
    canvas.height = bh;
  }
  const g = canvas.getContext('2d');
  if (!g) return null;
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, W, H);
  return g;
}

/** A bar's light from the centre line outward: its colour and alpha at the line, past the middle and at the end. */
export type Glow = readonly [Stop, Stop, Stop];
type Stop = readonly [colour: readonly number[], alpha: number];
/** Fill with `glow`, dimmed by `f`, for a bar from the centre line `y0` out to `ye`. */
export function fillGlow(g: CanvasRenderingContext2D, y0: number, ye: number, glow: Glow, f: number): void {
  const gr = g.createLinearGradient(0, y0, 0, ye);
  gr.addColorStop(0, rgba(glow[0][0], glow[0][1] * f));
  gr.addColorStop(0.55, rgba(glow[1][0], glow[1][1] * f));
  gr.addColorStop(1, rgba(glow[2][0], glow[2][1] * f));
  g.fillStyle = gr;
}

/** Bin `v`'s stereo output history into `[b0..b1]` slices of width `sliceS` seconds (max peak per slice). */
export function fillOutSlices(
  v: UnitMeterView | undefined,
  b0: number,
  b1: number,
  sliceS: number,
  maxCover: number,
  sliceL: Float32Array,
  sliceR: Float32Array,
): number {
  const count = v ? Math.min(v.outCount, OUT_HISTORY) : 0;
  if (v && count > 0) {
    const tStart = b0 * sliceS;
    for (let s = 0; s < count; s++) {
      const i = (v.outCount - 1 - s) % OUT_HISTORY;
      const a1 = v.outAt[i] / 1000;
      if (a1 < tStart) break;
      const before = s + 1 < count ? v.outAt[(v.outCount - 2 - s) % OUT_HISTORY] / 1000 : a1 - 1 / 60;
      const a0 = Math.max(before, a1 - maxCover);
      const L = v.outL[i];
      const R = v.outR[i];
      if (L <= 0 && R <= 0) continue;
      const first = Math.max(b0, Math.floor(a0 / sliceS));
      const last = Math.min(b1, Math.floor(a1 / sliceS));
      for (let b = first; b <= last; b++) {
        const j = b - b0;
        if (L > sliceL[j]) sliceL[j] = L;
        if (R > sliceR[j]) sliceR[j] = R;
      }
    }
  }
  return count;
}

/** Draw one vertical LED ladder channel; returns true if any segment or peak hold lit. */
export function drawOutLadder(
  g: CanvasRenderingContext2D,
  x: number,
  top: number,
  bot: number,
  floor: number,
  now: number,
  pk: number,
  clampPeak = false,
): boolean {
  const nc = Math.max(1, Math.floor((bot - top) / 4));
  const dbc = -floor / nc;
  const c0 = now > 0 ? (20 * Math.log10(Math.max(1e-6, now)) - floor) / dbc : -1;
  const rawCp = pk > 0 ? Math.floor((20 * Math.log10(Math.max(1e-6, pk)) - floor) / dbc) : -1;
  const cp = clampPeak && rawCp >= 0 ? Math.min(nc - 1, rawCp) : rawCp;
  let lit = false;
  for (let k = 0; k < nc; k++) {
    const y = bot - (k + 1) * 4 + 1;
    const db = floor + (k + 1) * dbc;
    const zone = db >= -3 ? 'r' : db >= -12 ? 'y' : 'g';
    const f = clamp(c0 - k, 0, 1);
    g.fillStyle = MET_OFF[zone];
    g.fillRect(x, y, 5, 3);
    if (f > 0.03) {
      g.fillStyle = rgba(MET[zone], 0.3 + 0.7 * f);
      g.fillRect(x, y, 5, 3);
      lit = true;
    } else if (k === cp && pk > 0) {
      g.fillStyle = rgba(MET[zone], 0.8);
      g.fillRect(x, y, 5, 3);
      lit = true;
    }
  }
  return lit;
}
