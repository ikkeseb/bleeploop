import { OUT_HISTORY, unitMeters, type UnitMeterView } from './unit-meters';

/**
 * The REVERB pedal's live OLED draw loop: stereo hall tail in the pedal's luminous slate-teal palette.
 * Invariant 6: reads no Solid signal and writes none (`verify/guards/stage-draw.mjs` walks it).
 */

interface Glass {
  canvas: HTMLCanvasElement;
  unit: number;
  drawn: number;
  src: UnitMeterView | undefined;
  laid: string;
  lit: boolean;
}

const glasses = new Set<Glass>();
let rafId = 0;

const LAG = 0.034;
const MAX_COVER = 0.05;
const FLOOR = -60;
export const SPAN = 6;
const SLICE_PX = 2;
const SPECK = 0.75;

const TEAL_HI: readonly number[] = [214, 242, 250];
const TEAL_BODY: readonly number[] = [116, 204, 224];
const TEAL_DEEP: readonly number[] = [56, 152, 186];
const rgba = (c: readonly number[], a: number): string => `rgba(${c[0]},${c[1]},${c[2]},${a})`;

/** Glass geometry in CSS pixels, full (314x168) or narrow (314x126). */
export function reverbGeometry(W: number, H: number) {
  const narrow = H < 145;
  const YC = narrow ? 64 : 86;
  const HALF = narrow ? 34 : 52;
  return {
    X0: 36,
    X1: W - 26,
    YC,
    HALF,
    rule: YC + HALF + 6,
    print: H - 17,
    headTop: 6,
  };
}
export const DB_LINES: readonly number[] = [0, -20, -40];
export const levelShare = (db: number): number => Math.max(0, Math.min(1, (db - FLOOR) / -FLOOR));

export function registerReverbGlass(canvas: HTMLCanvasElement, unit: number): () => void {
  const g: Glass = { canvas, unit, drawn: -1, src: undefined, laid: '', lit: false };
  glasses.add(g);
  if (rafId === 0 && !suspended) rafId = requestAnimationFrame(frame);
  return () => {
    glasses.delete(g);
    if (glasses.size === 0 && rafId !== 0) {
      cancelAnimationFrame(rafId);
      rafId = 0;
    }
  };
}

let suspended = false;

export function suspendReverbDraw(on: boolean): void {
  suspended = on;
  if (on) {
    if (rafId !== 0) cancelAnimationFrame(rafId);
    rafId = 0;
  } else if (glasses.size > 0 && rafId === 0) rafId = requestAnimationFrame(frame);
}

function frame(): void {
  rafId = 0;
  if (glasses.size === 0 || suspended) return;
  const now = performance.now() / 1000;
  for (const g of glasses) {
    const v = unitMeters.get(g.unit);
    const version = v ? v.version : 0;
    const shown = Math.round(g.canvas.getBoundingClientRect().width);
    const laid = `${g.canvas.clientWidth}x${g.canvas.clientHeight}@${shown}x${window.devicePixelRatio || 1}`;
    const fresh = v !== g.src || (v !== undefined && v.loud > g.drawn);
    if (!g.lit && laid === g.laid && !fresh) continue;
    const lit = drawRoom(g, v, now - LAG);
    if (lit === null) continue;
    g.lit = lit;
    g.drawn = version;
    g.src = v;
    g.laid = laid;
  }
  rafId = requestAnimationFrame(frame);
}

const height = (a: number, half: number): number => levelShare(20 * Math.log10(Math.max(1e-6, a))) * half;

let sliceL = new Float32Array(0);
let sliceR = new Float32Array(0);
let hL = new Float32Array(0);
let hR = new Float32Array(0);
let xs = new Float32Array(0);

