import { createDrawLoop, fillOutSlices, prepCanvas, rgba } from './unit-draw';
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

const LAG = 0.034;
const MAX_COVER = 0.05;
const FLOOR = -60;
export const SPAN = 6;
const SLICE_PX = 2;
const SPECK = 0.75;

const TEAL_HI: readonly number[] = [214, 242, 250];
const TEAL_BODY: readonly number[] = [116, 204, 224];
const TEAL_DEEP: readonly number[] = [56, 152, 186];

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

const loop = createDrawLoop<Glass>('unit-draw:reverb', (glasses) => {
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
});

export function registerReverbGlass(canvas: HTMLCanvasElement, unit: number): () => void {
  return loop.add({ canvas, unit, drawn: -1, src: undefined, laid: '', lit: false });
}

export const suspendReverbDraw = (on: boolean): void => loop.suspend(on);

const height = (a: number, half: number): number => levelShare(20 * Math.log10(Math.max(1e-6, a))) * half;

let sliceL = new Float32Array(0);
let sliceR = new Float32Array(0);
let hL = new Float32Array(0);
let hR = new Float32Array(0);
let xs = new Float32Array(0);

function drawRoom(gl: Glass, v: UnitMeterView | undefined, t: number): boolean | null {
  const ctx = prepCanvas(gl.canvas);
  if (!ctx) return null;
  const { g, W, H } = ctx;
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
  const count = fillOutSlices(v, b0, b1, sliceS, MAX_COVER, sliceL, sliceR);
  const ahead = v !== undefined && count > 0 && v.outAt[(v.outCount - 1) % OUT_HISTORY] / 1000 > t;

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
