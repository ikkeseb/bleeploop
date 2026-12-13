import { clamp, createDrawLoop, prepCanvas, rgba } from './unit-draw';
import { HISTORY, LEVEL_FLOOR, unitMeters, type UnitMeterView } from './unit-meters';

/**
 * The OTT's draw loop: one requestAnimationFrame loop for every OTT face's glass and every OTT plate's
 * miniature on screen, drawn from the units' plain meter mirror (`unit-meters.ts`, written by the feed).
 * Invariant 6: it reads no signal and writes none (`verify/guards/stage-draw.mjs` walks it).
 */

interface Glass {
  kind: 'glass';
  canvas: HTMLCanvasElement;
  values: HTMLElement[];
  unit: number;
  drawn: number;
  laid: string;
}
interface Mini {
  kind: 'mini';
  el: HTMLElement;
  unit: number;
  drawn: number;
}

/**
 * The glass's and the miniature's span: ±36 dB around 0, symmetric, every trace and cell clamped there (a
 * band's gain runs from about −26 to +50 dB; the read-out keeps the true number). The miniature's CSS
 * (`units.css`, `.unit-mini--ott`) divides by the same 36.
 */
export const OTT_SPAN = 36;
/** The "now" ladder's cells each way from 0 dB, so 3 dB a cell. */
const CELLS = 12;
const CELL_DB = OTT_SPAN / CELLS;

/** Frames in the held level peak: the last second. */
const PEAK_FRAMES = 60;

const LIFT: readonly number[] = [255, 243, 224];
const CUT: readonly number[] = [255, 176, 46];
const NEUT: readonly number[] = [214, 219, 225];
const UNLIT = '#121417';

/** Band layout geometry inside the OTT glass of CSS width `W` (shared by `OttFace.tsx` and `drawGlass`). */
export function ottGeometry(W: number) {
  const X0 = 34;
  const X1 = W - 6;
  const BW = (X1 - X0) / 3;
  const LAD = Math.min(46, Math.max(24, Math.round(BW * 0.25)));
  const MW = 5;
  const PAD = 8;
  const GAP = 6;
  const bx = (i: number): number => X0 + BW * i;
  const band = (i: number) => {
    const r = Math.round(bx(i + 1)) - PAD;
    const mx = r - MW;
    const lx = mx - GAP - LAD;
    return { tx0: Math.round(bx(i)) + PAD, tx1: lx - 3, lx, mx };
  };
  return { X0, X1, BW, LAD, MW, bx, band };
}

const loop = createDrawLoop<Glass | Mini>('unit-draw:ott', (items) => {
  for (const item of items) {
    const v = unitMeters.get(item.unit);
    const version = v ? v.version : 0;
    if (item.kind === 'glass') {
      const laid = `${item.canvas.clientWidth}x${item.canvas.clientHeight}@${Math.round(item.canvas.getBoundingClientRect().width)}:${item.canvas.dataset.y0}:${item.canvas.dataset.px}`;
      if ((version !== item.drawn || laid !== item.laid) && drawGlass(item, v)) {
        item.drawn = version;
        item.laid = laid;
      }
    } else if (version !== item.drawn) {
      item.drawn = version;
      for (let b = 0; b < 3; b++) item.el.style.setProperty(`--g${b}`, String(v?.bands ? span(v.gain[b]) : 0));
    }
  }
});

/** Draw an OTT face's glass for `unit` while it is mounted. */
export function registerOttGlass(canvas: HTMLCanvasElement, values: HTMLElement[], unit: number): () => void {
  return loop.add({ kind: 'glass', canvas, values, unit, drawn: -1, laid: '' });
}

/** Draw an OTT plate's miniature (three band bars, `--g0`..`--g2` in dB) for `unit` while it is mounted. */
export function registerOttMini(el: HTMLElement, unit: number): () => void {
  return loop.add({ kind: 'mini', el, unit, drawn: -1 });
}

