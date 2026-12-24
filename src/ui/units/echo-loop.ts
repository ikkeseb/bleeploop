import { barSeconds, beatSeconds, repeatGain, stepSeconds, type EchoTempo } from './echo-time';
import { createGlassLoop, drawOutLadder, fillGlow, fillOutSlices, rgba, type Glow } from './unit-draw';
import { OUT_HISTORY } from './unit-meters';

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

const LAG = 0.034;
const MAX_COVER = 0.05;
const FLOOR = -54;
const BARS = 2;

const ICE_HI: readonly number[] = [226, 244, 255];
const ICE: readonly number[] = [125, 211, 252];
const GLOW: Glow = [[ICE, 0.1], [ICE, 0.54], [ICE_HI, 0.94]];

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

const height = (a: number, half: number): number => {
  const db = 20 * Math.log10(Math.max(1e-6, a));
  return Math.max(0, Math.min(1, (db - FLOOR) / -FLOOR)) * half;
};

let sliceL = new Float32Array(0);
let sliceR = new Float32Array(0);

export const echoGlass = createGlassLoop<EchoView>('unit-draw:echo', (g, { W, H, view }, v, now) => {
  const t = now / 1000 - LAG;
  const { X0, X1, MX, YC, HALF, ...G } = echoGeometry(W, H);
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
  const count = fillOutSlices(v, b0, b1, sliceS, MAX_COVER, sliceL, sliceR);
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
      fillGlow(g, YC, ye, GLOW, f);
      if (dir < 0) g.fillRect(x, ye, 2, h);
      else g.fillRect(x, YC + 1, 2, h);
    }
  }
  g.restore();

  // Stereo OUT ladders
  const top = YC - HALF;
  const bot = YC + HALF;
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
    if (drawOutLadder(g, MX + 2 + ch * 12, top, bot, FLOOR, now, pk)) lit = true;
  }
  return lit;
});
