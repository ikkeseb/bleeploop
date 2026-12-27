import { PEAK_FRAMES, clock, looper, sampleRate, type PeakView, type TrackState } from '../state/audio';
import { METER_FLOOR_DB, barNumbers, digitAdvance, meterFrac } from './marks';
import { masterBars } from './shared';
import {
  PART_AHEAD,
  PART_HOT,
  PART_ON,
  TONE_DUB,
  TONE_MUTED,
  TONE_PLAY,
  TONE_REC,
  TONE_STOPPED,
  cutAt,
  paint,
  prepare,
  rgbOf,
  waveLook,
  WaveInput,
  type WaveLook,
} from './wave-looks';

/**
 * Waveform + bar-grid + playhead renderer.
 *
 * OWNS: every looper canvas and the frame-driven chrome that rides the loop phase. Lanes are keyed by
 * canvas and each draws its track independently. (The stage view draws itself: `src/ui/stage/`.)
 *
 * A SINGLE requestAnimationFrame loop drives every registered track canvas. It reads the looper's
 * pre-computed peak arrays through non-reactive getters (`looper.peaksInto` / `phaseValue` / `stateOf`
 * / `recHeadFrac` / `recSpanFrames` / `masterFramesValue` — NO Solid signals in the per-frame path, per
 * invariant 6) and never scans raw PCM. Per track the waveform AND its bar grid are rasterised into an
 * off-screen canvas and cached, in the look the player picked (`wave-looks.ts`: the stripes, the dense
 * wave, the light bars or the smooth body, `plain`); a look that turns the part to come down
 * caches that part as a second bitmap; a fade caches its sounding colour beside its grey (`rasterise`).
 * The bitmaps are re-rasterised ONLY when the peaks change (version bump), the track state changes
 * (colour), the master loop length changes (grid geometry), a recording take's span changes (bin
 * placement), a fade begins or ends, the look changes, or the element resizes. Every frame the loop
 * repaints only what moved (`repaint`): the playhead's old and new columns, the played/to-come cut's
 * step either way, the dense look's trail, a fade's band edges, blitted from the cached bitmaps — a few
 * small `drawImage`s and a `fillRect` per track, holding 60fps with flat GC even with all five tracks live.
 * Nothing is drawn under the stage view or the tuner, which cover the lanes (`coverLanes`).
 *
 * The bar grid is derived from `masterBars()` (the shared bar-math in `shared.ts`) so it can
 * never disagree with the spoken loop length. That is the ONLY place Solid signals are read
 * (`clock.bpm()`, and the device's rate behind `sampleRate()`), and it is gated to a
 * master-length change (a rare structural event; BPM is locked for the life of a committed master)
 * inside the cached-bitmap path — never in the per-frame steady state. The meter's beats a bar arrive
 * plain, through `setGridBeats` (an effect in `Looper.tsx`); a new meter re-reads every lane's grid, since
 * two meters can share a master length (one 4/4 bar and two 6/8 bars at the same BPM). (A first take's opening span
 * reads the tempo once per take: the engine store takes it as the take starts, off the draw loop.)
 * `verify/guards/stage-draw.mjs` holds this module to that, the exception allowed by name.
 *
 * Solid only ever creates/destroys the <canvas> elements (the Looper component) and calls
 * `registerLane` / `unregisterLane`; all drawing lives here in plain TS.
 */

// Bar-grid tints — constant, not theme-dependent (based on the --surf-1 base tint). The ruler's bar numbers
// (the top row's only) are --faint, solid: 6.2:1 on the glass, read from the chair (`drawGrid`).
const GRID_BEAT = 'rgba(148,168,215,.065)'; // beat lines — a whisper
const GRID_BAR = 'rgba(148,168,215,.11)'; //   bar lines — readable, a step over the beats
/** The ruler (`drawGrid`), CSS px: its numbers' top margin, and the clear gap under them to the wave. */
const RULER_TOP = 4;
const RULER_GAP = 3;
/** A fading take's colour over its grey silhouette: a fixed step toward grey from the moment the fade
 * begins (`fadeLayer`), so a fade never reads as a plain playing take. */
const FADE_STEP = 0.42;
/** A muted lane that captures keeps its capture colour, a step down (its word says REC/OVERDUB). */
const MUTED_CAPTURE = 0.6;
/** The body's height as a share of the bins' mean |peak|, smoothed over a bin each side, so the body
 * carries the take and a lone spike does not jag its edge. Never past the bins' peak envelope. */
const BODY_K = 0.88;
/** The display's zoom: a level `v` is drawn at `ZOOM`·v up to the knee, eased into full scale above it
 * (`shown`), so a take at a working level fills its row while a louder one still draws taller and a
 * full-scale one stays inside the row. */
const ZOOM = 1.3;
/** The loudest peak's reach, as a share of half the well's height: the rows of the glass display meet
 * edge to edge, so a full-scale take keeps a little clear air above and below it. */
const WAVE_REACH = 0.94;
/** The playhead's width in CSS px, one width in every state: on a lane this many CSS px wide or wider
 * (a 2560 display) `PLAYHEAD_CSS_WIDE`, else `PLAYHEAD_CSS` (`repaint`). */
const PLAYHEAD_WIDE = 1600;
const PLAYHEAD_CSS = 2;
const PLAYHEAD_CSS_WIDE = 2.5;
/** The centre line's alpha in --faint: a guide under the wave, quieter than any wave. */
const MID_ALPHA = 0.45;
/** The meter's counted beats a bar (`setGridBeats`): the grid's beat lines, a bar line every `gridBeats`. */
let gridBeats = 4;
/**
 * FADE, per lane, a plain feed a Solid effect writes (`setLaneFade`, `Looper.tsx`): the device frame the
 * fade's stop lands on (none: no fade) and the frame heard as the lane began fading. The engine ramps a
 * fading lane's level as r², r running linearly from 1 at the press to 0 at the stop (`lf-engine`
 * `looper.rs`, `render`), so the draw loop knows the level the lane sounds at now.
 */
const fadeTo: number[] = [];
const fadeFrom: number[] = [];

interface LaneColors {
  /** An armed take's head, and a recording take's head and tape. */
  dub: string;
  rec: string;
  playhead: string;
  mid: string;
  /** The same tokens as packed RGB, for the looks' gradients, with the glass under them. */
  rgb: WaveInput['rgb'];
}

/** The layers laid on a lane since its loop was made or opened on this page. `kind`: 'adding' while one is played
 * in, 'in' once kept, 'out' while UNDO holds the last one back, 'none' before any. */
export interface LayerMark {
  kind: 'none' | 'adding' | 'in' | 'out';
  n: number;
}

interface Remaining {
  penEl?: HTMLDivElement;
  pen?: '' | 'heard' | 'rec' | 'dub';
  onLayer?: (mark: LayerMark) => void;
  el?: HTMLDivElement;
  bar: number;
  mode: string;
}