function drawRoom(gl: Glass, v: UnitMeterView | undefined, t: number): boolean | null {
  const cv = gl.canvas;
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
  const G = reverbGeometry(W, H);
  const { X0, X1, YC, HALF } = G;
  const pxs = (X1 - X0) / SPAN;
  const sliceS = SLICE_PX / pxs;

  const b1 = Math.floor(t / sliceS);
  const n = Math.ceil((X1 - X0) / SLICE_PX) + 3;
  const b0 = b1 - n + 1;
  if (sliceL.length < n) {
    sliceL = new Float32Array(n);
    sliceR = new Float32Array(n);
    hL = new Float32Array(n);
    hR = new Float32Array(n);
    xs = new Float32Array(n);
  }
  sliceL.fill(0, 0, n);
  sliceR.fill(0, 0, n);
  const count = v ? Math.min(v.outCount, OUT_HISTORY) : 0;
  const ahead = v !== undefined && count > 0 && v.outAt[(v.outCount - 1) % OUT_HISTORY] / 1000 > t;
  if (v && count > 0) {
    const tStart = b0 * sliceS;
    for (let s = 0; s < count; s++) {
      const i = (v.outCount - 1 - s) % OUT_HISTORY;
      const a1 = v.outAt[i] / 1000;
      if (a1 < tStart) break;
      const before = s + 1 < count ? v.outAt[(v.outCount - 2 - s) % OUT_HISTORY] / 1000 : a1 - 1 / 60;
      const a0 = Math.max(before, a1 - MAX_COVER);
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

  let lit = false;
  for (let j = 0; j < n; j++) {
    xs[j] = X1 - (t - (b0 + j) * sliceS) * pxs - SLICE_PX / 2;
    hL[j] = height(sliceL[j], HALF);
    hR[j] = height(sliceR[j], HALF);
    if (hL[j] >= SPECK || hR[j] >= SPECK) lit = true;
  }
  if (lit) {
    g.save();
    g.beginPath();
    g.rect(X0, 0, X1 - X0, H);
    g.clip();
    const body = g.createLinearGradient(0, YC - HALF, 0, YC + HALF);
    body.addColorStop(0, rgba(TEAL_BODY, 0.56));
    body.addColorStop(0.5, rgba(TEAL_DEEP, 0.16));
    body.addColorStop(1, rgba(TEAL_BODY, 0.56));
    g.fillStyle = body;
    g.beginPath();
    g.moveTo(xs[0], YC);
    for (let j = 0; j < n; j++) g.lineTo(xs[j], YC - hL[j]);
    g.lineTo(xs[n - 1], YC);
    for (let j = n - 1; j >= 0; j--) g.lineTo(xs[j], YC + hR[j]);
    g.closePath();
    g.fill();
    g.strokeStyle = rgba(TEAL_HI, 0.85);
    g.lineWidth = 1.25;
    g.lineJoin = 'round';
    for (const [h, dir] of [
      [hL, -1],
      [hR, 1],
    ] as const) {
      g.beginPath();
      let pen = false;
      for (let j = 0; j < n; j++) {
        const on = h[j] >= SPECK || (j > 0 && h[j - 1] >= SPECK) || (j + 1 < n && h[j + 1] >= SPECK);
        if (!on) {
          pen = false;
          continue;
        }
        if (pen) g.lineTo(xs[j], YC + dir * h[j]);
        else g.moveTo(xs[j], YC + dir * h[j]);
        pen = true;
      }
      g.stroke();
    }
    g.globalCompositeOperation = 'destination-in';
    const fade = g.createLinearGradient(X0, 0, X1, 0);
    fade.addColorStop(0, 'rgba(0,0,0,0.22)');
    fade.addColorStop(0.5, 'rgba(0,0,0,0.62)');
    fade.addColorStop(1, 'rgba(0,0,0,1)');
    g.fillStyle = fade;
    g.fillRect(X0, 0, X1 - X0, H);
    g.restore();
  }

  g.globalCompositeOperation = 'destination-over';
  for (const db of DB_LINES) {
    const d = levelShare(db) * HALF;
    g.fillStyle = db === 0 ? 'rgba(255,255,255,.12)' : 'rgba(255,255,255,.065)';
    g.fillRect(X0, Math.round(YC - d), X1 - X0, 1);
    g.fillRect(X0, Math.round(YC + d), X1 - X0, 1);
  }
  g.fillStyle = '#000';
  g.fillRect(X0, YC + 1, X1 - X0, 1);
  g.fillStyle = 'rgba(255,255,255,.15)';
  g.fillRect(X0, YC, X1 - X0, 1);
  g.fillStyle = rgba(TEAL_HI, 0.5);
  g.fillRect(X1, YC - HALF - 4, 1, 2 * HALF + 8);
  for (let s = 0; s <= SPAN; s++) {
    g.fillStyle = s % 2 === 0 ? 'rgba(255,255,255,.24)' : 'rgba(255,255,255,.12)';
    g.fillRect(Math.round(X1 - s * pxs), G.rule, 1, s % 2 === 0 ? 6 : 3);
  }
  g.fillStyle = 'rgba(255,255,255,.09)';
  g.fillRect(X0, G.rule, X1 - X0, 1);
  g.globalCompositeOperation = 'source-over';
  return lit || ahead;
}
