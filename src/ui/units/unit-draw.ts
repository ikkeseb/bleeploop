import { OUT_HISTORY, type UnitMeterView } from './unit-meters';

/**
 * Shared canvas, rAF-loop and meter-drawing helpers for the built-in unit faces (`ott-loop.ts`,
 * `echo-loop.ts`, `reverb-loop.ts`, `ring-loop.ts`). Pure of Solid (invariant 6; `verify/guards/stage-draw.mjs`
 * walks this via those loops).
 */

export const rgba = (c: readonly number[], a: number): string => `rgba(${c[0]},${c[1]},${c[2]},${a})`;
export const clamp = (x: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, x));

const MET = { g: [79, 217, 143], y: [255, 176, 46], r: [255, 74, 90] } as const;
const MET_OFF = { g: '#1b2620', y: '#2e2716', r: '#4a2026' } as const;

export function createDrawLoop<T>(name: string, onFrame: (items: Set<T>) => void) {
  const items = new Set<T>();
  let rafId = 0;
  let suspended = false;
  function frame(): void {
    rafId = 0;
    if (items.size === 0 || suspended) return;
    onFrame(items);
    rafId = requestAnimationFrame(frame);
  }
  Object.defineProperty(frame, 'name', { value: name });
  return {
    add(item: T): () => void {
      items.add(item);
      if (rafId === 0 && !suspended) rafId = requestAnimationFrame(frame);
      return () => {
        items.delete(item);
        if (items.size === 0 && rafId !== 0) {
          cancelAnimationFrame(rafId);
          rafId = 0;
        }
      };
    },
    suspend(on: boolean): void {
      suspended = on;
      if (on) {
        if (rafId !== 0) cancelAnimationFrame(rafId);
        rafId = 0;
      } else if (items.size > 0 && rafId === 0) rafId = requestAnimationFrame(frame);
    },
  };
}

/** Size `cv`'s backing store to its rendered DPR and clear it, returning the 2D context and CSS size. */
export function prepCanvas(cv: HTMLCanvasElement): { g: CanvasRenderingContext2D; W: number; H: number } | null {
  const W = cv.clientWidth;
  const H = cv.clientHeight;
  if (W === 0 || H === 0) return null;
  const dpr = (window.devicePixelRatio || 1) * Math.max(1, cv.getBoundingClientRect().width / W);
  const bw = Math.round(W * dpr);
  const bh = Math.round(H * dpr);
  if (cv.width !== bw || cv.height !== bh) {
    cv.width = bw;
    cv.height = bh;
  }
  const g = cv.getContext('2d');
  if (!g) return null;
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, W, H);
  return { g, W, H };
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