export const suspendOttDraw = (on: boolean): void => loop.suspend(on);

const span = (db: number): number => clamp(db, -OTT_SPAN, OTT_SPAN);

function drawGlass(gl: Glass, v: UnitMeterView | undefined): boolean {
  const ctx = prepCanvas(gl.canvas);
  if (!ctx) return false;
  const { g, W, H } = ctx;
  const Y0 = Number(gl.canvas.dataset.y0) || 88;
  const PX = Number(gl.canvas.dataset.px) || 55.2 / OTT_SPAN;
  const G = ottGeometry(W);
  const { X0, X1, LAD, MW, bx, band } = G;
  const Y = (db: number): number => Y0 - db * PX;

  // Grid: ±12 and ±24 as fine lines, ±36 (the span's edge) stronger, engraved 0 dB line, band dividers,
  // one-second ticks
  for (const d of [OTT_SPAN, (OTT_SPAN * 2) / 3, OTT_SPAN / 3]) {
    g.fillStyle = d === OTT_SPAN ? 'rgba(255,255,255,.06)' : 'rgba(255,255,255,.04)';
    g.fillRect(X0 - 4, Y(d), X1 - X0 + 4, 1);
    g.fillRect(X0 - 4, Y(-d), X1 - X0 + 4, 1);
  }
  g.fillStyle = '#000';
  g.fillRect(X0 - 4, Y0 + 1, X1 - X0 + 4, 1);
  g.fillStyle = 'rgba(255,255,255,.2)';
  g.fillRect(X0 - 4, Y0, X1 - X0 + 4, 1);
  g.fillStyle = 'rgba(255,255,255,.09)';
  for (let i = 1; i < 3; i++) g.fillRect(Math.round(bx(i)), 6, 1, H - 24);
  g.fillStyle = 'rgba(255,255,255,.16)';
  for (let i = 0; i < 3; i++) {
    const { tx0, tx1 } = band(i);
    for (let s = 0; s <= 3; s++) g.fillRect(Math.round(tx1 - ((tx1 - tx0) * s) / 3), Y(-OTT_SPAN) + 1, 1, 4);
  }

  const n = v ? Math.min(v.count, HISTORY) : 0;
  for (let i = 0; i < 3; i++) {
    const { tx0, tx1, lx, mx } = band(i);
    const w = Math.max(8, tx1 - tx0);
    if (v && n > 0) {
      const newest = v.count - 1;
      const at = (x: number): number => {
        const back = Math.floor(((w - 1 - x) / w) * HISTORY);
        return back < n ? (newest - back) % HISTORY : -1;
      };
      const fade = (x: number): number => {
        const u = x / Math.max(1, w - 1);
        return Math.min(1, u * 6) * (0.16 + 0.84 * Math.pow(u, 1.25));
      };
      for (let x = 0; x + 2 <= w; x += 3) {
        const k = at(x + 1);
        if (k < 0) continue;
        const hi = v.gainMax[i][k];
        const lo = v.gainMin[i][k];
        const f = fade(x + 1);
        if (hi > 0.05) {
          const ye = Y(Math.min(hi, OTT_SPAN));
          const gr = g.createLinearGradient(0, Y0, 0, ye);
          gr.addColorStop(0, rgba(LIFT, 0.1 * f));
          gr.addColorStop(0.55, rgba(LIFT, 0.42 * f));
          gr.addColorStop(1, rgba(LIFT, 0.85 * f));
          g.fillStyle = gr;
          g.fillRect(tx0 + x, ye, 2, Y0 - ye);
        }
        if (lo < -0.05) {
          const ye = Y(Math.max(lo, -OTT_SPAN));
          const gr = g.createLinearGradient(0, Y0, 0, ye);
          gr.addColorStop(0, rgba(CUT, 0.1 * f));
          gr.addColorStop(0.55, rgba(CUT, 0.42 * f));
          gr.addColorStop(1, rgba(CUT, 0.85 * f));
          g.fillStyle = gr;
          g.fillRect(tx0 + x, Y0 + 1, 2, ye - Y0 - 1);
        }
      }
      for (let x = 0; x < w; x++) {
        const k = at(x);
        if (k < 0) continue;
        const f = fade(x);
        const lo = v.gainMin[i][k];
        const hi = v.gainMax[i][k];
        for (const [c, a, b] of [
          [LIFT, Math.max(0, lo), hi],
          [CUT, Math.min(0, hi), lo],
        ] as const) {
          if (c === LIFT ? b <= 0.05 : b >= -0.05) continue;
          let y0 = Math.min(Y(span(a)), Y(span(b)));
          let y1 = Math.max(Y(span(a)), Y(span(b)));
          if (y1 - y0 < 1.5) {
            const m = c === LIFT ? Y(span(b)) + 0.75 : Y(span(b)) - 0.75;
            y0 = m - 0.75;
            y1 = m + 0.75;
          }
          g.fillStyle = rgba(c, 0.95 * f);
          g.fillRect(tx0 + x, y0, 1, y1 - y0);
        }
      }
    }

    // NOW ladder: CELLS cells of CELL_DB each way from 0 dB
    const gv = v?.bands ? v.gain[i] : 0;
    const up = gv >= 0;
    const col = up ? LIFT : CUT;
    const mag = Math.abs(gv) / CELL_DB;
    const pitch = CELL_DB * PX;
    const cellH = Math.max(1.8, pitch - 1.5);
    for (let k = 1; k <= CELLS; k++) {
      const yu = Y0 - k * pitch + 0.75;
      const yd = Y0 + (k - 1) * pitch + 1.5;
      g.fillStyle = UNLIT;
      g.fillRect(lx, yu, LAD, cellH);
      g.fillRect(lx, yd, LAD, cellH);
      const f = clamp(mag - (k - 1), 0, 1);
      if (f > 0.03) {
        g.fillStyle = rgba(col, 0.12 + 0.88 * f);
        g.fillRect(lx, up ? yu : yd, LAD, cellH);
      }
    }

    // Band level meter
    const top = Y(OTT_SPAN) + 1;
    const bot = Y(-OTT_SPAN);
    const nc = Math.max(1, Math.floor((bot - top) / 4));
    const dbc = 60 / nc;
    const cells = (db: number): number => (db + 60) / dbc;
    let pk = LEVEL_FLOOR;
    if (v && n > 0) for (let s = 0; s < Math.min(n, PEAK_FRAMES); s++) pk = Math.max(pk, v.levelPeak[i][(v.count - 1 - s) % HISTORY]);
    const c0 = cells(v?.bands ? v.level[i] : LEVEL_FLOOR);
    const cp = Math.floor(cells(pk));
    for (let k = 0; k < nc; k++) {
      const y = bot - (k + 1) * 4 + 1;
      const f = clamp(c0 - k, 0, 1);
      g.fillStyle = UNLIT;
      g.fillRect(mx, y, MW, 3);
      if (f > 0.03) {
        g.fillStyle = rgba(NEUT, 0.1 + 0.56 * f);
        g.fillRect(mx, y, MW, 3);
      } else if (k === cp) {
        g.fillStyle = rgba(NEUT, 0.6);
        g.fillRect(mx, y, MW, 3);
      }
    }

    const el = gl.values[i];
    if (el) {
      const shown = Math.abs(gv) < 0.05 ? 0 : gv;
      const text = `${shown > 0 ? '+' : shown < 0 ? '−' : ''}${Math.abs(shown).toFixed(1)}`;
      const num = el.firstChild;
      if (num && num.textContent !== text) num.textContent = text;
      el.dataset.dir = shown > 0 ? 'up' : shown < 0 ? 'dn' : '';
    }
  }
  return true;
}