class Lane {
  constructor(
    readonly index: number,
    readonly canvas: HTMLCanvasElement,
    readonly ctx: CanvasRenderingContext2D,
    /** Off-screen cached waveform+grid bitmap (device pixels). */
    readonly wave: HTMLCanvasElement,
    readonly wctx: CanvasRenderingContext2D,
    readonly colors: LaneColors,
    readonly remaining?: Remaining,
  ) {
    this.wi = new WaveInput(colors.rgb);
  }
  /** Device-pixel backing-store size and the CSS size it was derived from. */
  dw = 0;
  dh = 0;
  cssW = -1;
  cssH = -1;
  dpr = 0;
  /** The element or the device-pixel ratio moved since the last measure (`sizes`, `markAllResized`). */
  resized = false;
  /** Dirty trackers — re-rasterise the bitmap when any of these change. */
  lastVersion = -2;
  /** The state at the last frame, drawn or covered (`coverLanes`): an overdub's start is seen by it. */
  seen: TrackState | '' = '';
  lastWaiting = false;
  lastState: TrackState | '' = '';
  /** Mute at the last rasterise — a muted take is drawn dimmed so silence reads from the stage. */
  lastMuted = false;
  /** Master loop length at the last rasterise — grid geometry changes when this does. */
  lastMasterFrames = -1;
  /** A recording take's span at the last rasterise (0: none) — its bins are placed over it. */
  lastSpan = 0;
  /** Grid cache: the bar count for `gridMaster`, recomputed (reading bpm) only when master changes. */
  gridMaster = -1;
  gridBars = 0;
  /** Cached bar-number font string (depends on dpr and the row's height) — so rasterise allocates nothing. */
  gridFont = '';
  /** The ruler's metrics for `rulerFont` (`drawGrid`): one digit's advance (every figure one width,
   * tabular), the digits' ascent, device px. `strip`: the band the ruler holds at the row's top at the last
   * rasterise (0: no ruler); the wave's reach stops under it. */
  rulerFont = '';
  digitW = 0;
  rulerAsc = 0;
  strip = 0;
  /** A fade at the last rasterise: `wave` holds the take grey, as it will be once stopped, and `fading`
   * (and `fadeAhead` where the look splits) the take sounding a step toward grey over it, each with the
   * grid (`fadeLayer`); `repaint` shows the sounding bitmaps inside the fade's band, `wave` outside it. */
  lastFading = false;
  fading: Fade | null = null;
  fadeAhead: Fade | null = null;
  /** The last rasterise drew a fade's bitmaps. */
  fadeOn = false;
  /** The fade's band at the last frame, device rows [bandTop, bandBot) (both 0: none). */
  bandTop = 0;
  bandBot = 0;
  /** The look at the last rasterise (`wave-looks.ts`). */
  lastLook: WaveLook | '' = '';
  /** The take as the looks read it (`wave-looks.ts`), reused by every rasterise. */
  readonly wi: WaveInput;
  /** A look that draws the part to come turned down (`split`): `wave` holds the take as played, `ahead`
   * the same take as to come, both over the grid; each frame shows `wave` left of the cut, `ahead` right
   * of it (`repaint`). Made on the first split rasterise. */
  split = false;
  ahead: Fade | null = null;
  /** The dense look's trail (`trail`): `hot` the take at full burn (no grid), laid over the played part
   * behind the head through `mask`'s ramp (`trailW` device px wide) on the scratch `burn` (`drawTrail`). */
  trail = false;
  hot: Fade | null = null;
  burn: Fade | null = null;
  mask: HTMLCanvasElement | null = null;
  trailW = 0;
  /** What the last frame drew over the bitmaps (`repaint`): the head's left edge (-1: none) and width,
   * the cut, the trail's span, so the next frame repaints only what moved. */
  lastHX = -1;
  lastHW = 0;
  lastCut = 0;
  lastT0 = 0;
  lastT1 = 0;
  headColor = '';
  /** The loop as an overdub began (`keepBase`): the layer laid since is what the peaks gained over it
   * (`layerOf`, into `nu`). */
  baseMin = new Float32Array(0);
  baseMax = new Float32Array(0);
  baseCount = 0;
  /** The loop with the last layer in it, kept once the overdub ends (`judgeLayer`), and what the mark says. */
  fullMin = new Float32Array(0);
  fullMax = new Float32Array(0);
  layers = 0;
  layerKind: LayerMark['kind'] = 'none';
  /** The mark to go back to when the overdub in flight leaves nothing, and when that one is judged (ms, 0: none). */
  layerWas: LayerMark['kind'] = 'none';
  judgeAt = 0;
  /** The kept wave from before the overdub in flight, to go back to if it is thrown away. */
  baseWas: [Float32Array<ArrayBuffer>, Float32Array<ArrayBuffer>] | null = null;
  lost = 0;
  /** Since when the wave has been neither with nor without the layer (ms, 0: it is one of them). */
  oddAt = 0;
  layerVersion = -1;
  penX = -1;
  penLvl = -1;
  penKind = '';
  nu = new Float64Array(0);
}

interface Fade {
  take: HTMLCanvasElement;
  tctx: CanvasRenderingContext2D;
}

/** The numerals' face, the `--font-num` token's stack (`src/app.css`), read once at the first mount. */
let numFamily = '';

/** The bar-number font at a given device-pixel ratio and row height (CSS px): the numerals' face
 * (`numFamily`) at 500, 12 px in a short row (a legend's floor, the app.css header's TYPE) up to 14 px in a
 * tall one (a 2560 display), so the pane's one ruler reads from the chair without shouting over the take. */
function gridFontFor(dpr: number, cssH: number): string {
  const px = Math.min(14, Math.max(12, cssH * 0.075));
  return `500 ${(px * dpr).toFixed(1)}px ${numFamily}`;
}

/**
 * The numerals' face is an `@font-face` (`src/app.css`) that loads on first use: a grid rasterised before
 * it is in draws a fallback face, and the cached bitmap keeps it until something else dirties the lane. So
 * the first lane asks for the face once, and when it lands every lane measures its ruler again and
 * re-rasterises (plain field writes, read by the draw loop's dirty check; no signal, invariant 6).
 */
let gridFontAsked = false;
function askGridFont(font: string): void {
  if (gridFontAsked) return;
  gridFontAsked = true;
  if (document.fonts.check(font)) return;
  document.fonts.load(font).then(
    () => {
      for (const lane of lanes.values()) {
        lane.rulerFont = '';
        lane.lastVersion = -2;
      }
    },
    // A face that fails to load or decode leaves the fallback in place; a rejection here would
    // otherwise surface as an unhandled one in the release log for a numeral nobody can fix at a jam.
    () => {},
  );
}

const lanes = new Map<HTMLCanvasElement, Lane>();

/** The command bar's parts that ride the same loop, each drawn once a frame. */
const riders = new Set<() => void>();

/** Draw `rider` every frame, starting the shared rAF loop if nothing else has; returns its stop. */
function ride(rider: () => void): () => void {
  riders.add(rider);
  startLoop();
  return () => {
    riders.delete(rider);
    stopIfIdle();
  };
}

/**
 * The command-bar ring dial (Transport.tsx): one SVG circle whose stroke-dashoffset follows the
 * plain loop phase; a signal here would be 40 writes/s from the drain timer (invariant 6), so the dial is
 * driven from this frame instead. Returns its stop.
 */
export function drawPhaseDial(el: SVGCircleElement, circumference: number): () => void {
  let last = -1;
  return ride(() => {
    const offset = circumference * (1 - looper.phaseValue());
    if (Math.abs(offset - last) < 0.05) return;
    last = offset;
    el.setAttribute('stroke-dashoffset', offset.toFixed(2));
  });
}

/** A level at or above this (linear; −1 dBFS) reads hot: the command bar's meter turns red. */
const HOT = 0.89;

/** Frames since the record meter's aria text was last written; at `ARIA_FRAMES` it is written again. */
const ARIA_FRAMES = 10;
let ariaTick = 0;

/**
 * The command-bar record-level meter rides the loop too: `--lvl` (0..1 over −60..0 dBFS, so a quiet
 * guitar and the AUTO threshold both land somewhere readable) on one element, `is-hot` above −1 dB,
 * aria-valuenow/aria-valuetext refreshed ~6×/s. The text says "near clipping" from that red, and
 * "clipping" only at full scale (a record level of 1 or more).
 * Transport.tsx puts the AUTO threshold on the same scale via `meterFrac` (a low-frequency effect, not
 * this loop). Returns its stop.
 */
export function drawInputMeter(el: HTMLElement): () => void {
  let last = -1;
  let wasHot = false;
  return ride(() => {
    const raw = looper.recordLevel();
    // Match the cyan tick's precision. A small change can take the level across it.
    const lvl = Math.round(meterFrac(raw) * 1000) / 1000;
    if (lvl !== last) {
      last = lvl;
      el.style.setProperty('--lvl', lvl.toFixed(3));
    }
    const hot = raw >= HOT;
    if (hot !== wasHot) {
      wasHot = hot;
      el.classList.toggle('is-hot', hot);
    }
    if (++ariaTick >= ARIA_FRAMES) {
      ariaTick = 0;
      el.setAttribute('aria-valuenow', lvl.toFixed(2));
      const db = Math.round(METER_FLOOR_DB + -METER_FLOOR_DB * lvl);
      el.setAttribute('aria-valuetext', `${db} dBFS${raw >= 1 ? ', clipping' : hot ? ', near clipping' : ''}`);
    }
  });
}

/** How long a slot card's meter holds its peak, and its CLIP lamp after a clip (ms). */
const HOLD_MS = 1500;
/** How fast a held peak falls once its hold ends (meter fraction per ms: the whole span in 2 s). */
const PEAK_FALL = 1 / 2000;

