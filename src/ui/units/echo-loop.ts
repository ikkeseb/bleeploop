import { barSeconds, beatSeconds, repeatGain, stepSeconds, type EchoTempo } from './echo-time';
import { OUT_HISTORY, unitMeters, type UnitMeterView } from './unit-meters';

/**
 * The ECHO pedal's live OLED draw loop: stereo tape delay in the pedal's cool ice-blue palette.
 * Invariant 6: reads no Solid signal and writes none (`verify/guards/stage-draw.mjs` walks it).
 */

export interface EchoView {
  step: number;
  feedback: number;
  level: number;
  tempo: EchoTempo;
}

interface Glass {
  canvas: HTMLCanvasElement;
  unit: number;
  view: EchoView;
  drawn: number;
  src: UnitMeterView | undefined;
  laid: string;
  lit: boolean;
}

const glasses = new Set<Glass>();
let rafId = 0;

const LAG = 0.034;
const MAX_COVER = 0.05;
const FLOOR = -54;
const BARS = 2;

const ICE_HI: readonly number[] = [226, 244, 255];
const ICE: readonly number[] = [125, 211, 252];
const MET = { g: [79, 217, 143], y: [255, 176, 46], r: [255, 74, 90] } as const;
const MET_OFF = { g: '#1b2620', y: '#2e2716', r: '#4a2026' } as const;
const rgba = (c: readonly number[], a: number): string => `rgba(${c[0]},${c[1]},${c[2]},${a})`;

/** Glass geometry in CSS pixels, full (398x168) or narrow (398x112). */
export function echoGeometry(W: number, H: number) {
  const narrow = H < 140;
  const MX = W - 38;
  const X1 = MX - 16;
  const YC = narrow ? 59 : 86;
  const HALF = narrow ? 24 : 44;
  return {
    X0: 28,
    X1,
    MX,
    YC,
    HALF,
    notch: YC - HALF - 9,
    bracket: YC - HALF - 7,
    rule: YC + HALF + (narrow ? 5 : 6),
    print: H - (narrow ? 15 : 17),
    spanTop: 6,
    outTop: 6,
    lTop: YC - (narrow ? 18 : 28),
    rTop: YC + (narrow ? 6 : 16),
  };
}

export function registerEchoGlass(canvas: HTMLCanvasElement, unit: number, view: EchoView): () => void {
  const g: Glass = { canvas, unit, view, drawn: -1, src: undefined, laid: '', lit: false };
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

export function suspendEchoDraw(on: boolean): void {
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
    const w = g.view;
    const shown = Math.round(g.canvas.getBoundingClientRect().width);
    const laid = `${g.canvas.clientWidth}x${g.canvas.clientHeight}@${shown}:${w.step}:${w.feedback}:${w.level}:${w.tempo.bpm}:${w.tempo.beats}:${w.tempo.num}/${w.tempo.den}`;
    const fresh = v !== g.src || (v !== undefined && v.loud > g.drawn);
    if (!g.lit && laid === g.laid && !fresh) continue;
    const lit = drawGlass(g, v, now - LAG);
    if (lit === null) continue;
    g.lit = lit;
    g.drawn = version;
    g.src = v;
    g.laid = laid;
  }
  rafId = requestAnimationFrame(frame);
}

const height = (a: number, half: number): number => {
  const db = 20 * Math.log10(Math.max(1e-6, a));
  return Math.max(0, Math.min(1, (db - FLOOR) / -FLOOR)) * half;
};

let sliceL = new Float32Array(0);
let sliceR = new Float32Array(0);

