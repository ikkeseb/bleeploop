import { OUT_HISTORY, unitMeters, type UnitMeterView } from './unit-meters';

/**
 * The RING MOD pedal's live OLED draw loop: glowing amber sine carrier, stereo output energy,
 * log 20 Hz–1.5 kHz ruler with jewel cursor, and stereo OUT ladders.
 * Invariant 6: reads no Solid signal and writes none (`verify/guards/stage-draw.mjs` walks it).
 */

export const RING_FREQ_MIN = 20;
export const RING_FREQ_MAX = 1500;

export interface RingView {
  freq: number;
  level: number;
}

interface Glass {
  canvas: HTMLCanvasElement;
  unit: number;
  view: RingView;
  drawn: number;
  src: UnitMeterView | undefined;
  laid: string;
  resting: boolean;
}

const glasses = new Set<Glass>();
let rafId = 0;

const PEAK_HOLD_MS = 1000;
const FLOOR = -54;
const CYCLES_MIN = 1.5;
const CYCLES_MAX = 20;
const MAJOR_HZ = [20, 100, 440, 1500] as const;
const MINOR_HZ = [30, 50, 200, 300, 600, 1000] as const;
const A4_HZ = 440;

const AMBER_HI: readonly number[] = [255, 243, 224];
const AMBER: readonly number[] = [255, 176, 46];
const AMBER_DEEP: readonly number[] = [217, 119, 24];
const MET = { g: [79, 217, 143], y: [255, 176, 46], r: [255, 74, 90] } as const;
const MET_OFF = { g: '#1b2620', y: '#2e2716', r: '#4a2026' } as const;
const rgba = (c: readonly number[], a: number): string => `rgba(${c[0]},${c[1]},${c[2]},${a})`;
const clamp = (x: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, x));

export function freqFrac(hz: number): number {
  const f = clamp(hz, RING_FREQ_MIN, RING_FREQ_MAX);
  return Math.log(f / RING_FREQ_MIN) / Math.log(RING_FREQ_MAX / RING_FREQ_MIN);
}

/** Glass geometry in CSS pixels, full (362x168) or narrow (362x126). */
export function ringGeometry(W: number, H: number) {
  const narrow = H < 145;
  const MX = W - 38;
  const X1 = MX - 14;
  const YC = narrow ? 58 : 78;
  const HALF = narrow ? 28 : 42;
  return {
    X0: 26,
    X1,
    MX,
    YC,
    HALF,
    rule: narrow ? 96 : 136,
    print: H - 17,
    headTop: 6,
    readTop: 5,
    lTop: YC - (narrow ? 19 : 27),
    rTop: YC + (narrow ? 8 : 15),
  };
}