/**
 * A live slot's input meter (`SlotControls.tsx` `SlotMeter`): that slot's own input, full-width at the
 * foot of its card, readable from where the guitarist stands. It writes `--lvl` (the level), `--pk` (a
 * peak held HOLD_MS, then falling) and `is-clip` (lit HOLD_MS after the engine reported a sample at full
 * scale, never for a level merely near it), all as style writes from this loop, never a signal
 * (invariant 6). A clip is read off the store's clip counter and a peak off its untaken peak, so one
 * that arrived between two draws still lights the lamp or holds the peak (a clip's at full scale).
 */
interface CardMeter {
  el: HTMLElement;
  slot: 0 | 1;
  /** The `--lvl` and `--pk` last written. */
  lvl: number;
  pk: number;
  /** The held peak and when it was taken: it falls from there once HOLD_MS has passed. */
  held: number;
  heldAt: number;
  /** The store's clip count last seen, and until when the lamp stays lit. */
  clips: number;
  clipUntil: number;
  clip: boolean;
}
const cardMeters: [CardMeter | null, CardMeter | null] = [null, null];

function drawCardMeter(m: CardMeter, now: number): void {
  const lvl = meterFrac(looper.levelValue(m.slot));
  if (Math.abs(lvl - m.lvl) >= 0.005) {
    m.lvl = lvl;
    m.el.style.setProperty('--lvl', lvl.toFixed(3));
  }
  const clips = looper.clipCount(m.slot);
  if (clips !== m.clips) {
    m.clips = clips;
    m.clipUntil = now + HOLD_MS;
    m.held = 1;
    m.heldAt = now;
  }
  let pk = m.held - Math.max(0, now - m.heldAt - HOLD_MS) * PEAK_FALL;
  const peak = Math.max(lvl, meterFrac(looper.takePeak(m.slot)));
  if (peak >= pk) {
    m.held = pk = peak;
    m.heldAt = now;
  }
  if (Math.abs(pk - m.pk) >= 0.003) {
    m.pk = pk;
    m.el.style.setProperty('--pk', pk.toFixed(3));
  }
  const clip = now < m.clipUntil;
  if (clip !== m.clip) {
    m.clip = clip;
    m.el.classList.toggle('is-clip', clip);
  }
}

/** Register slot `slot`'s card meter (it went live). Starts the shared rAF loop if nothing else has. */
export function registerCardMeter(slot: 0 | 1, el: HTMLElement): void {
  // Already registered (an effect re-ran): keep its hold and its lamp.
  if (cardMeters[slot]?.el === el) return;
  // A clip or a peak from before the slot went live is not this meter's.
  looper.takePeak(slot);
  cardMeters[slot] = { el, slot, lvl: -1, pk: -1, held: 0, heldAt: 0, clips: looper.clipCount(slot), clipUntil: 0, clip: false };
  startLoop();
}

/** Unregister slot `slot`'s card meter and leave it dark; stops the loop when nothing else is registered. */
export function unregisterCardMeter(slot: 0 | 1, el: HTMLElement): void {
  if (cardMeters[slot]?.el === el) cardMeters[slot] = null;
  el.style.setProperty('--lvl', '0');
  el.style.setProperty('--pk', '0');
  el.classList.remove('is-clip');
  stopIfIdle();
}

/** The meter's counted beats a bar, from the Solid side (`Looper.tsx`): every lane's grid is drawn again
 * with them on its next frame. */
export function setGridBeats(beats: number): void {
  if (beats === gridBeats) return;
  gridBeats = beats;
  for (const lane of lanes.values()) {
    lane.gridMaster = -1;
    lane.lastMasterFrames = -1;
  }
}

// Once per change of beat, on the same heard frame as the head. Never start a second clock.
function drawRemaining(lane: Lane): void {
  const r = lane.remaining;
  if (!r?.el) return;
  const el = r.el;
  const waiting = r.mode === 'wait';
  const take = waiting ? 0 : looper.takeFramesValue(lane.index);
  const frames = take || looper.masterFramesValue();
  if (!r.mode || frames <= 0 || !r.bar) {
    if (!el.hidden) el.hidden = true;
    return;
  }
  const fraction = take ? looper.recHeadFrac(lane.index, take) : looper.phaseValue();
  const beats = Math.max(1, Math.round(frames / r.bar)) * gridBeats;
  const left = beats - Math.floor(fraction * beats + 1e-6);
  if (left <= 0) {
    el.hidden = true;
    return;
  }
  const last = left <= gridBeats;
  const value = last ? left : Math.ceil(left / gridBeats);
  const caption = waiting
    ? last ? 'COUNT-\nIN' : 'BARS\nTO GO'
    : last ? take ? 'LAST\nBAR' : 'LOOP\nEND' : take ? 'BARS\nLEFT' : 'BARS TO\nLOOP END';
  const number = el.firstElementChild!;
  const label = el.lastElementChild!;
  if (el.hidden) el.hidden = false;
  if (Number(number.textContent) !== value) number.textContent = String(value);
  if (label.textContent !== caption) {
    label.textContent = caption;
    el.classList.toggle('is-last', last);
    el.classList.toggle('is-take', !waiting);
  }
}

/**
 * The display's BAR.BEAT (Transport.tsx) is read off the same clock as the progress line, every frame:
 * the loop's phase, so a new clock anchor that moves the playhead moves the position with it (a read that
 * waited for the next beat once kept the bar a correction left behind). `grid` is plain: the loop's beats
 * (0 without a loop) and the beats a bar, kept by a Transport effect; the text is written only when it
 * changes (no signal, invariant 6). Returns its stop.
 */
export function drawPosition(el: HTMLElement, grid: { total: number; beats: number }): () => void {
  let last = '';
  return ride(() => {
    const { total, beats } = grid;
    let text = '—';
    if (total > 0 && beats > 0 && looper.masterFramesValue() > 0) {
      // a hair over, so a phase that lands a rounding error under a beat line counts that beat
      const at = Math.floor(looper.phaseValue() * total + 1e-6) % total;
      text = `${Math.floor(at / beats) + 1}.${(at % beats) + 1}`;
    }
    if (text === last) return;
    last = text;
    el.textContent = text;
  });
}

/** Start the shared rAF loop unless it runs. */
function startLoop(): void {
  if (rafId === 0) rafId = requestAnimationFrame(frame);
}

function stopIfIdle(): void {
  if (lanes.size === 0 && riders.size === 0 && !cardMeters[0] && !cardMeters[1] && rafId !== 0) {
    cancelAnimationFrame(rafId);
    rafId = 0;
  }
}
let rafId = 0;
/** Reused across all peak reads each frame so the loop allocates nothing. */
const peakScratch: PeakView = { min: null, max: null, count: 0, version: 0 };

/** Read the theme colours off an element's computed style once (they don't change at runtime). */
function readColors(el: HTMLElement): LaneColors {
  const cs = getComputedStyle(el);
  const v = (name: string, fallback: string): string => cs.getPropertyValue(name).trim() || fallback;
  const rec = v('--rec', '#ff4757');
  const dub = v('--dub', '#ffb02e');
  return {
    dub,
    rec,
    playhead: v('--text', '#eef1f8'),
    mid: v('--faint', '#7c8498'),
    rgb: {
      play: rgbOf(v('--play', '#2be48a'), 0x2be48a),
      rec: rgbOf(rec, 0xff4757),
      dub: rgbOf(dub, 0xffb02e),
      dim: rgbOf(v('--dim', '#bcc3d4'), 0xbcc3d4),
      glass: rgbOf(v('--glass', '#030304'), 0x030304),
    },
  };
}

/** A take's tone for its track state: a muted take that plays or stops is silent, so grey (the lane's word
 * says MUTED, `lane-state.ts`); a muted lane that captures keeps its capture tone. */
function toneOf(state: TrackState, muted: boolean): number {
  if (state === 'RECORDING') return TONE_REC;
  if (state === 'OVERDUBBING') return TONE_DUB;
  return muted ? TONE_MUTED : state === 'PLAYING' ? TONE_PLAY : TONE_STOPPED;
}

/**
 * A lane is re-measured only when a ResizeObserver or the window's resize (a zoom or a monitor change moves
 * the device-pixel ratio) says it moved, never by reading its size every frame.
 */
let sizes: ResizeObserver | null = null;
function markAllResized(): void {
  for (const lane of lanes.values()) lane.resized = true;
}

