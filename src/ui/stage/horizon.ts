import { PEAK_FRAMES, looper } from '../state/audio';
import { LANES, feed, type LaneKind } from './stage-feed';
import { COLUMNS, LANE_HALF, LANE_PITCH, WAKE, Z_FAR, createHorizonGL, createUniforms, rgbInto, type HorizonGL } from './horizon-gl';
import {
  ALPHAS,
  clamp,
  createStamp,
  decay,
  env,
  holdsAudio,
  hudBand,
  hudMsg,
  hudPad,
  laneChanged,
  light,
  mutedLook,
  peaks,
  sampleEnvelope,
  waitColor,
  type Palette,
  type StageViewDef,
  type Surface,
  type ViewDraw,
} from './visual';

/**
 * HORIZON: the five loops as five lanes of road in perspective, rolling toward the player. Each loop
 * stands on its lane as a run of blades, its level their height; the now line near the bottom edge is
 * where the loop is heard, what is coming runs away to the horizon and what has just played slides past
 * under it. Beat and bar lines travel with the loop. The live input is the sun on the horizon.
 *
 * `horizon-gl.ts` draws the picture on a canvas of its own; this module blits it onto the stage canvas
 * (on software GL through a small copy, taken every few frames) and draws the lane pads over it (the
 * numbers, lit in their lane's colour by what it sounds, the selected one warm white). A take in flight
 * writes its blades from the now line away down the road, over a loop or before one: placed where the
 * loop will play them, most of a later take would stand at the horizon. When it closes into playing, a
 * wave of light runs down its lane and leaves the loop rolling; a take closed with PLAY/STOP lands
 * STOPPED, and its lane turns to the stopped look with no wave. With no GL to be had (none in the browser,
 * a lost context, shaders that do not build) the pads, true to the looper, stand on the plain ground.
 */

const DIGITS = ['1', '2', '3', '4', '5'];
/** Where the horizon and the now line stand, of the stage's height. */
const HORIZON = 0.31;
const NOW = 0.76;
/** Software GL: frames a picture stands while only its motion moves on. Its GL draw is many frames' script
 * time, so it is spread over them; what the road says of the looper is drawn on the next frame (`turned`). */
const SOFT_FRAMES = 8;
/** Frames timed after each layout, and what the fastest of them must beat (ms of script). On a GPU a frame
 * is well under 1 ms at any size; on software GL it grows with the picture, tens of ms and up. The fastest
 * counts, so one busy frame or a shader compile decides nothing. */
const JUDGED = 6;
const SLOW_MS = 6;
/** A frame this long after the last one (ms): the window was away, and the picture is old. */
const RESUMED_MS = 500;
/** The wave of light down a lane whose take just closed. */
const CLOSE_MS = 900;
/** The timing under way: frames left, the fastest so far. `slow` is for the page, once found. */
let judged = JUDGED;
let fastest = Infinity;
let slow = false;