function drawGlass(gl: Glass, v: UnitMeterView | undefined, t: number): boolean | null {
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
  const G = echoGeometry(W, H);
  const { X0, X1, MX, YC, HALF } = G;
  const view = gl.view;
  const beat = beatSeconds(view.tempo);
  const span = BARS * barSeconds(view.tempo);
  const T = stepSeconds(view.tempo, view.step);
  const pxs = (X1 - X0) / span;
  const X = (ago: number): number => X1 - ago * pxs;

  // Beat ruler and engraved centre line
  const beats = Math.round(span / beat);
  for (let b = 0; b <= beats; b++) {
    const bar = b % view.tempo.beats === 0;
    g.fillStyle = bar ? 'rgba(255,255,255,.22)' : 'rgba(255,255,255,.11)';
    g.fillRect(Math.round(X(b * beat)), G.rule, 1, bar ? 6 : 3);
  }
  g.fillStyle = 'rgba(255,255,255,.08)';
  g.fillRect(X0, G.rule, X1 - X0, 1);
  g.fillStyle = '#000';
  g.fillRect(X0, YC + 1, X1 - X0, 1);
  g.fillStyle = 'rgba(255,255,255,.15)';
  g.fillRect(X0, YC, X1 - X0, 1);

  // Ice-blue read heads with repeat gain brightness
  const heads = Math.floor(span / T + 1e-6);
  for (let k = 1; k <= heads; k++) {
    const x = Math.round(X(k * T)) + 0.5;
    const db = 20 * Math.log10(Math.max(1e-9, repeatGain(view.level, view.feedback, k)));
    const f = Math.max(0, 1 + db / 60);
    g.fillStyle = rgba(ICE, 0.05 + 0.2 * f * f);
    g.fillRect(x - 0.5, YC - HALF - 4, 1, 2 * HALF + 8);
    g.fillStyle = rgba(ICE_HI, 0.1 + 0.9 * f * f);
    g.beginPath();
    g.moveTo(x - 3.5, G.notch - 2.5);
    g.lineTo(x + 3.5, G.notch - 2.5);
    g.lineTo(x, G.notch + 2.5);
    g.closePath();
    g.fill();
  }
  // Write head at NOW and TIME bracket
  g.fillStyle = rgba(ICE_HI, 0.65);
  g.fillRect(X1, YC - HALF - 4, 1, 2 * HALF + 8);
  const xa = Math.round(X(T)) + 0.5;
  const xb = X1 + 0.5;
  const yb = G.bracket + 0.5;
  g.strokeStyle = rgba(ICE, 0.6);
  g.lineWidth = 1;
  g.beginPath();
  g.moveTo(xa, yb - 3);
  g.lineTo(xa, yb + 3);
  g.moveTo(xb, yb - 3);
  g.lineTo(xb, yb + 3);
  g.moveTo(xa, yb);
  g.lineTo(xb, yb);
  g.stroke();

  let lit = false;
  const sliceS = 3 / pxs;
  const b1 = Math.floor(t / sliceS);
  const n = Math.ceil((X1 - X0) / 3) + 2;
  const b0 = b1 - n + 1;
  if (sliceL.length < n) {
    sliceL = new Float32Array(n);
    sliceR = new Float32Array(n);
  }
  sliceL.fill(0, 0, n);
  sliceR.fill(0, 0, n);
  const count = v ? Math.min(v.outCount, OUT_HISTORY) : 0;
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
  g.save();
  g.beginPath();
  g.rect(X0, 0, X1 - X0, H);
  g.clip();
  for (let j = n - 1; j >= 0; j--) {
    const b = b0 + j;
    const x = X1 - (t - b * sliceS) * pxs - 2;
    if (x < X0 - 3) break;
    const u = Math.max(0, (x - X0) / (X1 - X0));
    const f = 0.28 + 0.72 * Math.pow(u, 1.1);
    for (const [p, dir] of [
      [sliceL[j], -1],
      [sliceR[j], 1],
    ] as const) {
      const h = height(p, HALF);
      if (h < 1.5) continue;
      lit = true;
      const ye = YC + dir * h;
      const gr = g.createLinearGradient(0, YC, 0, ye);
      gr.addColorStop(0, rgba(ICE, 0.1 * f));
      gr.addColorStop(0.55, rgba(ICE, 0.54 * f));
      gr.addColorStop(1, rgba(ICE_HI, 0.94 * f));
      g.fillStyle = gr;
      if (dir < 0) g.fillRect(x, ye, 2, h);
      else g.fillRect(x, YC + 1, 2, h);
    }
  }
  g.restore();

  // Stereo OUT ladders
  const top = YC - HALF;
  const bot = YC + HALF;
  const nc = Math.max(1, Math.floor((bot - top) / 4));
  const dbc = -FLOOR / nc;
  for (let ch = 0; ch < 2; ch++) {
    let now = 0;
    let pk = 0;
    if (v && count > 0) {
      const newest = v.outAt[(v.outCount - 1) % OUT_HISTORY] / 1000;
      for (let s = 0; s < count; s++) {
        const i = (v.outCount - 1 - s) % OUT_HISTORY;
        const age = newest - v.outAt[i] / 1000;
        if (age > 1) break;
        const a = ch === 0 ? v.outL[i] : v.outR[i];
        if (age <= 0.05 && a > now) now = a;
        if (a > pk) pk = a;
      }
      if (t - newest > 0.25) now = pk = 0;
    }
    const c0 = (20 * Math.log10(Math.max(1e-6, now)) - FLOOR) / dbc;
    const cp = Math.floor((20 * Math.log10(Math.max(1e-6, pk)) - FLOOR) / dbc);
    const x = MX + 2 + ch * 12;
    for (let k = 0; k < nc; k++) {
      const y = bot - (k + 1) * 4 + 1;
      const db = FLOOR + (k + 1) * dbc;
      const zone = db >= -3 ? 'r' : db >= -12 ? 'y' : 'g';
      const f = Math.max(0, Math.min(1, c0 - k));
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
  }
  return lit;
}