/** Re-measure the canvas and (re)size both backing stores to device pixels. Returns true if changed. */
function syncSize(lane: Lane): boolean {
  const cssW = lane.canvas.clientWidth;
  const cssH = lane.canvas.clientHeight;
  const dpr = self.devicePixelRatio || 1;
  if (cssW === lane.cssW && cssH === lane.cssH && dpr === lane.dpr) return false;
  lane.cssW = cssW;
  lane.cssH = cssH;
  lane.dpr = dpr;
  lane.dw = Math.max(1, Math.round(cssW * dpr));
  lane.dh = Math.max(1, Math.round(cssH * dpr));
  lane.gridFont = gridFontFor(dpr, cssH);
  lane.canvas.width = lane.dw;
  lane.canvas.height = lane.dh;
  lane.wave.width = lane.dw;
  lane.wave.height = lane.dh;
  return true;
}

/** Draw the bar/beat grid UNDER the wave, and on the pane's top row its one ruler, in a strip at the row's
 * top that the wave never reaches (`lane.strip`, `rasterise`). `bars` from the shared bar-math. */
function drawGrid(lane: Lane, bars: number): void {
  lane.strip = 0;
  if (bars <= 0) return;
  const { wctx, dw, dh, dpr } = lane;
  const total = bars * gridBeats;
  for (let i = 1; i < total; i++) {
    const gx = Math.round((i / total) * dw);
    wctx.fillStyle = i % gridBeats === 0 ? GRID_BAR : GRID_BEAT;
    wctx.fillRect(gx, 0, 1, dh);
  }
  // The bar numbers: every row draws the master loop's grid, so they would be one ruler five times over.
  // They go once, on the top row (an EMPTY one draws its grid too, so the ruler stands over the pane
  // whenever a loop exists), and not at all on a one-bar loop, where a lone 1 says nothing. Each number
  // hangs off the top of the bar line it names, as on a ruler: its left edge a hair right of the line, in
  // the numerals' face, every digit one advance wide (as tabular figures), in --faint (6.2:1 on the glass).
  if (lane.index !== 0 || bars < 2) return;
  wctx.font = lane.gridFont;
  if (lane.rulerFont !== lane.gridFont) {
    lane.digitW = digitAdvance(wctx);
    lane.rulerAsc = wctx.measureText('0').actualBoundingBoxAscent;
    lane.rulerFont = lane.gridFont;
  }
  wctx.fillStyle = lane.colors.mid;
  wctx.textAlign = 'center';
  wctx.textBaseline = 'alphabetic';
  const base = Math.round(RULER_TOP * dpr + lane.rulerAsc);
  barNumbers(wctx, bars, dw, lane.digitW, 1 + Math.round(4 * dpr), base);
  wctx.textAlign = 'start';
  lane.strip = base + Math.round(RULER_GAP * dpr);
}

/**
 * The slopes of the monotone cubic through row `y`'s first `count` knots (sign `s`: +1 for a top edge or
 * a level, −1 for a bottom edge), per knot into `sl`: the slope arriving from the left at `sl[into + p]`,
 * leaving to the right at `sl[out + p]`. A knot's slope is the harmonic mean of the secants either side
 * (Fritsch–Butland: zero at an extreme or a flat side, no overshoot). At a PINCH, a knot whose magnitude
 * is a strict local minimum (two lobes meeting), each side instead takes its own secant times the join's
 * depth (twice its dip below the nearer neighbour, as a share of it, at most 1), so a deep join is a clean
 * point, not a flat shoulder, and a shallow dip in a sustained tone stays round. That slope is at most
 * the secant's, so a segment still never passes its knots: no invented data. Once per row per rasterise,
 * all arithmetic inline and written to `sl`: no double crosses a call (the looks' per-column `hermite`
 * stays small enough to inline; with the pinch inside it, it did not, ~1.3 MB/s in a take).
 */
function slopes(
  y: Float32Array | Float64Array,
  s: number,
  count: number,
  sl: Float32Array,
  into: number,
  out: number,
): void {
  const last = count - 1;
  for (let p = 0; p < count; p++) {
    const ya = y[p > 0 ? p - 1 : 0];
    const yk = y[p];
    const yb = y[p < last ? p + 1 : last];
    const dl = yk - ya;
    const dr = yb - yk;
    let mi = dl * dr <= 0 ? 0 : (2 * dl * dr) / (dl + dr);
    let mo = mi;
    const a = s * ya;
    const k = s * yk;
    const b = s * yb;
    if (k < a && k < b) {
      const w = depth(k, a < b ? a : b);
      mi = w * dl;
      mo = w * dr;
    }
    sl[into + p] = mi;
    sl[out + p] = mo;
  }
}

/** A pinch's depth, 0..1: twice the dip of its knot `k` below `near` (its nearer neighbour), as a share
 * of it, at most 1 (a knot at or under zero: 1). Called from `slopes` only, its result stored straight
 * into a typed array. */
function depth(k: number, near: number): number {
  if (k <= 0) return 1;
  const w = 2 * (1 - k / near);
  return w < 0 ? 0 : w > 1 ? 1 : w;
}

/** A level (>= 0, linear) as drawn, 0..1 of the reach: `ZOOM`·v eased into 1 by a soft knee,
 * g / (1 + g⁴)^¼: proportional within 3 % up to 0.45 of full scale (about −7 dBFS), and rising all the
 * way, so a louder take always draws taller. */
function shown(v: number): number {
  const g = v * ZOOM;
  const g2 = g * g;
  return g / Math.sqrt(Math.sqrt(1 + g2 * g2));
}

/** Bin `p`'s value in `a`, the index held to the take (its first and last bins hold past its ends). */
function at(a: Float32Array, p: number, last: number): number {
  return a[p < 0 ? 0 : p > last ? last : p];
}

/** Bin `p`'s mean |peak|, (|min| + |max|) / 2: we only have min/max bins. */
function meanPeak(min: Float32Array, max: Float32Array, p: number, last: number): number {
  const lo = at(min, p, last);
  const hi = at(max, p, last);
  return ((lo < 0 ? -lo : lo) + (hi < 0 ? -hi : hi)) / 2;
}

/** The body's level at bin `p`: its mean |peak| smoothed over a bin each side (1-2-1, centred, so the
 * body neither lags nor leads the take), and never above the bin's own: smoothing pulls a spike down
 * into the outer, it never swells the body ahead of an attack. */
function level(min: Float32Array, max: Float32Array, p: number, last: number): number {
  const own = meanPeak(min, max, p, last);
  const smooth = (meanPeak(min, max, p - 1, last) + 2 * own + meanPeak(min, max, p + 1, last)) / 4;
  return smooth < own ? smooth : own;
}

/** A lane's extra bitmap (`f`, made here when null: a fade's, the looks' to-come and trail ones), sized to
 * `w` x `h`: the cached path only (`rasterise`), so the draw loop allocates nothing. Null: no context. */
function layerFor(f: Fade | null, w: number, h: number): Fade | null {
  if (!f) {
    const take = document.createElement('canvas');
    const tctx = take.getContext('2d');
    if (!tctx) return null;
    f = { take, tctx };
  }
  if (f.take.width !== w || f.take.height !== h) {
    f.take.width = w;
    f.take.height = h;
  }
  return f;
}

/** The lane's fade canvas (`Lane.fading`), made on its first fade and resized with the lane. Null (no
 * context): the lane draws its fade as a plain playing take. */
function fadeFor(lane: Lane): Fade | null {
  lane.fading = layerFor(lane.fading, lane.dw, lane.dh);
  return lane.fading;
}

/** Start a fade's sounding bitmap `f`: a copy of `wave` (the grid and the take grey, as it will be once
 * stopped), its context left at `FADE_STEP` alpha for the take in its sounding colour, which the caller
 * draws next and then sets the alpha back to 1. */
function fadeLayer(lane: Lane, f: Fade): CanvasRenderingContext2D {
  const g = f.tctx;
  g.globalAlpha = 1;
  g.clearRect(0, 0, lane.dw, lane.dh);
  g.drawImage(lane.wave, 0, 0);
  g.globalAlpha = FADE_STEP;
  return g;
}

/** The dense look's trail reach behind the head, CSS px, and its ramp's power (brightest at the head). */
const TRAIL_CSS = 84;
const TRAIL_POW = 2.2;