function createHorizon(): ViewDraw {
  const A = ALPHAS;
  const stamp = createStamp();
  const u = createUniforms();
  const row = new Uint8Array(COLUMNS * 2);
  let gl: HorizonGL | null = null;
  let tried = false;
  /** The context was lost and has not drawn since. */
  let gone = false;
  // Software GL only: the last picture, the frames it has stood, and what it says of the looper.
  let still: CanvasRenderingContext2D | null = null;
  let stood = 0;
  const said = {
    kind: Array.from({ length: LANES }, (): LaneKind | '' => ''),
    muted: new Uint8Array(LANES),
    fading: new Uint8Array(LANES),
    version: new Int32Array(LANES),
    span: new Float64Array(LANES),
    head: new Float64Array(LANES),
    cueAt: new Float64Array(LANES),
    /** The selected lane, the flags, beats in the loop, beats a bar, the loop's frames; and when it was read. */
    all: new Int32Array(5),
    at: new Float64Array(1),
  };
  /** The palette the tints were read from, as floats: play, dub, rec, dim, faint, cyan, engaged. */
  const rgb = new Float32Array(7 * 3);
  const PLAY = 0;
  const DUB = 3;
  const REC = 6;
  const DIM = 9;
  const FAINT = 12;
  const CYAN = 15;
  // Device px, whole numbers, laid out once (`layout`).
  const padX = new Int32Array(LANES);
  let padY = 0;
  let padW = 0;
  let padH = 0;
  let line = 1;
  let radius = 4;
  let numFont = '';
  // CSS px: what `hit` inverts the camera with.
  let cx = 0;
  let hyCss = 0;
  let dropCss = 1;
  let halfCss = 1;
  let bottomCss = 0;
  let pads: Path2D[] = [];

  function layout(s: Surface): void {
    const { pal } = s;
    if (!tried) {
      tried = true;
      gl = createHorizonGL({ bg: pal.bg, cyan: pal.cyan, rec: pal.rec, warm: pal.engaged });
      if (!gl) console.warn('[stage] WebGL2 unavailable; HORIZON draws its lane pads alone');
      else if (slow) gl.soften();
    }
    rgbInto(pal.play, rgb, PLAY);
    rgbInto(pal.dub, rgb, DUB);
    rgbInto(pal.rec, rgb, REC);
    rgbInto(pal.dim, rgb, DIM);
    rgbInto(pal.faint, rgb, FAINT);
    rgbInto(pal.cyan, rgb, CYAN);

    const hy = Math.max(hudBand(s.h) + 40, HORIZON * s.h);
    const now = NOW * s.h;
    const half = Math.min(0.41 * s.w, 0.8 * s.h);
    cx = s.w / 2;
    hyCss = hy;
    dropCss = now - hy;
    halfCss = half;
    const k = gl ? gl.scaleFor(s.dw, s.dh) : 1;
    const g = k * s.dpr;
    const pw = Math.round(s.dw * k);
    const ph = Math.round(s.dh * k);
    gl?.resize({ w: pw, h: ph, hy: hy * g, drop: (now - hy) * g, half: half * g });
    still = null;
    if (gl && slow) {
      const copy = document.createElement('canvas');
      copy.width = pw;
      copy.height = ph;
      still = copy.getContext('2d', { alpha: false });
    }
    stood = 0;
    rejudge();

    // The pads sit just under the now line, over the message line, each as wide as its lane there.
    const top = now + clamp(0.045 * s.h, 24, 56);
    const msgTop = s.h - hudPad(s.h) - hudMsg(s.h) * 1.3;
    const high = clamp(Math.min(0.08 * s.h, msgTop - top - 6), 28, 92);
    const z = dropCss / (top + high / 2 - hy);
    const wide = (LANE_HALF * 2 * half) / z;
    padY = Math.round(top * s.dpr);
    padH = Math.round(high * s.dpr);
    padW = Math.round(wide * 0.62 * s.dpr);
    for (let i = 0; i < LANES; i++) {
      const mid = -1 + (i + 0.5) * LANE_PITCH;
      padX[i] = Math.round((cx + (mid * half) / z) * s.dpr) - (padW >> 1);
    }
    bottomCss = top + high;
    line = Math.max(2, Math.round(2.5 * s.dpr));
    radius = Math.round(6 * s.dpr);
    numFont = `650 ${Math.round(padH * 0.66)}px 'Instrument Sans', system-ui, sans-serif`;
    pads = Array.from({ length: LANES }, (_, i) => {
      const p = new Path2D();
      p.roundRect(padX[i], padY, padW, padH, radius);
      return p;
    });
    s.countX = s.w / 2;
    s.countY = (hudBand(s.h) + hy) / 2;
    s.countSize = clamp(Math.min(0.9 * (hy - hudBand(s.h)), 0.3 * s.h), 96, 420);
    stamp.version.fill(-2);
  }

  function rejudge(): void {
    judged = JUDGED;
    fastest = Infinity;
  }

  /** Lane `i`'s ridges from the peaks `laneChanged` left: per column the peak and the body level. */
  function sample(i: number): void {
    row.fill(0);
    if (holdsAudio(feed.kind[i])) {
      const span = stamp.span[i];
      const n = sampleEnvelope(COLUMNS, span > 0 ? span / PEAK_FRAMES : peaks.count);
      for (let k = 0; k < n; k++) {
        const peak = (env.hi[k] - env.lo[k]) / 2;
        // A held column is never quite zero: silence in a take still lies on the road.
        row[2 * k] = Math.max(2, (clamp(peak, 0, 1) * 255) | 0);
        row[2 * k + 1] = Math.max(2, (env.body[k] * 255) | 0);
      }
    }
    gl?.upload(i, row);
  }

  function put(to: Float32Array, i: number, from: number): void {
    to[4 * i] = rgb[from];
    to[4 * i + 1] = rgb[from + 1];
    to[4 * i + 2] = rgb[from + 2];
  }

  /** The frame's numbers into the uniform arrays. */
  function read(now: number): void {
    const master = looper.masterFramesValue();
    const calm = feed.reduced;
    for (let i = 0; i < LANES; i++) {
      const kind = feed.kind[i];
      const muted = mutedLook(i);
      const waiting = kind === 'armed' || kind === 'listening';
      const from = muted ? FAINT : kind === 'rec' ? REC : kind === 'play' || kind === 'dub' ? PLAY : kind === 'armed' ? DUB : kind === 'listening' ? CYAN : DIM;
      put(u.tint, i, from);
      u.tint[4 * i + 3] = muted ? 0.42 : kind === 'stop' ? 0.66 : kind === 'empty' ? 0.25 : feed.fading[i] ? 0.5 : 0.9;
      // What has just passed: amber while the lane overdubs, else the loop's own colour.
      put(u.wake, i, kind === 'dub' ? DUB : from);
      u.wake[4 * i + 3] = calm ? 0 : light.lit[i] * (0.3 + 0.7 * light.amp[i]);
      // A take in flight runs on its own head, over its own span; an overdub has written this far back.
      const writing = kind === 'rec';
      const head = writing ? looper.recHeadFrac(i, stamp.span[i]) : 0;
      const written = kind === 'dub' && master > 0 ? (looper.heardFrameValue() - feed.dubFrom[i]) / master : 0;
      u.state[4 * i] = writing ? (head < 0 ? 0 : head) : clamp(written, 0, 1);
      u.state[4 * i + 1] = writing ? (master > 0 && stamp.span[i] > master ? stamp.span[i] / master : 1) : 0;
      const t = (now - feed.closedAt[i]) / CLOSE_MS;
      const running = !calm && t >= 0 && t < 1;
      // It climbs the screen at one pace: its place is the road's `1 / z`, given as loops ahead of now.
      const z = running ? 1 / (1 - 0.86 * t) : 1;
      u.close[4 * i] = ((z - 1) / (Z_FAR - 1)) * (1 - WAKE);
      u.close[4 * i + 1] = running ? 1 - t * t : 0;
      u.state[4 * i + 2] = waiting ? (calm ? 0.6 : kind === 'armed' ? 0.45 + 0.55 * decay(now, light.beatAt, 420) : 0.65 + 0.25 * Math.sin(now / 190)) : 0;
      u.state[4 * i + 3] = decay(now, feed.cueAt[i], 160);
    }
    u.frame[0] = light.phase;
    u.frame[1] = feed.selected;
    u.frame[2] = calm ? 0 : decay(now, light.beatAt, 260) * (light.beatBar ? 1 : 0.55);
    u.frame[3] = light.dim;
    u.input[0] = calm ? 0 : Math.pow(light.inputGeo, 0.6);
    u.input[1] = light.clip ? 1 : 0;
    u.input[2] = light.core;
    u.input[3] = feed.beatsPerLoop;
    u.grid[0] = feed.beatsPerBar;
    u.grid[1] = light.move;
    u.grid[2] = master > 0 ? 1 : 0;
  }

  /** The lane's pad: dark glass, its number and rim in the lane's colour, lit by what it sounds. */
  function pad(c: CanvasRenderingContext2D, pal: Palette, i: number, now: number): void {
    const kind = feed.kind[i];
    const muted = mutedLook(i);
    const selected = feed.selected === i;
    const waiting = kind === 'armed' || kind === 'listening';
    const colour = waiting
      ? waitColor(pal, kind)
      : kind === 'empty'
        ? pal.faint
        : muted
          ? pal.faint
          : kind === 'rec'
            ? pal.rec
            : kind === 'dub'
              ? pal.dub
              : kind === 'play'
                ? pal.play
                : pal.dim;
    const x = padX[i];
    c.globalAlpha = A[216];
    c.fillStyle = pal.glass;
    c.fill(pads[i]);
    const sound = feed.reduced ? 0 : light.lit[i] * light.amp[i];
    if (sound > 0.004) {
      c.globalAlpha = A[(sound * 62) | 0];
      c.fillStyle = colour;
      c.fill(pads[i]);
    }
    // The LED bar over the number: the lane's state, as on the lane keys.
    const bar = Math.round(padW * 0.46);
    c.globalAlpha = A[kind === 'empty' ? 46 : muted ? 120 : 255];
    c.fillStyle = colour;
    c.fillRect(x + ((padW - bar) >> 1), padY + line * 2, bar, line + 1);
    c.globalAlpha = 1;
    c.fillStyle = selected ? pal.engaged : kind === 'empty' || muted ? pal.faint : colour;
    c.fillText(DIGITS[i], x + (padW >> 1), padY + ((padH * 0.6) | 0));
    c.lineWidth = selected ? line + 1 : 1;
    c.strokeStyle = selected ? pal.engaged : colour;
    c.globalAlpha = selected ? 1 : A[kind === 'empty' ? 30 : 84];
    c.stroke(pads[i]);
    // A pending loop-end stop drains along the pad's foot.
    if (feed.stopping[i] && !feed.fading[i] && looper.masterFramesValue() > 0) {
      c.globalAlpha = 1;
      c.fillStyle = pal.dim;
      c.fillRect(x + line * 2, padY + padH - line * 3, ((padW - line * 4) * (1 - light.phase)) | 0, line);
    }
    const cue = decay(now, feed.cueAt[i], 160);
    if (cue > 0) {
      c.globalAlpha = A[(cue * 90) | 0];
      c.fillStyle = pal.engaged;
      c.fill(pads[i]);
    }
    // A capture carries the round rec lamp beside its bar (told from PLAYING without colour).
    if (kind === 'rec' || kind === 'dub') {
      c.globalAlpha = 1;
      c.fillStyle = colour;
      c.fillRect(x + ((padW - bar) >> 1) - line * 4, padY + line * 2 - 1, line + 3, line + 3);
    }
  }

  /** Time one of the first frames; the last of them settles whether this is software GL. */
  function judge(s: Surface, ms: number): void {
    if (ms < fastest) fastest = ms;
    if (--judged > 0 || fastest < SLOW_MS) return;
    slow = true;
    gl?.soften();
    layout(s);
  }

  /** Does what the road says of the looper differ from its last picture: a lane's state, mute, fade, form,
   * take or cue, the selection, the loop's grid, the transport, a clip, the motion setting? A take's and an
   * overdub's own peaks stream in and are motion, as the head is; a head that fell back is a new pass. */
  function turned(now: number): boolean {
    let moved = now - said.at[0] > RESUMED_MS;
    said.at[0] = now;
    for (let i = 0; i < LANES; i++) {
      const kind = feed.kind[i];
      const muted = feed.muted[i] ? 1 : 0;
      const fading = feed.fading[i] ? 1 : 0;
      const settled = kind !== 'rec' && kind !== 'dub';
      const head = kind === 'rec' ? u.state[4 * i] : 0;
      if (kind !== said.kind[i] || muted !== said.muted[i] || fading !== said.fading[i] || stamp.span[i] !== said.span[i]) moved = true;
      if (settled && stamp.version[i] !== said.version[i]) moved = true;
      if (feed.cueAt[i] !== said.cueAt[i] || head < said.head[i] - 0.05) moved = true;
      said.kind[i] = kind;
      said.muted[i] = muted;
      said.fading[i] = fading;
      said.version[i] = stamp.version[i];
      said.span[i] = stamp.span[i];
      said.head[i] = head;
      said.cueAt[i] = feed.cueAt[i];
    }
    const flags = (feed.reduced ? 1 : 0) | (feed.counting ? 2 : 0) | (feed.moving ? 4 : 0) | (feed.running ? 8 : 0) | (light.clip ? 16 : 0);
    const all = said.all;
    if (all[0] !== feed.selected || all[1] !== flags || all[2] !== feed.beatsPerLoop || all[3] !== feed.beatsPerBar || all[4] !== looper.masterFramesValue()) moved = true;
    all[0] = feed.selected;
    all[1] = flags;
    all[2] = feed.beatsPerLoop;
    all[3] = feed.beatsPerBar;
    all[4] = looper.masterFramesValue();
    return moved;
  }

  /** The road onto the stage; false where there is no picture to be had. */
  function road(s: Surface, now: number): boolean {
    if (!gl) return false;
    if (!gl.ready()) {
      gone = true;
      return false;
    }
    if (gone) {
      // A restored context may draw in software where it did not before.
      gone = false;
      stood = 0;
      rejudge();
    }
    if (still) {
      if (turned(now) || stood === 0) {
        gl.draw(u, feed.reduced);
        if (!gl.ready()) return false;
        still.drawImage(gl.canvas, 0, 0);
        stood = 0;
      }
      stood = (stood + 1) % SOFT_FRAMES;
      s.ctx.drawImage(still.canvas, 0, 0, s.dw, s.dh);
      return true;
    }
    const t0 = judged > 0 ? performance.now() : 0;
    gl.draw(u, feed.reduced);
    if (!gl.ready()) return false;
    s.ctx.drawImage(gl.canvas, 0, 0, s.dw, s.dh);
    if (judged > 0) judge(s, performance.now() - t0);
    return true;
  }

  function draw(s: Surface, now: number): void {
    const c = s.ctx;
    const pal = s.pal;
    for (let i = 0; i < LANES; i++) if (laneChanged(stamp, i)) sample(i);
    read(now);
    c.globalAlpha = 1;
    if (!road(s, now)) {
      c.fillStyle = pal.bg;
      c.fillRect(0, 0, s.dw, s.dh);
    }
    c.font = numFont;
    c.textAlign = 'center';
    c.textBaseline = 'middle';
    for (let i = 0; i < LANES; i++) pad(c, pal, i, now);
    c.globalAlpha = 1;
  }

  /** The lane under the point: the pads and the road, read back through the camera; beside the road and
   * above the horizon, none. */
  function hit(x: number, y: number): number {
    if (y <= hyCss + 4) return -1;
    // A press on a pad or under it keeps the pads' own spread.
    const at = Math.min(y, bottomCss);
    const road = ((x - cx) * (dropCss / (at - hyCss))) / halfCss;
    if (road < -1 || road > 1) return -1;
    return Math.min(LANES - 1, Math.floor((road + 1) / LANE_PITCH));
  }

  return {
    layout,
    draw,
    hit,
    dispose: () => {
      gl?.dispose();
      gl = null;
      tried = false;
    },
  };
}

export const horizon: StageViewDef = { id: 'horizon', name: 'HORIZON', create: createHorizon };