export function registerRingGlass(canvas: HTMLCanvasElement, unit: number, view: RingView): () => void {
  const g: Glass = { canvas, unit, view, drawn: -1, src: undefined, laid: '', resting: false };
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

export function suspendRingDraw(on: boolean): void {
  suspended = on;
  if (on) {
    if (rafId !== 0) cancelAnimationFrame(rafId);
    rafId = 0;
  } else if (glasses.size > 0 && rafId === 0) rafId = requestAnimationFrame(frame);
}

function frame(): void {
  rafId = 0;
  if (glasses.size === 0 || suspended) return;
  const now = performance.now();
  for (const g of glasses) {
    const v = unitMeters.get(g.unit);
    const version = v ? v.version : 0;
    const w = g.view;
    const shown = Math.round(g.canvas.getBoundingClientRect().width);
    const laid = `${g.canvas.clientWidth}x${g.canvas.clientHeight}@${shown}x${window.devicePixelRatio || 1}:${w.freq}:${w.level}`;
    if (g.resting && laid === g.laid && v === g.src) {
      if (version === g.drawn) continue;
      if (v !== undefined && v.loud <= g.drawn) {
        g.drawn = version;
        continue;
      }
    }
    const res = drawRingGlass(g, v, now);
    if (res === null) continue;
    g.resting = res;
    g.drawn = version;
    g.src = v;
    g.laid = laid;
  }
  rafId = requestAnimationFrame(frame);
}

const energyOf = (a: number): number => {
  if (a <= 0) return 0;
  const db = 20 * Math.log10(Math.max(1e-6, a));
  return clamp((db - FLOOR) / -FLOOR, 0, 1);
};

const edgeWindow = (p: number): number => {
  const t = 0.025;
  if (p < t) return 0.5 - 0.5 * Math.cos((Math.PI * p) / t);
  if (p > 1 - t) return 0.5 - 0.5 * Math.cos((Math.PI * (1 - p)) / t);
  return 1;
};

function drawRingGlass(gl: Glass, v: UnitMeterView | undefined, nowMs: number): boolean | null {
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

  const narrow = H < 145;
  const G = ringGeometry(W, H);
  const { X0, X1, MX, YC, HALF } = G;
  const spanW = X1 - X0;

  // Graticule & engraved zero line
  g.fillStyle = 'rgba(255,255,255,.05)';
  g.fillRect(X0, YC - HALF, spanW, 1);
  g.fillRect(X0, YC + HALF, spanW, 1);
  g.fillStyle = 'rgba(255,255,255,.025)';
  g.fillRect(X0, Math.round(YC - HALF * 0.5), spanW, 1);
  g.fillRect(X0, Math.round(YC + HALF * 0.5), spanW, 1);
  for (let q = 1; q < 4; q++) {
    g.fillRect(Math.round(X0 + (spanW * q) / 4), YC - HALF, 1, 2 * HALF);
  }
  g.fillStyle = '#000';
  g.fillRect(X0, YC + 1, spanW, 1);
  g.fillStyle = 'rgba(255,255,255,.16)';
  g.fillRect(X0, YC, spanW, 1);

  const count = v ? Math.min(v.outCount, OUT_HISTORY) : 0;
  let nowL = 0;
  let nowR = 0;
  let pkL = 0;
  let pkR = 0;
  if (v && count > 0) {
    const newest = (v.outCount - 1) % OUT_HISTORY;
    nowL = v.outL[newest];
    nowR = v.outR[newest];
    for (let s = 0; s < count; s++) {
      const i = (v.outCount - 1 - s) % OUT_HISTORY;
      if (nowMs - v.outAt[i] > PEAK_HOLD_MS) break;
      if (v.outL[i] > pkL) pkL = v.outL[i];
      if (v.outR[i] > pkR) pkR = v.outR[i];
    }
  }
  const envL = energyOf(nowL);
  const envR = energyOf(nowR);
  const uFreq = freqFrac(gl.view.freq);
  const cycles = CYCLES_MIN * Math.pow(CYCLES_MAX / CYCLES_MIN, uFreq);
  const restAmp = narrow ? 5 : 7;
  const ampL = restAmp + envL * (HALF - restAmp);
  const ampR = restAmp + envR * (HALF - restAmp);

  if (envL > 0.02) {
    g.fillStyle = rgba(AMBER, 0.18 * envL);
    g.fillRect(X0 + 6, Math.round(YC - ampL), spanW - 12, 1);
  }
  if (envR > 0.02) {
    g.fillStyle = rgba(AMBER, 0.18 * envR);
    g.fillRect(X0 + 6, Math.round(YC + ampR), spanW - 12, 1);
  }

  // Glowing amber energy columns
  if (envL > 0.015 || envR > 0.015) {
    for (let x = 0; x + 2 <= spanW; x += 3) {
      const p = (x + 1) / spanW;
      const w = edgeWindow(p);
      const s = Math.sin(p * cycles * Math.PI * 2);
      if (s > 0.01 && envL > 0.015) {
        const h = ampL * s * w;
        if (h >= 1.5) {
          const ye = YC - h;
          const gr = g.createLinearGradient(0, YC, 0, ye);
          gr.addColorStop(0, rgba(AMBER_DEEP, 0.08 * envL));
          gr.addColorStop(0.55, rgba(AMBER, 0.4 * envL));
          gr.addColorStop(1, rgba(AMBER_HI, 0.85 * envL));
          g.fillStyle = gr;
          g.fillRect(X0 + x, ye, 2, h);
        }
      } else if (s < -0.01 && envR > 0.015) {
        const h = ampR * -s * w;
        if (h >= 1.5) {
          const ye = YC + h;
          const gr = g.createLinearGradient(0, YC, 0, ye);
          gr.addColorStop(0, rgba(AMBER_DEEP, 0.08 * envR));
          gr.addColorStop(0.55, rgba(AMBER, 0.4 * envR));
          gr.addColorStop(1, rgba(AMBER_HI, 0.85 * envR));
          g.fillStyle = gr;
          g.fillRect(X0 + x, YC + 1, 2, h);
        }
      }
    }
  }

  // Carrier sine trace in amber
  const drawHalf = (upper: boolean, amp: number, env: number) => {
    g.save();
    g.beginPath();
    if (upper) g.rect(X0 - 1, YC - HALF - 3, spanW + 2, HALF + 4);
    else g.rect(X0 - 1, YC - 1, spanW + 2, HALF + 4);
    g.clip();
    g.beginPath();
    const steps = Math.max(spanW, Math.ceil(cycles * 24));
    for (let i = 0; i <= steps; i++) {
      const p = i / steps;
      const x = X0 + p * spanW;
      const s = Math.sin(p * cycles * Math.PI * 2);
      const y = YC - amp * s * edgeWindow(p);
      if (i === 0) g.moveTo(x, y);
      else g.lineTo(x, y);
    }
    g.strokeStyle = rgba(AMBER, 0.24 + 0.72 * env);
    g.lineWidth = 1.25 + 0.8 * env;
    g.lineJoin = 'round';
    g.stroke();
    g.restore();
  };
  drawHalf(true, ampL, envL);
  drawHalf(false, ampR, envR);

  // Log frequency ruler with lit amber fill bar and jewel cursor
  const xOfHz = (hz: number) => X0 + freqFrac(hz) * spanW;
  const xFreq = xOfHz(gl.view.freq);
  g.fillStyle = '#191d22';
  g.fillRect(X0, G.rule, spanW, 3);
  const grF = g.createLinearGradient(X0, 0, Math.max(X0 + 1, xFreq), 0);
  grF.addColorStop(0, rgba(AMBER_DEEP, 0.45));
  grF.addColorStop(1, rgba(AMBER, 0.92));
  g.fillStyle = grF;
  g.fillRect(X0, G.rule, Math.max(0, xFreq - X0), 3);
  g.fillStyle = 'rgba(255,255,255,.14)';
  for (const hz of MINOR_HZ) g.fillRect(Math.round(xOfHz(hz)), G.rule - 2, 1, 6);
  g.fillStyle = 'rgba(255,255,255,.28)';
  for (const hz of MAJOR_HZ) g.fillRect(Math.round(xOfHz(hz)), G.rule - 3, 1, 9);
  g.fillStyle = rgba(AMBER_HI, 0.35);
  g.fillRect(Math.round(xOfHz(A4_HZ)), G.rule - 5, 1, 4);
  const mx = Math.round(xFreq);
  g.fillStyle = '#fff3e0';
  g.fillRect(mx - 1.5, G.rule - 3, 3, 9);

  // Stereo OUT ladders
  const top = YC - HALF;
  const bot = YC + HALF;
  const nc = Math.max(1, Math.floor((bot - top) / 4));
  const dbc = -FLOOR / nc;
  let meterLit = false;
  for (let ch = 0; ch < 2; ch++) {
    const now = ch === 0 ? nowL : nowR;
    const pk = ch === 0 ? pkL : pkR;
    const c0 = now > 0 ? (20 * Math.log10(Math.max(1e-6, now)) - FLOOR) / dbc : -1;
    const cp = pk > 0 ? Math.min(nc - 1, Math.floor((20 * Math.log10(Math.max(1e-6, pk)) - FLOOR) / dbc)) : -1;
    const x = MX + 2 + ch * 12;
    for (let k = 0; k < nc; k++) {
      const y = bot - (k + 1) * 4 + 1;
      const db = FLOOR + (k + 1) * dbc;
      const zone = db >= -3 ? 'r' : db >= -12 ? 'y' : 'g';
      const f = clamp(c0 - k, 0, 1);
      g.fillStyle = MET_OFF[zone];
      g.fillRect(x, y, 5, 3);
      if (f > 0.03) {
        g.fillStyle = rgba(MET[zone], 0.3 + 0.7 * f);
        g.fillRect(x, y, 5, 3);
        meterLit = true;
      } else if (k === cp && pk > 0) {
        g.fillStyle = rgba(MET[zone], 0.8);
        g.fillRect(x, y, 5, 3);
        meterLit = true;
      }
    }
  }
  return envL <= 0.015 && envR <= 0.015 && !meterLit;
}