/** The trail's ramp: `tw` px wide, 1 tall, alpha (1 − d/tw)^TRAIL_POW at a distance d left of the head
 * (its right edge). Null: no context. */
function trailMask(tw: number): HTMLCanvasElement | null {
  const c = document.createElement('canvas');
  c.width = tw;
  c.height = 1;
  const g = c.getContext('2d');
  if (!g) return null;
  const img = g.createImageData(tw, 1);
  for (let i = 0; i < tw; i++) {
    img.data[4 * i] = img.data[4 * i + 1] = img.data[4 * i + 2] = 255;
    img.data[4 * i + 3] = Math.round(255 * Math.pow(1 - (tw - i - 0.5) / tw, TRAIL_POW));
  }
  g.putImageData(img, 0, 0);
  return c;
}

/** Keep the loop as an overdub begins (`view`'s bins), so `layerOf` can tell the layer laid since. */
function keepBase(lane: Lane, view: PeakView): void {
  const { min, max, count } = view;
  lane.baseCount = 0;
  if (!min || !max) return;
  if (lane.baseMin.length < count) {
    const size = Math.max(256, count, 2 * lane.baseMin.length);
    lane.baseMin = new Float32Array(size);
    lane.baseMax = new Float32Array(size);
  }
  for (let p = 0; p < count; p++) {
    lane.baseMin[p] = min[p];
    lane.baseMax[p] = max[p];
  }
  lane.baseCount = count;
}

/** The layer an overdub has laid over the loop it began on, per bin on the display's scale: the level the
 * bin gained, as two uncorrelated parts sum (√(now² − then²); a bin that lost level, under a DUB FEEDBACK
 * below 1, adds none). The feed carries one summed buffer per lane, so this is read, not sent. */
function layerOf(lane: Lane, min: Float32Array, max: Float32Array, count: number): Float64Array {
  if (lane.nu.length < lane.wi.z) lane.nu = new Float64Array(lane.wi.z);
  const nu = lane.nu;
  const last = count - 1;
  const bl = lane.baseCount - 1;
  for (let p = 0; p < count; p++) {
    const now = level(min, max, p, last);
    const was = p <= bl ? level(lane.baseMin, lane.baseMax, p, bl) : 0;
    const d = now * now - was * was;
    nu[p] = d > 0 ? shown(Math.sqrt(d) * BODY_K) : 0;
  }
  return nu;
}

/**
 * Draw the take `rasterise` left in the lane's `wi` in `look` (`wave-looks.ts`): into `wave` as played and,
 * where the look splits (a running loop), into `ahead` as to come over a copy of the grid and, for the
 * dense look's trail, into `hot` at full burn. A fade (`f`) draws the take grey in `wave` and sounding,
 * a step toward grey, in `f` as played and in `fadeAhead` as to come: the split holds through a fade. The
 * plain body never splits.
 */
function drawLook(lane: Lane, look: WaveLook, state: TrackState, tone: number, mul: number, f: Fade | null): void {
  const { wctx, dw, dh, dpr, wi: w } = lane;
  const splits = look !== 'plain';
  const n = prepare(look, w);
  if (f) {
    paint(look, w, wctx, n, TONE_STOPPED, PART_ON);
    const g = fadeLayer(lane, f);
    paint(look, w, g, n, TONE_PLAY, PART_ON);
    g.globalAlpha = 1;
    if (!splits) return;
    lane.fadeAhead = layerFor(lane.fadeAhead, dw, dh);
    if (lane.fadeAhead) {
      const a = fadeLayer(lane, lane.fadeAhead);
      paint(look, w, a, n, TONE_PLAY, PART_AHEAD);
      a.globalAlpha = 1;
      lane.split = true;
    }
    return;
  }
  if (splits && (state === 'PLAYING' || state === 'OVERDUBBING')) {
    lane.ahead = layerFor(lane.ahead, dw, dh);
    if (lane.ahead) {
      const a = lane.ahead.tctx;
      a.clearRect(0, 0, dw, dh);
      a.drawImage(lane.wave, 0, 0); // the grid, before the played take lands on it
      a.globalAlpha = mul;
      paint(look, w, a, n, tone, PART_AHEAD);
      a.globalAlpha = 1;
      lane.split = true;
    }
    if (look === 'dense' && tone !== TONE_MUTED && lane.split) {
      const tw = Math.max(1, Math.round(TRAIL_CSS * dpr));
      lane.hot = layerFor(lane.hot, dw, dh);
      lane.burn = layerFor(lane.burn, tw, dh);
      if (!lane.mask || lane.mask.width !== tw) lane.mask = trailMask(tw);
      if (lane.hot && lane.burn && lane.mask) {
        const h = lane.hot.tctx;
        h.clearRect(0, 0, dw, dh);
        h.globalAlpha = mul;
        paint(look, w, h, n, tone, PART_HOT);
        h.globalAlpha = 1;
        lane.trailW = tw;
        lane.trail = true;
      }
    }
  }
  wctx.globalAlpha = mul;
  paint(look, w, wctx, n, tone, PART_ON);
  wctx.globalAlpha = 1;
}

/**
 * Rasterise the bar grid + the waveform body into the off-screen bitmap. All of this is the
 * CACHED-BITMAP path — it runs only on a dirty frame, never in the per-frame steady state.
 *
 * The wave is a take's bins on the display's scale (`shown`: the outer peaks, and the BODY, `BODY_K` of the
 * bins' mean |peak|, smoothed over a bin each side), drawn as the look has it (`drawLook`). While a take
 * records (`span` > 0, its `recSpanFrames`) each bin sits at its frame over the span, so the recorded region
 * ends at `WaveInput.end` and, on a later take, the remainder gets the dotted rec-red "tape to fill" guide.
 */
function rasterise(
  lane: Lane,
  count: number,
  min: Float32Array | null,
  max: Float32Array | null,
  state: TrackState,
  masterFrames: number,
  muted: boolean,
  span: number,
  fade: boolean,
): void {
  const { wctx, dw, dh, dpr } = lane;
  wctx.clearRect(0, 0, dw, dh);
  wctx.globalAlpha = 1;
  lane.split = false;
  lane.trail = false;
  lane.fadeOn = false;

  const midY = dh / 2;

  // Bar grid, UNDER the wave. Bar count comes from the shared Looper.tsx helper; it (and the one
  // bpm signal read) is cached and only recomputed when the master loop length changes.
  if (masterFrames !== lane.gridMaster) {
    lane.gridMaster = masterFrames;
    lane.gridBars = masterFrames > 0 ? masterBars(masterFrames, clock.bpm(), sampleRate(), gridBeats) : 0;
  }
  drawGrid(lane, lane.gridBars);
  // The peak's reach in px: headroom so loud transients never reach the row's edge, and on the top row
  // never into the ruler's strip (`drawGrid`), so no wave covers a bar number. The centre line stays the
  // row's, on the axis the lane's head shares, so a loud top row draws a little smaller than the rest; a
  // row too short for both keeps at least 60 % of its reach.
  const reach = midY * WAVE_REACH;
  const below = midY - lane.strip;
  const A = lane.strip > 0 && below < reach ? Math.max(below, reach * 0.6) : reach;

  // Bins across the full width: a recording take's span in bins, else the loop's `count`. While a take
  // records, bin b sits at b·PEAK_FRAMES/span of the width whatever the record head does, so a drawn
  // feature holds still as bins arrive and moves only when the span grows (a free take passing the loop,
  // a first take doubling its window). `cols` is the recorded region.
  const across = span > 0 ? span / PEAK_FRAMES : count;
  const cols = span > 0 ? Math.min(dw, Math.ceil((count / across) * dw)) : dw;

  // Centre line vs "tape to fill": while a later track is laying down a take, the mid line becomes a
  // dotted rec-red guide over the not-yet-recorded remainder; otherwise it is a plain faint centre line.
  // (A first take's span is only a window, not its length → plain line, no tape.) Armed / count-in /
  // listening is not a take yet (span 0): plain line, no tape (the chrome says ARMED).
  const hasTape = span > 0 && masterFrames > 0;

  // The centre line runs where no take is drawn (a take carries its own 1 px trace through silence), so
  // it never strikes through a quiet grey take.
  const hasTake = count > 0 && min !== null && max !== null && cols >= 1;
  const from = hasTake ? cols : 0;
  if (!hasTape && from < dw) {
    wctx.fillStyle = lane.colors.mid;
    wctx.globalAlpha = MID_ALPHA;
    wctx.fillRect(from, Math.round(midY), dw - from, 1);
    wctx.globalAlpha = 1;
  }

  // The wave: the take as the looks read it, then the look the player picked.
  if (hasTake && min && max) {
    const w = lane.wi;
    if (w.lv.length < count) {
      const size = Math.max(256, count, 2 * w.lv.length);
      w.lv = new Float64Array(size);
      w.hs = new Float32Array(size);
      w.ls = new Float32Array(size);
      w.sl = new Float32Array(6 * size);
      w.z = size;
    }
    const { lv, hs, ls, sl, z } = w;
    for (let p = 0; p < count; p++) {
      lv[p] = shown(level(min, max, p, count - 1) * BODY_K);
      const hi = max[p];
      const lo = min[p];
      hs[p] = hi > 0 ? shown(hi) : -shown(-hi);
      ls[p] = lo > 0 ? shown(lo) : -shown(-lo);
    }
    slopes(hs, 1, count, sl, 0, z);
    slopes(ls, -1, count, sl, 2 * z, 3 * z);
    slopes(lv, 1, count, sl, 4 * z, 5 * z);
    const look = waveLook();
    w.dw = dw;
    w.dh = dh;
    w.dpr = dpr;
    w.wide = lane.cssW >= PLAYHEAD_WIDE;
    w.A = A;
    // Where the recorded region ends (device px): the take's last bin, a crisp cut while it records.
    w.end = span > 0 ? Math.min(dw, (count / across) * dw) : dw;
    w.beats = gridBeats;
    w.count = count;
    w.across = across;
    w.bars = lane.gridBars;
    w.nu = look !== 'plain' && state === 'OVERDUBBING' && lane.baseCount > 0 ? layerOf(lane, min, max, count) : null;
    const tone = toneOf(state, muted);
    const mul = muted && (tone === TONE_REC || tone === TONE_DUB) ? MUTED_CAPTURE : 1;
    const f = fade ? fadeFor(lane) : null;
    lane.fadeOn = f !== null;
    drawLook(lane, look, state, tone, mul, f);
  }

  // Dotted rec-red "tape to fill" over the remainder to the right of the recorded region.
  if (hasTape) {
    wctx.fillStyle = lane.colors.rec;
    wctx.globalAlpha = 0.5;
    const dashY = Math.round(midY - dpr / 2);
    const dashH = Math.max(1, Math.round(dpr));
    const dashW = Math.max(1, Math.round(3 * dpr));
    const step = Math.max(2, Math.round(7 * dpr));
    for (let x = cols + Math.round(6 * dpr); x < dw; x += step) {
      wctx.fillRect(x, dashY, dashW, dashH);
    }
    wctx.globalAlpha = 1;
  }
}

/** The moving head's x for a track (device px; -1: none), its colour into `lane.headColor`. */
function headOf(lane: Lane, state: TrackState, waiting: boolean): number {
  const { dw } = lane;
  lane.headColor = lane.colors.playhead;
  if (state === 'RECORDING' && waiting) {
    // Armed for the downbeat: a warm white head (no colour before sound) rides the master phase in sync with the
    // other lanes. A count-in (a first take's, or a later take's from stopped loops, which
    // restart from the top on its downbeat) and AUTO LISTEN have no phase to ride → no head at all.
    if (looper.masterFramesValue() > 0 && !looper.countingValue()) {
      return looper.phaseValue() * dw;
    }
    return -1;
  }
  if (state === 'RECORDING') {
    // The head sweeps the exact span the bins were rasterised over (`lane.lastSpan`, updated from
    // `recSpanFrames` before `repaint`): never re-read `recSpanFrames` here, or a clock tick mid-frame
    // draws the head over the new span while the cached bitmap still holds the old one. -1 (no track
    // yet): the right edge.
    const frac = looper.recHeadFrac(lane.index, lane.lastSpan);
    lane.headColor = lane.colors.rec;
    return frac < 0 ? dw - lane.dpr : frac * dw;
  }
  // An overdub's head stays warm white like a playing one: the take is amber already, an amber head
  // would vanish inside its body, and the heads line up down the display as one line.
  if (state === 'PLAYING' || state === 'OVERDUBBING') return looper.phaseValue() * dw;
  // STOPPED / EMPTY: no playhead.
  return -1;
}

/**
 * Lay the cached bitmaps over the lane's columns [x0, x1) and rows [y0, y1), cleared first: `wave` left of
 * the cut, `ahead` right of it on a split look. In a fade (`fade`) the band [bandTop, bandBot) shows the
 * take sounding (`fading` left of the cut, `fadeAhead` right of it) and the rows outside it `wave`, the
 * take grey: the colour sinks toward the centre line as the level falls. Integer blits, no allocation.
 */
function blit(lane: Lane, x0: number, x1: number, y0: number, y1: number, cut: number, fade: boolean): void {
  if (x1 <= x0 || y1 <= y0) return;
  const { ctx } = lane;
  ctx.clearRect(x0, y0, x1 - x0, y1 - y0);
  const c = cut < x0 ? x0 : cut > x1 ? x1 : cut;
  if (!fade || !lane.fading) {
    rows(ctx, lane.wave, x0, c, y0, y1);
    if (lane.ahead) rows(ctx, lane.ahead.take, c, x1, y0, y1);
    return;
  }
  const b0 = lane.bandTop > y0 ? lane.bandTop : y0;
  const b1 = lane.bandBot < y1 ? lane.bandBot : y1;
  if (b1 <= b0) {
    rows(ctx, lane.wave, x0, x1, y0, y1);
    return;
  }
  rows(ctx, lane.wave, x0, x1, y0, b0);
  rows(ctx, lane.wave, x0, x1, b1, y1);
  rows(ctx, lane.fading.take, x0, c, b0, b1);
  rows(ctx, (lane.fadeAhead ?? lane.fading).take, c, x1, b0, b1);
}

/** Copy `src`'s rect [x0, x1) x [y0, y1) onto `ctx` in place (nothing when empty). */
function rows(ctx: CanvasRenderingContext2D, src: HTMLCanvasElement, x0: number, x1: number, y0: number, y1: number): void {
  if (x1 > x0 && y1 > y0) ctx.drawImage(src, x0, y0, x1 - x0, y1 - y0, x0, y0, x1 - x0, y1 - y0);
}

/**
 * Draw a lane's frame over what the last one left: the cached bitmaps (`blit`), the dense look's trail and
 * one crisp head. `full` (the bitmap changed, a resize) or a wrap (the head or the cut jumped back more
 * than half the row) repaints the row; otherwise only the columns that moved: the old and new head, the
 * cut's step in either direction (a clock correction can move it back a few px), the trail's old and new
 * span. A fade (`to` >= 0, its bitmaps cached) adds its band: the rows the band's edges crossed since the
 * last frame repaint across the row (`blit`). Integer blits, no allocation.
 */
function repaint(lane: Lane, state: TrackState, waiting: boolean, full: boolean, to: number): void {
  const { ctx, dw, dh } = lane;
  const x = headOf(lane, state, waiting);
  let hx = -1;
  let hw = 0;
  if (x >= 0) {
    // One crisp solid line, no glow columns, one width in every state: 2 CSS px, 2.5 on a wide lane (3
    // device px on a 2560 display at 100 %), so the head is found from the chair.
    hw = Math.max(1, Math.round(lane.dpr * (lane.cssW >= PLAYHEAD_WIDE ? PLAYHEAD_CSS_WIDE : PLAYHEAD_CSS)));
    const px = Math.round(x - hw / 2);
    hx = px < 0 ? 0 : px > dw - hw ? dw - hw : px;
  }
  const cut = lane.split && x >= 0 ? cutAt(lane.wi, x) : dw;
  let t0 = 0;
  let t1 = 0;
  if (lane.trail && x >= 0) {
    t1 = Math.round(x);
    t1 = t1 < 0 ? 0 : t1 > dw ? dw : t1;
    t0 = t1 - lane.trailW < 0 ? 0 : t1 - lane.trailW;
  }
  // A fade's band: the rows the take sounds in, about the centre line, as tall as the level the lane
  // sounds at now. That level is the engine's ramp, r², r falling linearly from the fade's start to its
  // stop (`to`), so the colour sinks into the grey as the fade runs and is gone at the stop.
  const fade = to >= 0 && lane.fadeOn && lane.fading !== null && lane.fading.take.width === dw;
  let b0 = 0;
  let b1 = 0;
  if (fade) {
    const from = fadeFrom[lane.index] ?? 0;
    let r = (to - looper.heardFrameValue()) / Math.max(1, to - from);
    r = r < 0 ? 0 : r > 1 ? 1 : r;
    const half = (dh / 2) * r * r;
    b0 = Math.round(dh / 2 - half);
    b1 = Math.round(dh / 2 + half);
    if (b1 <= b0) b0 = b1 = 0;
  }
  const wrap =
    (lane.lastHX >= 0 && hx >= 0 && lane.lastHX - hx > dw / 2) || (lane.lastCut < dw && lane.lastCut - cut > dw / 2);
  const whole = full || wrap;
  let x0 = 0;
  let x1 = dw;
  if (!whole) {
    x0 = dw;
    x1 = 0;
    if (lane.lastHX >= 0) {
      x0 = lane.lastHX;
      x1 = lane.lastHX + lane.lastHW;
    }
    if (hx >= 0) {
      if (hx < x0) x0 = hx;
      if (hx + hw > x1) x1 = hx + hw;
    }
    if (cut !== lane.lastCut) {
      const lo = cut < lane.lastCut ? cut : lane.lastCut;
      const hi = cut < lane.lastCut ? lane.lastCut : cut;
      if (lo < x0) x0 = lo;
      if (hi > x1) x1 = hi;
    }
    if (lane.lastT1 > lane.lastT0) {
      if (lane.lastT0 < x0) x0 = lane.lastT0;
      if (lane.lastT1 > x1) x1 = lane.lastT1;
    }
    if (t1 > t0) {
      if (t0 < x0) x0 = t0;
      if (t1 > x1) x1 = t1;
    }
    // The band's edges moved: the rows between the old edge and the new, across the row (the head and
    // the trail are drawn again below, over them).
    if (fade && (b0 !== lane.bandTop || b1 !== lane.bandBot)) {
      const pb0 = lane.bandTop;
      const pb1 = lane.bandBot;
      lane.bandTop = b0;
      lane.bandBot = b1;
      if (pb1 <= pb0 || b1 <= b0) blit(lane, 0, dw, 0, dh, cut, true);
      else {
        blit(lane, 0, dw, pb0 < b0 ? pb0 : b0, pb0 < b0 ? b0 : pb0, cut, true);
        blit(lane, 0, dw, pb1 < b1 ? pb1 : b1, pb1 < b1 ? b1 : pb1, cut, true);
      }
      if (hx >= 0) {
        if (hx < x0) x0 = hx;
        if (hx + hw > x1) x1 = hx + hw;
      }
      if (t1 > t0) {
        if (t0 < x0) x0 = t0;
        if (t1 > x1) x1 = t1;
      }
    }
  }
  lane.bandTop = b0;
  lane.bandBot = b1;
  lane.lastHX = hx;
  lane.lastHW = hw;
  lane.lastCut = cut;
  lane.lastT0 = t0;
  lane.lastT1 = t1;
  if (x1 <= x0) return;
  blit(lane, x0, x1, 0, dh, cut, fade);
  if (t1 > t0) drawTrail(lane, t0, t1);
  if (hx >= 0) {
    ctx.fillStyle = lane.headColor;
    ctx.fillRect(hx, 0, hw, dh);
  }
}

/** The dense look's trail over [t0, t1) (its right end the head): the take at full burn (`hot`) masked by
 * the ramp's matching part on the scratch `burn`, laid over the played take. Three blits. */
function drawTrail(lane: Lane, t0: number, t1: number): void {
  const { hot, burn, mask, dh } = lane;
  if (!hot || !burn || !mask) return;
  const w = t1 - t0;
  const g = burn.tctx;
  g.globalCompositeOperation = 'copy';
  g.drawImage(hot.take, t0, 0, w, dh, 0, 0, w, dh);
  g.globalCompositeOperation = 'destination-in';
  g.drawImage(mask, lane.trailW - w, 0, w, 1, 0, 0, w, dh);
  g.globalCompositeOperation = 'source-over';
  lane.ctx.drawImage(burn.take, 0, 0, w, dh, t0, 0, w, dh);
}

/** Lane `index` fades out and stops at device frame `stopAt` (null: it does not fade). From a Solid
 * effect (`Looper.tsx`); the fade began as the lane's first `stopAt` lands, so its start is the frame heard
 * now (within the feed's latency of the press). */
export function setLaneFade(index: number, stopAt: number | null): void {
  if (stopAt === null) {
    fadeTo[index] = -1;
    return;
  }
  if (fadeTo[index] === stopAt) return;
  fadeTo[index] = stopAt;
  fadeFrom[index] = looper.heardFrameValue();
}

/** The stage view or the tuner covers the lanes and the command bar (`src/app.tsx`). */
let covered = false;

/**
 * Stop drawing the lanes and the command bar's riders while a full-window layer covers them. The loop runs
 * on for what a later frame could not make up: the loop as an overdub begins (`keepBase`) and the slot
 * cards' held peaks and clips. The first frame after `on` goes false draws what moved meanwhile: every
 * dirty tracker still holds what is on the canvas. It writes the record meter's aria text too.
 */
export function coverLanes(on: boolean): void {
  covered = on;
  if (!on) ariaTick = ARIA_FRAMES;
}

/** The single rAF loop: draw every registered lane, then schedule the next frame. */
/** How far the lane's wave now stands from the kept one (the sum over its bins); -1 where they do not compare. */
function waveGap(view: PeakView, min: Float32Array, max: Float32Array, count: number, flip = false): number {
  if (!view.min || !view.max || view.count !== count || count === 0) return -1;
  let d = 0;
  for (let p = 0; p < count; p++) {
    const q = flip ? count - 1 - p : p;
    d += Math.abs(view.min[q] - min[p]) + Math.abs(view.max[q] - max[p]);
  }
  return d;
}
function markLayer(lane: Lane, kind: LayerMark['kind'], n: number): void {
  if (kind === lane.layerKind && n === lane.layers) return;
  lane.layerKind = kind;
  lane.layers = n;
  lane.remaining?.onLayer?.({ kind, n });
}
/** The overdub in flight, or the one just ended, left nothing: the mark and its waves as they stood before it. */
function dropLayer(lane: Lane): void {
  lane.judgeAt = 0;
  if (lane.baseWas) {
    [lane.baseMin, lane.baseMax] = lane.baseWas;
    lane.baseCount = lane.baseMin.length;
    lane.baseWas = null;
  }
  markLayer(lane, lane.layerWas, lane.layerWas === 'out' ? lane.layers : Math.max(0, lane.layers - 1));
}
const JUDGE_MS = 160;
/** An UNDO's or a lost layer's wave can reach the page in parts: only one that stays odd this long ends the mark. */
const ODD_MS = 1000;
/** The layer mark's own reading. The feed says neither a number of layers nor whether UNDO holds one out, so
 * both are read off the wave: an overdub that left the wave as it was laid none, and after one the wave stands at
 * the loop with it or without it, played either way round (REV). A wave that is neither (TRIM) ends the mark: no
 * mark says less than a wrong one. */
function judgeLayer(lane: Lane, state: TrackState, was: TrackState | '', now: number): void {
  if (state === 'EMPTY' || state === 'RECORDING') {
    lane.judgeAt = 0;
    markLayer(lane, 'none', 0);
    return;
  }
  const lost = looper.lostLayersOf(lane.index);
  if (lost !== lane.lost) {
    lane.lost = lost;
    dropLayer(lane);
    return;
  }
  if (state === 'OVERDUBBING') {
    if (was === 'OVERDUBBING') return;
    lane.oddAt = 0;
    lane.layerWas = lane.layerKind;
    // over a layer held out, the new one takes its place
    markLayer(lane, 'adding', lane.layerKind === 'out' ? lane.layers : lane.layers + 1);
    return;
  }
  if (was === 'OVERDUBBING') lane.judgeAt = now + JUDGE_MS;
  if (lane.judgeAt === 0 && lane.layerKind !== 'in' && lane.layerKind !== 'out') return;
  if (lane.judgeAt > now) return;
  looper.peaksInto(lane.index, peakScratch);
  if (lane.judgeAt === 0 && peakScratch.version === lane.layerVersion) {
    if (lane.oddAt > 0 && now - lane.oddAt > ODD_MS) {
      lane.oddAt = 0;
      markLayer(lane, 'none', 0);
    }
    return;
  }
  lane.layerVersion = peakScratch.version;
  const base = waveGap(peakScratch, lane.baseMin, lane.baseMax, lane.baseCount);
  if (lane.judgeAt > 0) {
    lane.judgeAt = 0;
    // A silent overdub is a layer to the engine: it is what UNDO now takes back, and one held out before it is gone.
    if (base >= 0 && base < 0.01) lane.layers--;
    const { min, max, count } = peakScratch;
    if (!min || !max) return;
    lane.fullMin = min.slice(0, count);
    lane.fullMax = max.slice(0, count);
    const n = lane.layers;
    lane.layers = -1; // said again whatever it said before
    markLayer(lane, n > 0 ? 'in' : 'none', n);
    return;
  }
  const count = lane.baseCount;
  const full = waveGap(peakScratch, lane.fullMin, lane.fullMax, count);
  if (base < 0 || full < 0) {
    lane.oddAt ||= now;
    return;
  }
  const without = Math.min(base, waveGap(peakScratch, lane.baseMin, lane.baseMax, count, true));
  const within = Math.min(full, waveGap(peakScratch, lane.fullMin, lane.fullMax, count, true));
  let layer = 0;
  for (let p = 0; p < count; p++) layer += Math.abs(lane.fullMin[p] - lane.baseMin[p]) + Math.abs(lane.fullMax[p] - lane.baseMax[p]);
  // Reversed bins straddle the frames differently, so near is a fraction of the layer's own size.
  if (Math.min(without, within) > 0.35 * layer + 0.01) {
    lane.oddAt ||= now;
    return;
  }
  lane.oddAt = 0;
  markLayer(lane, without < within ? 'out' : 'in', lane.layers);
}

/** The pen: the live input's level where the playhead stands, at the lane's left edge while nothing runs or the
 * take still waits. Style writes only, on change. */
const PEN_INSET = 13; // CSS px: the whole capsule stays on the glass
function drawPen(lane: Lane): void {
  const r = lane.remaining;
  const el = r?.penEl;
  if (!r || !el) return;
  const kind = r.pen ?? '';
  if (kind !== lane.penKind) {
    lane.penKind = kind;
    el.hidden = kind === '';
    el.dataset.pen = kind;
  }
  if (kind === '') return;
  const waiting = looper.waitingOf(lane.index);
  const head = waiting || lane.lastHX < 0 ? 0 : Math.round((lane.lastHX + lane.lastHW / 2) / (lane.dpr || 1));
  const x = Math.max(PEN_INSET, Math.min(lane.cssW - PEN_INSET, head));
  if (x !== lane.penX) {
    lane.penX = x;
    el.style.transform = `translateX(${x}px)`;
  }
  const lvl = Math.round(meterFrac(looper.recordLevel()) * 50) / 50;
  if (lvl !== lane.penLvl) {
    lane.penLvl = lvl;
    el.style.setProperty('--lvl', String(lvl));
  }
}

function frame(now: number): void {
  for (const lane of lanes.values()) {
    const state = looper.stateOf(lane.index);
    const was = lane.seen;
    if (state !== lane.seen) {
      if (state === 'OVERDUBBING') {
        lane.baseWas = [lane.baseMin.slice(0, lane.baseCount), lane.baseMax.slice(0, lane.baseCount)];
        keepBase(lane, looper.peaksInto(lane.index, peakScratch));
        lane.lastVersion = -2;
      }
      lane.seen = state;
    }
    judgeLayer(lane, state, was, now);
    if (covered) {
      // Another loop may land on the old length at another tempo: its grid is counted again.
      if (looper.masterFramesValue() !== lane.lastMasterFrames) lane.gridMaster = lane.lastMasterFrames = -1;
      continue;
    }
    drawRemaining(lane);
    const sizeChanged = lane.resized && syncSize(lane);
    lane.resized = false;
    const muted = looper.mutedOf(lane.index);
    const master = looper.masterFramesValue();
    // Armed / count-in / AUTO LISTEN: the chrome says ARMED/LISTENING, so the well draws no rec-red.
    const waiting = state === 'RECORDING' && looper.waitingOf(lane.index);
    // A take laying down audio places its bins over its span: re-placed when that span grows.
    const span = state === 'RECORDING' && !waiting ? looper.recSpanFrames(lane.index) : 0;
    looper.peaksInto(lane.index, peakScratch);
    // A FADE draws on a playing take that sounds (a muted one is grey already) over a running loop.
    const to = fadeTo[lane.index] ?? -1;
    const fade = to >= 0 && state === 'PLAYING' && !muted && master > 0 && peakScratch.count > 0;

    const look = waveLook();
    const dirty =
      sizeChanged ||
      peakScratch.version !== lane.lastVersion ||
      state !== lane.lastState ||
      waiting !== lane.lastWaiting ||
      muted !== lane.lastMuted ||
      master !== lane.lastMasterFrames ||
      span !== lane.lastSpan ||
      fade !== lane.lastFading ||
      look !== lane.lastLook;
    if (dirty) {
      rasterise(lane, peakScratch.count, peakScratch.min, peakScratch.max, state, master, muted, span, fade);
      lane.lastFading = fade;
      lane.lastVersion = peakScratch.version;
      lane.lastWaiting = waiting;
      lane.lastState = state;
      lane.lastMuted = muted;
      lane.lastMasterFrames = master;
      lane.lastSpan = span;
      lane.lastLook = look;
    }

    // Draw only when the bitmap changed this frame OR the lane carries a MOVING playhead
    // (RECORDING/PLAYING/OVERDUBBING), and then only what moved (`repaint`). A static lane (EMPTY/STOPPED)
    // has no playhead, so redrawing it every frame is pixel-identical wasted work. The moving→STOPPED edge
    // is itself a state change, so it lands in `dirty` that frame and repaints the row playhead-free
    // before the lane goes quiet. Still no signal reads and no allocation here (invariant 6).
    const moving = state === 'RECORDING' || state === 'PLAYING' || state === 'OVERDUBBING';
    if (dirty || moving) repaint(lane, state, waiting, dirty, fade ? to : -1);
    drawPen(lane);
  }
  if (!covered) for (const rider of riders) rider();
  for (const m of cardMeters) if (m) drawCardMeter(m, now);
  rafId = requestAnimationFrame(frame);
}

/** Register a canvas that draws track `index`. Starts the shared rAF loop on the first lane. */
export function registerLane(index: number, canvas: HTMLCanvasElement, remaining?: Remaining): void {
  const ctx = canvas.getContext('2d');
  const wave = document.createElement('canvas');
  const wctx = wave.getContext('2d');
  if (!ctx || !wctx) {
    console.warn(`[waveform] 2D context unavailable for track ${index}; waveform disabled`);
    return;
  }

  if (!numFamily) {
    numFamily = getComputedStyle(canvas).getPropertyValue('--font-num').trim() || "'Instrument Sans', system-ui, sans-serif";
  }
  const lane = new Lane(index, canvas, ctx, wave, wctx, readColors(canvas), remaining);
  syncSize(lane);
  lanes.set(canvas, lane);
  if (!sizes) {
    sizes = new ResizeObserver((entries) => {
      for (const e of entries) {
        const resized = lanes.get(e.target as HTMLCanvasElement);
        if (resized) resized.resized = true;
      }
    });
    window.addEventListener('resize', markAllResized);
  }
  sizes.observe(canvas);
  askGridFont(lane.gridFont);

  startLoop();
}

/**
 * The recording span (frames) lane `index`'s canvas was last rasterised over (0 when not recording).
 * Read by browser probes (`window.__lf.drawnSpan`, `verify/probes/wave-steady.mjs`) so a drawn frame is
 * judged against the span it was drawn for rather than a fresh `Date.now()` read of `recSpanFrames`.
 * @public
 */
export function drawnSpan(index: number): number {
  for (const lane of lanes.values()) if (lane.index === index) return lane.lastSpan;
  return 0;
}

/** Unregister a canvas. Stops the shared rAF loop when nothing is registered any more. */
export function unregisterLane(canvas: HTMLCanvasElement): void {
  lanes.delete(canvas);
  sizes?.unobserve(canvas);
  stopIfIdle();
}
