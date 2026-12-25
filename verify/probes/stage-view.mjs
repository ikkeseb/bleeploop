/**
 * Stage view (src/ui/stage/), the performance layer: one canvas per look (`views.ts`) under a thin HUD,
 * in engine mode on the web engine fake (`src/platform/host.web.ts`, the `engine-seam` pattern: an init
 * script sets `window.__lfEngineFake`, the probe scripts the feed through `__lf.native` and reads what
 * the UI sends). Each group starts from a fresh engine. By default all groups except `shots` run.
 * `--case=a,b` runs the named groups, including `shots` if requested. A red group fails the run at the
 * end, after the other selected groups have run:
 *
 * - enter: B (either case), the `stageView` action, the command-bar cap, the exit button and Escape open
 *   and close it; the normal UI is inert while open and its lane canvas is the same element after.
 * - views: it opens on the first look; V and the view switch cycle the looks in order and wrap; a look
 *   switch sends the engine only the one `SetScope` the looks' own `wantsScope` owes and never touches
 *   the transport; the choice survives close and reopen and a page reload; the lane selection carries
 *   across looks; one canvas, its backing store at the device-pixel ratio capped at 1.5 (checked at a
 *   ratio of 2), sized on resize.
 * - chips: for EMPTY, ARMED (count-in), LISTENING, REC, PLAY, STOP, MUTED, DUB and an ARMED later take,
 *   each chip's data-state and number colour (read on the number's own element) follow the lane the
 *   feed reports and its accessible name says the state; a REC and a DUB chip show the D14 rec lamp lit
 *   in their colour, a PLAY and an EMPTY chip none; the selected chip carries aria-current and the warm
 *   face; chips never move; no state word, dB, loop seconds or MUTE/REV flag is left in the view.
 * - pixels (per look that draws lanes): the canvas follows the feed: a PLAYING lane draws in the play colour, MUTED in
 *   grey with no play colour, EMPTY near nothing, REC in rec-red, an overdub adds amber (on STRATA over
 *   a span of columns far wider than its amber playhead: the layer it has written); the warm-white
 *   selection mark moves when a digit selects another lane (down, inward on the ring looks, to the right
 *   on HORIZON); at rest the loop is cued at its start (no
 *   playhead moves) while the engine's phase runs on.
 * - scope: the engine's live scope columns, which only the SCOPE look draws and no other group emits.
 *   Opening the view on SCOPE sends `{SetScope: true}` and nothing else; stepping to a look that does
 *   not draw them sends `false`; stepping back asks again; closing lets them go; none of it touches the
 *   transport. One pass of columns puts light in the lane bays and a body in the hero bay that neither
 *   holds without them. Then the look's central claim, at BOTH column densities (the 8-bar loop, whose
 *   4000 raw columns a pass share the 1204 device px of a 1280-wide window; a half-second loop, whose
 *   125 are 10 px wide each) and with the batch boundaries moved across the pulse, since a fold that
 *   only holds inside one batch fails exactly where a pulse straddles two: a pass repeated is over
 *   twice as bright as one pass (the look's ADD / FADE converges on 2.44x at ten), a one-off then
 *   silence falls to a fifth of its own single pass, and once the stream stops the trace fades out and
 *   then holds still but for the beam. A batch the engine could not splice (`gap`) leaves the bay's
 *   light where it was: an xrun costs one 4 ms window, not the picture. With a later take in flight the
 *   beam stands inside the HUD's bar and on the drawn playhead, within one column: with no column
 *   ever, after a stream that stopped, and opened before a bar line, over the loop's last beat (its
 *   last slack window too, in 4/4 and 6/8) and past the wrap (the HUD reads the bar the playhead is
 *   in; a downbeat shown a moment early reads bar 1). With the frames run by hand on a parked clock,
 *   it also holds every frame and never steps back: on the look laid out again over a stale stream
 *   just ahead of the playhead, under a trickle (a delivery every 300 ms), past a late batch of old
 *   columns, and after a multiply or a restart on a new grid, where a fresh column may carry it no
 *   further ahead than its own lead.
 * - count: a first take's count-in (no master, `Beat`s with countLeft 4..1) shows each numeral in the
 *   overlay, inside the window at three sizes, with the message line empty, and nothing at 0; an armed
 *   later take beside a PLAYING lane (countLeft 0) reads WAITING FOR DOWNBEAT and shows no numeral.
 * - cue: an engine refusal (`Empty`) on lane 3 puts "3 · reason" in the message line, which clears
 *   when the cue ends.
 * - cue-width: at 1000x700 with the buttons hidden, every engine refusal that cues the line, on lane 5: the message line
 *   spans the window less its padding (no room kept for the hidden buttons) and RETAKE's reason reads
 *   whole; the reasons still cut off are logged, and the longest one is shot (`1000x700-<look>-cue-idle.png`).
 * - bar: no bar read-out with no loop; on a 2- and a 4-bar loop at 240 BPM the bar steps one at a time
 *   across the loop boundary and the lit beat dot follows the scripted `Beat`; at rest it reads bar 1.
 * - controls: the two buttons hide after 3 s without the pointer and return on a pointer move and on a
 *   key; B still exits while they are hidden.
 * - pointer (per look that draws lanes): a press on lane 4's form sends `SelectTrack` 3; a press in Orbit's centre
 *   sends nothing, nor one beside the panel card (SCOPE, STRATA) at lane 4's height.
 * - picture (FOLD, FERRO): the look draws its form, so its shaders build, and a press on it sends nothing.
 *   These draw no lanes: the pixels and pointer groups pass them by. picture-parts: a lane moves its own voice,
 *   a mute stills that voice and no other, and a silent lane and the input have none.
 * - in-meter: STRATA's IN cell (the head column over lane 1) lights its ladder in meter green while the
 *   input plays, every segment meter red while it clips, and nothing with the input silent; its light
 *   stays in the head column.
 * - reduced: with prefers-reduced-motion the chips' animations are off and the canvas holds still
 *   across a scripted beat (it moves without it: the control). On the FIRST look only, and the comment
 *   at the group says what a per-look run needs first.
 * - legibility (per look, 1000x700, 1280x820, 1920x1080): chips, tempo, message line, buttons and the
 *   numeral do not overlap and stay inside the window; a chip number's cap height is at least 14 px.
 * - budget (per look, 1920x1080): five lanes PLAYING on an 8-bar loop, the frame's code warmed up by
 *   running it by hand: the mean script time of the stage's frame over 240 frames is under 6 ms, and the
 *   sampling heap profiler finds no object allocated per frame in the frame's call tree (boxed numbers left
 *   out; red after three samples in a row over the bar). Closing the stage stops its rAF loop. Also prints
 *   the frame interval and what the looper's loop costs under the stage.
 * - keys: a held A lights no key and sends native MIDI's router no note (`__lf.native.inputSent`) inside
 *   the view (it does outside); drum mode's 3
 *   plays no pad inside it but selects lane 3; V plays the Hi Tom pad outside the view and leaves the
 *   look alone (as the `stageNextView` action does there, a pedal's path), and inside it steps the look
 *   and sends the engine nothing but the `SetScope` that step owes; a pad key released with
 *   Shift down still releases its pad.
 * - covered: under the stage view and under the tuner the looper's lanes draw nothing, and the first frame
 *   after either closes shows, pixel for pixel, what the lanes show had nothing covered them: meanwhile the
 *   clock moved, a lane stopped, one was muted, one began a fade, one an overdub that laid a layer (its warm
 *   core needs the loop as the overdub began) and one a take. Then, one at a time: the window is resized (a
 *   full redraw); the overdub is kept, a layer undone and a lane cleared; or all is cleared and a loop of the
 *   old length comes at half the tempo. The command bar and the slot card's held peak read the same too.
 * - shots: gallery on request (`pnpm probe stage-view --case=shots`), per look and size (the three above
 *   and the owner's 2560x1440): a rich scene (four lanes with different loops: playing, muted,
 *   overdubbing, stopped, and one empty), with the
 *   engine's live scope columns fed in over the whole loop and the newest one at the playhead, at three
 *   loop phases, a later take recording, an armed wait, a first take, LISTENING, the count-in and the
 *   rest state, in logs/stage-view/, plus tiled sheets (sheet-<look>-<a|b>.png). The run first empties
 *   the folder's PNGs.
 *
 * - horizon-pace, -context, -close, -take, -reduced: HORIZON's road against the looper, its frame run by hand
 *   and read where it goes to the GPU. On the software tier a picture stands 8 frames in plain playback and
 *   under a take's streaming peaks, and is drawn on the next frame after a selection, mute, stop, play, fade, arm,
 *   take start, RETAKE pass, take close, clear, refused press or reduced-motion change; a selection reaches every
 *   pass and moves the road's two bright edges. A lost GL context (both tiers), before
 *   and after its event, shows the plain ground with the lane pads following the looper, and the road returns
 *   with the restore; a first build and a restore whose shaders fail leave the same and no GL object. The
 *   close wave runs when a take closes into playing and stays off when it ends stopped. Both pictures show
 *   the lane's end-state tint. A take 1.4 loops in has its bar lines and its contour on one span; in a take of one
 *   loop and of two, a downbeat's ridge and its bar line stand together and move down the road as the take
 *   advances; an overdub's amber reaches back as far as it has written; reduced motion draws no
 *   reflection and no far repeat.
 *
 * HORIZON draws in WebGL, which is software GL here (`verify/harness/probe.ts`), so what the other groups hold
 * is its software path (`horizon.ts`: a small picture, taken every few frames, without reflections). The
 * `horizon-*` groups also run the full picture, in SwiftShader: a GPU's drawing of it and its frame cost are not seen.
 *
 * Cannot see the native engine (the looper state machine, count-in, takes, overdubs and refusals are
 * lf-engine's tests), Tauri IPC, WebView2, the GPU the owner's machine draws with, or the distance the
 * view is read from: the fake answers no command by itself, so every state on screen was scripted, and
 * the frame time is headless Chromium's script time, not a frame on the rig. The scope columns are
 * scripted too: nothing here says the engine folds what it claims to fold (`lf-engine`'s scope tests
 * and `verify/probes/scope-mirror.mjs` own that), and the `budget` case still runs the look with no
 * column at all: what the fold and the per-column strips cost a frame is `verify/probes/frame-cost.mjs`'s
 * report, under no bar.
 * @alone its 6 ms frame-time bar misses under its neighbours' load
 * Run: pnpm probe stage-view
 */
import assert from 'node:assert/strict';
import { mkdir, readdir, readFile, rm } from 'node:fs/promises';
import { arg, probe } from '../harness/probe.ts';

const outDir = 'logs/stage-view';
const viewports = [[1000, 700], [1280, 820], [1920, 1080]];
/** Legibility is also checked at the app's minimum window (src-tauri/tauri.conf.json `minWidth`/`minHeight`). */
const legible = [[960, 600], ...viewports];
const RATE = 48000;
const PEAK_FRAMES = 1024; // the engine's waveform bin (`lf-engine/src/overview.rs`)
const BAR = 2 * RATE; // one 4/4 bar at 120 BPM
const LOOP = 8 * BAR;
const only = arg('case')?.split(',');

// ── The live scope taps ───────────────────────────────────────────────────────────────────────────
/** `lf_engine::scope::scope_bin_frames(48_000)`: a 4 ms column. */
const BIN = 192;
/** `lf_engine::scope::SCOPE_SOURCES`: the five lanes after their FX, the monitor, the master output. */
const SCOPE_SOURCES = 7;
const LOOP_COLUMNS = LOOP / BIN; // 4000 columns a pass on the 8-bar loop: about 3.3 to a device px
const SHORT = RATE / 2; // a half-second master loop: 125 columns, each about 10 device px wide
const SHORT_COLUMNS = SHORT / BIN;
/**
 * Columns a batch carries at most. The look folds at most `gx.length` (1024) new columns a frame and
 * the store's ring holds 1024, so a bigger batch would lose columns the engine never loses: the probe
 * would be measuring its own emit, not the fold.
 */
const CHUNK = 800;
/** Batch boundaries every `step` columns of a `cols`-column pass. */
const cutsEvery = (cols, step) => {
  const out = [];
  for (let c = 0; c < cols; c += step) out.push(c);
  out.push(cols);
  return out;
};
/** A loop's worth of column amplitudes: a pulse on every beat under a swell across the loop, so a
 * screenshot shows light shaped like a part rather than a band of noise. */
const columnAmp = (cols, beats) => Array.from({ length: cols }, (_, j) => {
  const t = (j / cols) * beats;
  const hit = 0.18 + 0.62 * Math.exp(-(t % 1) * 5) * (Math.floor(t) % 4 === 0 ? 1 : 0.72);
  return Math.min(1, hit * (0.5 + 0.5 * Math.sin(Math.PI * (j / cols)) ** 2));
});
/** A pass of silence with a loud pulse over columns [from, to): the accumulation cases' pattern, read
 * back at [from / cols, to / cols] of the bay's width. */
const pulseAmp = (cols, from, to) => Array.from({ length: cols }, (_, j) => (j >= from && j < to ? 1 : 0));
/** What each source carries in the rich scene: the five lanes (4 is EMPTY), the monitor under its own
 * line, the master output. */
const RICH_GAIN = { 0: 0.92, 1: 0.7, 2: 0.8, 3: 0.6, 4: 0, 5: 0.4, 6: 0.85 };
const RICH_CUTS = cutsEvery(LOOP_COLUMNS, CHUNK);
const RICH_AMP = columnAmp(LOOP_COLUMNS, 32);
/** Lane 1 alone, at the level the accumulation cases measure. */
const LANE1_ONLY = { 0: 0.8 };

/**
 * The page side of the live scope taps, installed by the probe's init script (so it survives the
 * reloads the `views` group does) as `window.__sc`. It builds a batch of columns the way the feed
 * carries one, pushes it through the engine fake and lets a stage frame draw it, and reads the scope
 * look's bays back off the canvas. `k` carries the engine's constants.
 */
function scopeRig(k) {
  const el = () => document.querySelector('.sv-canvas');
  /** The scope look's own layout (`src/ui/stage/scope.ts` `layout`, the panel's `visual.ts`
   * `layoutPanel`): the HUD's band and side padding, the head column that carries the bay names (at
   * least 84 CSS px, else the widest lane number at its size plus 0.28 of that size each side and the
   * pane's bezel), and the hero bay two lane-heights tall. */
  const geom = () => {
    const c = el();
    const dpr = c.width / c.clientWidth;
    const pad = Math.round(Math.min(24, Math.max(12, 0.02 * c.clientHeight)) * dpr);
    const unit = Math.max(6, Math.floor((0.78 * c.height) / 7));
    const numPx = Math.round(Math.min(82 * dpr, Math.max(26 * dpr, unit * 0.56)));
    const m = document.createElement('canvas').getContext('2d');
    m.font = `650 ${numPx}px 'Instrument Sans', system-ui, sans-serif`;
    const adv = Math.max(...['1', '2', '3', '4', '5'].map((n) => m.measureText(n).width));
    const bezel = Math.max(2, Math.round(3 * dpr));
    const x0 = pad + Math.max(Math.round(84 * dpr), Math.ceil(adv + 2 * 0.28 * numPx) + bezel);
    const frame = Math.round(8 * dpr);
    return {
      dw: c.width,
      dh: c.height,
      dpr,
      top: Math.round(0.1 * c.height),
      unit,
      x0,
      tw: Math.max(8, c.width - pad - frame - x0),
      cw: (span) => Math.max(1, Math.ceil(((Math.max(8, c.width - pad - frame - x0)) * k.bin) / span)),
    };
  };
  /** Bay `b`'s rectangle of the trace (0 the hero, then one per lane) over the trace's x fraction
   * [from, to). A fraction of the trace's width IS a loop phase, so columns [a, b) of a pass read back
   * at [a / cols, b / cols] of their bay. */
  const rect = (g, b, from, to) => {
    const x = g.x0 + Math.round(from * g.tw);
    return {
      x,
      y: g.top + (b === 0 ? 0 : 2 * g.unit + (b - 1) * g.unit),
      w: g.x0 + Math.round(to * g.tw) - x,
      h: b === 0 ? 2 * g.unit : g.unit,
    };
  };
  const twoFrames = () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  /** Columns [from, to) of a pass that starts at device frame `base`, each source scaled by its own
   * `gain` and rounded to three decimals, as the feed rounds a column (`engine_io/feed.rs`). */
  const batch = (base, amp, gain, from, to, quiet, gap) => {
    const min = [];
    const max = [];
    for (let s = 0; s < k.sources; s++) {
      const mul = quiet ? 0 : (gain[s] ?? 0);
      const lo = [];
      const hi = [];
      for (let j = from; j < to; j++) {
        const v = Math.round(amp[j] * mul * 1000) / 1000;
        lo.push(-v);
        hi.push(v);
      }
      min.push(lo);
      max.push(hi);
    }
    return { frame: base + from * k.bin, bin: k.bin, gap, min, max };
  };
  window.__sc = {
    geom,
    batch,
    /** Each bay in `bays` (`[bay, from, to]`): the channel sums over its rectangle and how many of its
     * pixels are above the census's floor. A sum, not a count: the light a pass adds to a pixel is
     * what accumulation moves, and a count saturates as soon as the pixel is lit at all. */
    read: (bays) => {
      const g = geom();
      const d = el().getContext('2d').getImageData(0, 0, g.dw, g.dh).data;
      return bays.map(([b, from, to]) => {
        const box = rect(g, b, from, to);
        let r = 0;
        let gr = 0;
        let bl = 0;
        let lit = 0;
        for (let y = box.y; y < box.y + box.h; y++) {
          for (let x = box.x; x < box.x + box.w; x++) {
            const p = 4 * (y * g.dw + x);
            r += d[p];
            gr += d[p + 1];
            bl += d[p + 2];
            if (Math.max(d[p], d[p + 1], d[p + 2]) >= 40) lit++;
          }
        }
        return { bay: b, box: [box.x, box.y, box.w, box.h], r, g: gr, b: bl, lit, px: box.w * box.h };
      });
    },
    /**
     * `passes` passes of one column pattern over a master loop of `span` frames, cut into batches at
     * `cuts` with a stage frame drawn before the next goes in, then a partial pass of `tail` columns
     * (so the newest column can be left at the loop phase the scene's anchor shows). `silentAfter`
     * sends the pattern that many passes and silence after them. Returns the feed sequence it reached.
     *
     * The sweep opens with a one-column batch the engine could not splice (`gap`): the look resyncs on
     * a new epoch and draws nothing that frame, and this is also what parks the beam off the right
     * edge, so a baseline read taken after it holds no wandering playhead.
     */
    sweep: async (o) => {
      let seq = o.seq;
      const send = (base, from, to, quiet, gap) =>
        window.__lf.native.emit({ seq: ++seq, reset: false, events: [], scope: batch(base, o.amp, o.gain, from, to, quiet, gap) });
      send(o.pass0 * o.span - k.bin, 0, 1, true, true);
      await twoFrames();
      for (let p = 0; p <= o.passes; p++) {
        const base = (o.pass0 + p) * o.span;
        const end = p === o.passes ? o.tail : o.cuts[o.cuts.length - 1];
        const quiet = o.silentAfter > 0 && p >= o.silentAfter;
        for (let c = 0; c + 1 < o.cuts.length; c++) {
          const to = Math.min(o.cuts[c + 1], end);
          if (to <= o.cuts[c]) break;
          send(base, o.cuts[c], to, quiet, false);
          await twoFrames();
        }
      }
      return seq;
    },
  };
}

/**
 * The page side of the `horizon-*` groups, installed before the app: every picture HORIZON hands the GPU
 * (its uniforms, its instanced draws), the GL objects alive, and the stage frame run by hand.
 * `full`: `performance.now` stands still inside a frame, so the look never judges its GL slow and keeps the GPU's picture.
 * `failShaders`: every shader reports that it did not compile.
 */
function glSpy({ full, failShaders }) {
  const S = (window.__glSpy = { ctx: null, failShaders, made: 0, last: null, live: new Map() });
  const proto = WebGL2RenderingContext.prototype;
  const getContext = HTMLCanvasElement.prototype.getContext;
  HTMLCanvasElement.prototype.getContext = function (type, o) {
    const c = getContext.call(this, type, o);
    if (type === 'webgl2' && c) {
      S.ctx = c;
      S.ext = c.getExtension('WEBGL_lose_context');
    }
    return c;
  };
  const names = new WeakMap();
  const getUniformLocation = proto.getUniformLocation;
  proto.getUniformLocation = function (p, name) {
    const loc = getUniformLocation.call(this, p, name);
    if (loc) names.set(loc, name);
    return loc;
  };
  let at = { frames: [] };
  const uniform4fv = proto.uniform4fv;
  proto.uniform4fv = function (loc, v) {
    const name = loc && names.get(loc);
    if (name === 'uInput') {
      // Only the ground's pass takes the input: one picture begins. Its `uFrame` went up just before.
      at = { instances: [], frames: [at.frames.pop()] };
      S.made++;
      S.last = at;
    }
    // Every pass takes the frame's numbers, so they are kept per pass: the ground's, which draws the road's
    // edges, then the blades' and the final's.
    if (name === 'uFrame') at.frames.push(Array.from(v));
    else if (name) at[name[1].toLowerCase() + name.slice(2)] = Array.from(v);
    return uniform4fv.call(this, loc, v);
  };
  const drawArraysInstanced = proto.drawArraysInstanced;
  proto.drawArraysInstanced = function (mode, first, count, instances) {
    at.instances?.push(instances);
    return drawArraysInstanced.call(this, mode, first, count, instances);
  };
  const getShaderParameter = proto.getShaderParameter;
  proto.getShaderParameter = function (s, what) {
    return S.failShaders && what === this.COMPILE_STATUS ? false : getShaderParameter.call(this, s, what);
  };
  for (const kind of ['Program', 'Shader', 'Texture', 'Framebuffer', 'Renderbuffer', 'VertexArray']) {
    const create = proto[`create${kind}`];
    const del = proto[`delete${kind}`];
    proto[`create${kind}`] = function (...a) {
      const o = create.apply(this, a);
      if (o) S.live.set(o, kind);
      return o;
    };
    proto[`delete${kind}`] = function (o) {
      S.live.delete(o);
      return del.call(this, o);
    };
  }
  const clock = performance.now.bind(performance);
  const still = (run) => {
    if (!full) return run();
    const t = clock();
    performance.now = () => t;
    try {
      return run();
    } finally {
      performance.now = clock;
    }
  };
  const raf = window.requestAnimationFrame.bind(window);
  window.requestAnimationFrame = (cb) => raf((now) => still(() => cb(now)));

  /** Run the stage's frame `n` times: the pictures made, and the last one there is. */
  S.step = (n) => {
    const before = S.made;
    for (let k = 0; k < n; k++) still(() => window.__raf.stage(performance.now()));
    return { made: S.made - before, last: S.last };
  };
  S.lose = () => S.ext.loseContext();
  S.restore = () => S.ext.restoreContext();

  // The look's own layout (`horizon.ts` `layout`), in the stage canvas's px (the page's ratio is 1).
  const geom = () => {
    const c = document.querySelector('.sv-canvas');
    const w = c.width;
    const h = c.height;
    const hy = Math.max(Math.min(104, Math.max(48, 0.074 * h)) + 40, 0.31 * h);
    const padTop = 0.76 * h + Math.min(56, Math.max(24, 0.045 * h));
    return { w, h, hy, now: 0.76 * h, drop: 0.76 * h - hy, half: Math.min(0.41 * w, 0.8 * h), padTop, data: c.getContext('2d').getImageData(0, 0, w, h).data };
  };
  const Z_FAR = 8.5;
  const WAKE = 0.06;
  const zOf = (ahead) => 1 + (ahead * (Z_FAR - 1)) / (1 - WAKE);
  /** The stage under the HUD's band: pixels above the pads unlike the plain ground (the page's `--bg`), pixels
   * of the pads unlike it, and the mean x of the warm-white ones. */
  S.road = () => {
    const g = geom();
    const bg = getComputedStyle(document.querySelector('.sv')).getPropertyValue('--bg').trim();
    const n = parseInt(bg.slice(1), 16);
    const [br, bgG, bb] = [n >> 16, (n >> 8) & 255, n & 255];
    let other = 0;
    let pads = 0;
    let warm = 0;
    let across = 0;
    for (let p = 0; p < g.data.length; p += 4) {
      const y = Math.floor(p / 4 / g.w);
      const [r, gr, b] = [g.data[p], g.data[p + 1], g.data[p + 2]];
      const unlike = Math.abs(r - br) + Math.abs(gr - bgG) + Math.abs(b - bb) > 2;
      if (unlike && y < g.padTop - 4) other++;
      if (unlike && y >= g.padTop - 4) pads++;
      if (r > 200 && gr > 195 && b > 180 && r >= b && y >= g.padTop - 4) {
        warm++;
        across += (p / 4) % g.w;
      }
    }
    return { other, pads, warmX: Math.round(across / Math.max(1, warm)) };
  };
  const luma = (g, x, y) => {
    const p = 4 * (Math.round(y) * g.w + Math.round(x));
    return g.data[p] + g.data[p + 1] + g.data[p + 2];
  };
  /** The local contrast (channel sum) of a line across lane 3's middle at picture row `y`. */
  const lineAt = (g, y) => {
    const around = (luma(g, g.w / 2 + 10, y - 5) + luma(g, g.w / 2 + 10, y + 5)) / 2;
    return Math.round(luma(g, g.w / 2 + 10, y) - around);
  };
  /** Contrast of lane 3's bar lines under a take `frac` into a span of `loops` 8-bar loops: the four nearest
   * behind its head, where the bar at `p` of the span stands `frac - p` of it down the road. */
  S.barLines = (loops, frac) => {
    const g = geom();
    const bars = 8 * loops;
    const out = [];
    for (let k = Math.floor(frac * bars - 0.35); out.length < 4; k--) {
      const y = g.hy + g.drop / zOf(frac - k / bars);
      out.push(Math.max(lineAt(g, y - 1), lineAt(g, y), lineAt(g, y + 1)));
    }
    return out;
  };
  /** The strongest line on lane 3 from `from` to `to` spans ahead of the now line: where, and its contrast. */
  S.strongestLine = (from, to) => {
    const g = geom();
    let best = { ahead: 0, contrast: -Infinity };
    const bottom = Math.floor(g.hy + g.drop / zOf(from));
    for (let y = Math.ceil(g.hy + g.drop / zOf(to)); y <= bottom; y++) {
      const contrast = lineAt(g, y);
      const z = g.drop / (y + 0.5 - g.hy);
      if (contrast > best.contrast) best = { ahead: +(((z - 1) * (1 - WAKE)) / (Z_FAR - 1)).toFixed(4), contrast };
    }
    return best;
  };
  /** The two of the road's six lane edges that are brightest a little up the road from the now line. */
  S.edges = () => {
    const g = geom();
    const z = 1.3;
    const lit = Array.from({ length: 6 }, (_, i) => {
      const x = g.w / 2 + ((-1 + i * 0.4) * g.half) / z;
      let max = 0;
      for (let dx = -3; dx <= 3; dx++) max = Math.max(max, luma(g, x + dx, g.hy + g.drop / z));
      return [max, i];
    });
    return lit.sort((a, b) => b[0] - a[0]).slice(0, 2).map((e) => e[1]).sort();
  };
  /** The stage as it is, for `crest` to compare with. */
  S.keep = () => {
    S.kept = geom().data;
  };
  /** How far down the road lane 3's one full-level pulse stands, in spans ahead of the now line: from the rows
   * near the lane's middle that gained the most red over the kept picture, its crest, which a full-level
   * blade's height (`horizon-gl.ts` `TALL`) lifts up the picture. */
  S.crest = () => {
    const g = geom();
    const rows = [];
    for (let y = Math.ceil(g.hy) + 4; y < g.now - 2; y++) {
      let gain = 0;
      for (let x = Math.round(g.w / 2) - 4; x <= Math.round(g.w / 2) + 4; x++) {
        const p = 4 * (y * g.w + x);
        gain += Math.max(0, g.data[p] - S.kept[p]);
      }
      rows.push([y + 0.5, gain]);
    }
    const top = Math.max(...rows.map((r) => r[1]));
    let sum = 0;
    let n = 0;
    for (const [y, gain] of rows) {
      if (gain < 0.7 * top) continue;
      sum += (g.drop / (y - g.hy)) * gain;
      n += gain;
    }
    const z = (sum / n) * (1 - (0.15 * g.half) / g.drop);
    return +(((z - 1) * (1 - WAKE)) / (Z_FAR - 1)).toFixed(4);
  };
  /** Amber pixels between the now line and the lane pads: the stretch just played. */
  S.wakeAmber = () => {
    const g = geom();
    let n = 0;
    for (let y = Math.ceil(g.now) + 4; y < g.padTop - 2; y++) {
      for (let x = 0; x < g.w; x++) {
        const p = 4 * (y * g.w + x);
        const [r, gr, b] = [g.data[p], g.data[p + 1], g.data[p + 2]];
        if (r > 70 && r - b > 40 && gr < r * 0.9 && gr > r * 0.4) n++;
      }
    }
    return n;
  };
}

const lane = (state, extra = {}) => ({
  state,
  length: 0,
  armed: false,
  autoArmed: false,
  canUndo: false,
  canReverse: false,
  reversed: false,
  stopAt: null,
  fading: false,
  retakePass: 0,
  ...extra,
});
const laneEvent = (i, info, frame = 0) => ({ Lane: { frame, lane: i, info } });
const transport = (master, locked, bpm) => ({ Transport: { frame: 0, master, bpm, locked } });
const empties = (...lanes) => lanes.map((i) => laneEvent(i, lane('Empty')));
/** The clock anchor with `frame` rendering now. */
const anchorAt = (frame) => ({ frame, atMs: Date.now(), rate: RATE, grid: 0 });
/** The clock parked at `frame` (rate 0: the playhead holds there until the next anchor), so the drawn
 * playhead stands exactly where a case puts it. */
const parkedAt = (frame) => ({ frame: Math.round(frame), atMs: Date.now(), rate: 0, grid: 0 });
/** The beat the engine last sent `at` frames into a 120 BPM loop. */
const beatAt = (at) => ({ Beat: { frame: Math.floor(at / (RATE / 2)) * (RATE / 2), beatInBar: Math.floor(at / (RATE / 2)) % 4, countLeft: 0, clicked: false } });

/** `bins` waveform bins of lane `i` at 120 BPM, each `style` a different kind of part: 0 a kick-like pulse
 * on the beat, 1 a pad swelling over two bars, 2 sparse eighth-note plucks, 3 a busy texture with accents. */
function wave(i, frames, style = i, bins = Math.ceil(frames / PEAK_FRAMES)) {
  const beat = RATE / 2 / PEAK_FRAMES;
  let seed = 7 + 31 * style;
  const rnd = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
  const max = [];
  const min = [];
  for (let b = 0; b < bins; b++) {
    const t = b / beat;
    const inBeat = t % 1;
    let a;
    if (style === 0) a = 0.06 + 0.8 * Math.exp(-inBeat * 7) * (Math.floor(t) % 4 === 0 ? 1 : 0.7);
    else if (style === 1) a = 0.12 + 0.42 * Math.sin(Math.PI * ((t / 8) % 1)) ** 2 * (0.8 + 0.2 * Math.sin(t * 2.1));
    else if (style === 2) a = 0.04 + [1, 0, 1, 1, 0, 1, 0, 0, 1, 1, 0, 1, 0, 0, 1, 0][Math.floor(t * 2) % 16] * 0.6 * Math.exp(-((t * 2) % 1) * 3.2);
    else a = 0.1 + 0.3 * Math.abs(Math.sin(t * Math.PI * 2)) * (0.5 + 0.5 * Math.sin(t * 0.37 + 1)) + (t % 8 < 0.5 ? 0.35 : 0);
    a = Math.min(1, a * (0.85 + 0.3 * rnd()));
    max.push(a);
    min.push(-a * (0.7 + 0.3 * rnd()));
  }
  return { lane: i, start: 0, count: bins, min, max };
}
const playing = (length) => lane('Playing', { length, canReverse: true });
const stopped = (length) => lane('Stopped', { length, canReverse: true });

await probe(async ({ browser, open }) => {
  await mkdir(outDir, { recursive: true });
  // The probe writes over its own shots: a scene renamed or dropped leaves no stale PNG behind.
  for (const f of await readdir(outDir)) if (f.endsWith('.png')) await rm(`${outDir}/${f}`);
  // Time the stage's frame from outside: its rAF callback (`stageFrame`, stage-loop.ts) and the looper
  // lanes' (`frame`, waveform.ts) run through one trampoline each, so the wrapper allocates nothing.
  const init = async (p) => {
    await p.addInitScript(() => {
      window.__lfEngineFake = true;
      const stats = (window.__raf = { on: false, manual: false, stage: null, stageFrame: { seen: 0, n: 0, ms: 0, max: 0 }, frame: { seen: 0, n: 0, ms: 0, max: 0 } });
      const real = window.requestAnimationFrame.bind(window);
      const trampolines = new Map();
      const schedule = (cb) => {
        const s = cb.name === 'stageFrame' || cb.name === 'frame' ? stats[cb.name] : null;
        if (!s) return real(cb);
        if (cb.name === 'stageFrame') {
          stats.stage = cb;
          // The probe drives the frame by hand (the JIT's warm-up): the frame already scheduled keeps the loop.
          if (stats.manual) return 0;
        }
        let t = trampolines.get(cb);
        if (!t) {
          t = (now) => {
            s.seen++;
            if (!stats.on) return cb(now);
            if (s.n === 0) s.first = now;
            s.last = now;
            const t0 = performance.now();
            cb(now);
            const d = performance.now() - t0;
            s.n++;
            s.ms += d;
            if (d > s.max) s.max = d;
          };
          trampolines.set(cb, t);
        }
        return real(t);
      };
      // Keep the rig's registration in its own heap-profile frame when V8 inlines stageFrame's callees.
      window.requestAnimationFrame = new Proxy(schedule, {});
    });
    await p.addInitScript(scopeRig, { bin: BIN, sources: SCOPE_SOURCES });
  };
  const { page, consoleErrors } = await open({ viewport: { width: 1280, height: 820 }, init });
  let seq = 0;
  const emitOn = (p, frame) => p.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
  const emit = (frame) => emitOn(page, frame);
  const sent = () => page.evaluate(() => window.__lf.native.sent.slice());
  const clearSent = () => page.evaluate(() => void (window.__lf.native.sent.length = window.__lf.native.inputSent.length = 0));
  /** The notes the keyboard sent native MIDI's router (`input.note`), as `{ note, on }`. */
  const notesSent = () => page.evaluate(() => window.__lf.native.inputSent.filter((e) => e.note).map((e) => e.note));
  const sentAtLeast = async (count) => {
    await page.waitForFunction((n) => window.__lf.native.sent.length >= n, count, { timeout: 5000 });
    return sent();
  };
  /** Press `key` with the sent log cleared and return the one command it sent. */
  const pressSends = async (key, expected, what) => {
    await clearSent();
    await page.keyboard.press(key);
    assert.deepEqual(await sentAtLeast(1), [expected], what);
  };
  const boot = async (p) => {
    await p.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });
    await emitOn(p, {
      reset: true,
      settings: [],
      events: [...empties(0, 1, 2, 3, 4), transport(0, false, 120), { Selected: { frame: 0, lane: 0 } }],
      anchor: anchorAt(0),
      meter: { peak: [0, 0], clip: [false, false] },
    });
  };
  const VIEWS = await page.evaluate(() => import('/src/ui/stage/views.ts').then((m) => m.STAGE_VIEWS.map((v) => ({ id: v.id, name: v.name, wantsScope: v.wantsScope === true }))));
  /** The looks that draw one raymarched form (`picture.ts`) and no lanes: the chips alone carry the lanes' states. */
  const PICTURES = VIEWS.filter((v) => ['fold', 'ferro'].includes(v.id));
  const LANED = VIEWS.filter((v) => !PICTURES.includes(v));
  const view = () => page.evaluate(() => document.querySelector('.sv')?.dataset.view ?? null);
  const isOpen = () => page.evaluate(() => {
    const sv = document.querySelector('.sv');
    return { open: !!sv, cmdInert: document.querySelector('.cmd').inert, stageInert: document.querySelector('main.stage').inert };
  });
  const expectOpen = async (want, how) => {
    await page.waitForFunction((w) => !!document.querySelector('.sv') === w, want);
    assert.deepEqual(await isOpen(), { open: want, cmdInert: want, stageInert: want }, `${how}: stage view ${want ? 'open' : 'closed'}, normal UI inert iff open`);
  };
  const setOpen = async (want) => {
    if ((await isOpen()).open === want) return;
    await page.keyboard.press(want ? 'b' : 'Escape');
    await expectOpen(want, want ? 'B opens' : 'Escape closes');
  };
  /** Step to look `id` with V (the stage is open). */
  const showView = async (id) => {
    for (let k = 0; k < VIEWS.length && (await view()) !== id; k++) await page.keyboard.press('v');
    assert.equal(await view(), id, `the stage shows ${id}`);
  };
  /** A fresh engine, the stage closed, the default window, motion on. */
  const fresh = async () => {
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.setViewportSize({ width: 1280, height: 820 });
    await setOpen(false);
    await boot(page);
    await page.evaluate(() => { for (let i = 0; i < 5; i++) window.__lf.looper.setMute(i, false); });
    await clearSent();
  };
  const settle = (ms = 250) => page.waitForTimeout(ms);
  const failures = [];
  // Every group registers its name, run or not, so a `--case` name no group has fails the probe.
  const groups = new Set();
  let ran = 0;
  const group = async (name, body) => {
    groups.add(name);
    if (only ? !only.includes(name) : name === 'shots') return;
    ran++;
    console.log(`── ${name}`);
    try {
      await fresh();
      await body();
      console.log(`ok ${name}`);
    } catch (error) {
      failures.push(name);
      console.log(`FAIL ${name}: ${error.message}`);
    }
  };

  // ── the live scope taps ───────────────────────────────────────────────────────────────────────────
  /** Drive the engine fake's scope columns (`scopeRig`'s `sweep`) and keep `seq` in step. */
  const sweep = async (o) => {
    seq = await page.evaluate((s) => window.__sc.sweep(s), { tail: 0, silentAfter: 0, pass0: 1, ...o, seq });
  };
  /** Each `[bay, from, to]` of the scope look's bays, read off the canvas (`scopeRig`'s `read`). */
  const readBays = (bays) => page.evaluate((b) => window.__sc.read(b), bays);

  // ── scenes ────────────────────────────────────────────────────────────────────────────────────────
  /** Four lanes with different loops over 8 bars (playing, muted, overdubbing, stopped) and one empty,
   * lane 3 selected, the input at a working level, `at` frames into the loop, and the engine's live
   * scope columns over the whole loop with the newest one at the drawn playhead (the scope look places
   * a column by its own device frame, so the partial last pass is what puts it there). The columns go
   * in LAST, after `settleMs` has let the lane light rise, because they are the one thing on the
   * screenshot sheets with a clock on it: the look fades a stale stream out 250 ms after the last
   * batch, so a scene that emitted them first would be photographed half faded. */
  const rich = async (at, settleMs = 0) => {
    await emit({
      events: [
        transport(LOOP, true, 120),
        laneEvent(0, playing(LOOP)),
        laneEvent(1, playing(LOOP)),
        laneEvent(2, lane('Overdubbing', { length: LOOP })),
        laneEvent(3, stopped(LOOP)),
        ...empties(4),
        { Selected: { frame: 0, lane: 2 } },
        beatAt(at),
      ],
      anchor: anchorAt(at),
      peaks: [0, 1, 2, 3].map((i) => wave(i, LOOP)),
      meter: { peak: [0.32, 0], clip: [false, false] },
    });
    await page.evaluate(() => window.__lf.looper.setMute(1, true));
    if (settleMs > 0) await settle(settleMs);
    await sweep({ span: LOOP, amp: RICH_AMP, gain: RICH_GAIN, cuts: RICH_CUTS, passes: 3, tail: Math.round(at / BIN) });
  };
  /** `count` lanes with loops over 8 bars, all PLAYING or all STOPPED. */
  const loops = (count, state, at = RATE) => emit({
    events: [transport(LOOP, true, 120), ...[0, 1, 2, 3, 4].map((i) => laneEvent(i, i < count ? lane(state, { length: LOOP, canReverse: true }) : lane('Empty'))), beatAt(at)],
    anchor: anchorAt(at),
    peaks: Array.from({ length: count }, (_, i) => wave(i, LOOP, i % 4)),
  });
  /** A first take's count-in on lane 1: no loop yet, the click counts `left`. */
  const countIn = (left) => emit({
    events: [laneEvent(0, lane('Recording', { armed: true })), transport(0, true, 120), { Beat: { frame: 0, beatInBar: (4 - left) % 4, countLeft: left, clicked: true } }],
    anchor: anchorAt(0),
  });
  /** A first take on lane 1, `seconds` in (it began on the counted downbeat, a bar after the press). */
  const firstTake = (seconds) => emit({
    events: [laneEvent(0, lane('Recording'), BAR), transport(0, true, 120), { Beat: { frame: BAR, beatInBar: 0, countLeft: 0, clicked: true } }],
    anchor: anchorAt(BAR + seconds * RATE),
    peaks: [wave(0, 0, 2, Math.floor((seconds * RATE) / PEAK_FRAMES))],
  });
  /** Lane 1 plays its 8-bar loop; lane 2 is a later take: armed for the boundary, or recording since it. */
  const laterTake = async (recording, at, anchor = anchorAt) => {
    await emit({ events: [transport(LOOP, true, 120), laneEvent(0, playing(LOOP)), ...empties(1, 2, 3, 4), { Selected: { frame: 0, lane: 1 } }, beatAt(at)], anchor: anchor(at), peaks: [wave(0, LOOP)] });
    if (!recording) return emit({ events: [laneEvent(1, lane('Recording', { armed: true }))] });
    return emit({ events: [laneEvent(1, lane('Recording'), LOOP)], anchor: anchor(LOOP + at), peaks: [wave(1, 0, 3, Math.floor(at / PEAK_FRAMES))] });
  };

  // ── readers ───────────────────────────────────────────────────────────────────────────────────────
  /** The tokens' colours as the browser computes them. */
  const tokens = await page.evaluate(() => Object.fromEntries(['bg', 'faint', 'dim', 'play', 'rec', 'dub', 'cyan', 'engaged'].map((name) => {
    const el = document.createElement('i');
    el.style.color = `var(--${name})`;
    document.body.append(el);
    const rgb = getComputedStyle(el).color;
    el.remove();
    return [name, rgb];
  })));
  const chips = () => page.evaluate(() => [...document.querySelectorAll('.sv-chip')].map((el) => {
    const cs = getComputedStyle(el);
    const box = el.getBoundingClientRect();
    const num = el.querySelector('.sv-chip__num');
    const lamp = el.querySelector('.sv-chip__lamp');
    const ls = lamp && getComputedStyle(lamp);
    return {
      state: el.dataset.state,
      muted: el.dataset.muted === 'true',
      label: el.getAttribute('aria-label'),
      current: el.getAttribute('aria-current') === 'true',
      color: num ? getComputedStyle(num).color : null,
      face: cs.backgroundColor,
      /** The D14 rec lamp: shown (displayed with a box) and its colour. */
      lamp: ls ? { shown: ls.display !== 'none' && lamp.getBoundingClientRect().width > 0, color: ls.backgroundColor } : null,
      animation: cs.animationName,
      box: [box.x, box.y, box.width, box.height].map(Math.round).join(','),
    };
  }));
  const hud = () => page.evaluate(() => ({
    msg: document.querySelector('.sv-msg').textContent,
    tone: document.querySelector('.sv-msg').dataset.tone ?? null,
    count: document.querySelector('.sv-count').textContent,
    bar: document.querySelector('.sv-bar')?.textContent ?? null,
    dot: [...document.querySelectorAll('.sv-dot')].findIndex((d) => d.classList.contains('is-on')),
    pill: document.querySelector('.sv-btn--view').textContent.trim(),
    text: document.querySelector('.sv').textContent,
  }));
  /** The stage canvas two frames on, counted by colour family: play green, rec red, dub amber, the
   * warm-white of the selection, grey (and the `bright` greys among them), and everything above the floor (`lit`); `dubCols` the
   * CSS px of columns that hold amber; `warmAt` is the mean
   * distance of the warm-white pixels from the numeral's anchor and their mean height, in CSS px. */
  const census = () => page.evaluate(async () => {
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
    const sv = document.querySelector('.sv');
    const c = document.querySelector('.sv-canvas');
    const scale = c.width / c.clientWidth;
    const ax = parseFloat(sv.style.getPropertyValue('--sv-count-x')) * scale;
    const ay = parseFloat(sv.style.getPropertyValue('--sv-count-y')) * scale;
    const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
    const out = { play: 0, rec: 0, dub: 0, warm: 0, grey: 0, bright: 0, lit: 0 };
    const dubCol = new Uint16Array(c.width); // amber pixels per column
    const headCol = new Uint16Array(c.width); // the now line's pixels per column: a bright, unsaturated pixel
    let dist = 0;
    let height = 0;
    let across = 0;
    for (let p = 0; p < d.length; p += 4) {
      const r = d[p], g = d[p + 1], b = d[p + 2];
      if (Math.max(r, g, b) < 40) continue;
      out.lit++;
      if (Math.min(r, g, b) > 150 && Math.max(r, g, b) - Math.min(r, g, b) < 60) headCol[(p / 4) % c.width]++;
      if (g > 80 && g - r > 40 && g - b > 15) out.play++;
      else if (r > 140 && g < 90 && r - g > 70) out.rec++;
      else if (r > 150 && g >= 90 && r - b > 80) {
        out.dub++;
        dubCol[(p / 4) % c.width]++;
      } else if (r > 200 && g > 195 && b > 180 && r >= b) {
        out.warm++;
        const x = (p / 4) % c.width, y = Math.floor(p / 4 / c.width);
        dist += Math.hypot(x - ax, y - ay);
        height += y;
        across += x;
      } else if (Math.abs(r - g) < 14 && Math.abs(g - b) < 18) {
        out.grey++;
        if (g > 85) out.bright++;
      }
    }
    // The columns holding amber (4 px or more): a playhead's few, or a layer's span.
    let dubCols = 0;
    let dubMin = -1, dubMax = -1, nowCol = 0;
    dubCol.forEach((n, x) => {
      if (n >= 4) {
        if (dubMin < 0) dubMin = x;
        dubMax = x;
      }
      if (headCol[x] > headCol[nowCol]) nowCol = x;
    });
    for (const n of dubCol) if (n >= 4) dubCols++;
    return { ...out, nowCol: Math.round(nowCol / scale), dubMin: Math.round(dubMin / scale), dubMax: Math.round(dubMax / scale), dubCols: Math.round(dubCols / scale), warmDist: Math.round(dist / Math.max(1, out.warm) / scale), warmY: Math.round(height / Math.max(1, out.warm) / scale), warmX: Math.round(across / Math.max(1, out.warm) / scale) };
  });
  /** Wait until no lane's slow light can move a pixel any more, and return the shown phase. `light.slow`
   * is a 400 ms follower Strata rounds into a ribbon's height (`rowH * (0.84 + 0.16 * slow)`): a stopped
   * lane's ribbon takes its last pixel step about a second after the stop, later on a slow runner, and
   * that step is not the loop moving. `rowH * 0.84` is a multiple of 1/25, so the last step comes at
   * `slow >= 0.125 / rowH`: under 1e-4 no ribbon lower than 1250 px has one left. Only lanes that do
   * not sound fall, so a fixture with a sounding lane never gets here. */
  const lightAtRest = async () => {
    // Polled from here: `waitForFunction` takes a predicate's promise as truthy and would not wait.
    const read = () => page.evaluate(() => import('/src/ui/stage/visual.ts').then(({ light }) => ({ phase: light.phase, move: light.move, slow: Math.max(...light.slow) })));
    const t0 = Date.now();
    let l = await read();
    while (l.slow >= 1e-4) {
      assert.ok(Date.now() - t0 < 15_000, `the stage's light never came to rest: ${JSON.stringify(l)}`);
      await settle(50);
      l = await read();
    }
    return { ...l, waitedMs: Date.now() - t0 };
  };
  /** Pixels that differ between the canvas now and `ms` later. `offBeam` (the SCOPE look only) leaves
   * out the columns the beam stands in at either grab, found where the hero bay's top tenth is bright. */
  const moved = (ms, offBeam = false) => page.evaluate(async ([wait, skipBeam]) => {
    const c = document.querySelector('.sv-canvas');
    const grab = async () => {
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
      return c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
    };
    const skip = new Uint8Array(c.width);
    const markBeam = (d) => {
      if (!skipBeam) return;
      const g = window.__sc.geom();
      const y = g.top + Math.floor(0.1 * 2 * g.unit);
      const half = Math.ceil(9 * g.dpr); // the beam's glow is 14 CSS px wide
      for (let x = g.x0; x < g.x0 + g.tw; x++) {
        const p = 4 * (y * c.width + x);
        if (Math.max(d[p], d[p + 1], d[p + 2]) < 150) continue;
        for (let k = Math.max(0, x - half); k <= Math.min(c.width - 1, x + half); k++) skip[k] = 1;
      }
    };
    const a = await grab();
    await new Promise((r) => setTimeout(r, wait));
    const b = await grab();
    markBeam(a);
    markBeam(b);
    let n = 0;
    for (let p = 0; p < a.length; p += 4) {
      if (skip[(p / 4) % c.width]) continue;
      if (Math.abs(a[p] - b[p]) + Math.abs(a[p + 1] - b[p + 1]) + Math.abs(a[p + 2] - b[p + 2]) > 24) n++;
    }
    return n;
  }, [ms, offBeam]);
  /** HUD boxes: whether any two overlap, any leaves the window, and a chip number's cap height. */
  const layout = () => page.evaluate(async () => {
    await document.fonts.ready;
    const parts = { chips: '.sv-chips', tempo: '.sv-tempo', msg: '.sv-msg', controls: '.sv-ctl', numeral: '.sv-count__n' };
    const boxes = Object.entries(parts).map(([name, q]) => [name, document.querySelector(q)?.getBoundingClientRect()]).filter(([, b]) => b && b.width > 0);
    const problems = [];
    for (const [name, b] of boxes) {
      if (b.left < 0 || b.top < 0 || b.right > innerWidth || b.bottom > innerHeight) problems.push(`${name} leaves the window`);
      for (const [other, o] of boxes) if (name < other && b.left < o.right && o.left < b.right && b.top < o.bottom && o.top < b.bottom) problems.push(`${name} overlaps ${other}`);
    }
    const chip = getComputedStyle(document.querySelector('.sv-chip__num'));
    const ctx = document.createElement('canvas').getContext('2d');
    ctx.font = `${chip.fontWeight} ${chip.fontSize} ${chip.fontFamily}`;
    return { problems, capPx: Math.round(ctx.measureText('5').actualBoundingBoxAscent * 10) / 10, boxes: Object.fromEntries(boxes.map(([n, b]) => [n, [b.x, b.y, b.width, b.height].map(Math.round).join(',')])) };
  });
  let vp = '1280x820';
  const shots = [];
  const shoot = async (scene) => {
    const file = `${outDir}/${vp}-${await view()}-${scene}.png`;
    await page.screenshot({ path: file });
    shots.push({ file, vp, view: await view(), scene });
  };

  await boot(page);
  // Nothing may remount under the stage view: remember a normal lane's canvas element.
  await page.evaluate(() => { window.__svCanvas = document.querySelector('.lp-lane canvas'); });

  await group('enter', async () => {
    await expectOpen(false, 'at launch');
    await page.keyboard.press('b');
    await expectOpen(true, 'B key opens');
    await page.keyboard.press('b');
    await expectOpen(false, 'B key closes');
    await page.evaluate(() => import('/src/app/actions.ts').then((m) => m.runAction('stageView')));
    await expectOpen(true, 'stageView action opens');
    await page.evaluate(() => import('/src/app/actions.ts').then((m) => m.runAction('stageView')));
    await expectOpen(false, 'stageView action closes');
    await page.getByRole('button', { name: 'Stage view', exact: true }).click();
    await expectOpen(true, 'command-bar cap opens');
    await page.getByRole('button', { name: 'Exit stage view', exact: true }).click();
    await expectOpen(false, 'the exit button closes');
    await page.keyboard.press('B');
    await expectOpen(true, 'Shift+B opens');
    assert.equal(await page.evaluate(() => document.activeElement === document.querySelector('.sv')), true, 'focus moves to the dialog root');
    assert.equal(await page.locator('.sv').getAttribute('role'), 'dialog');
    assert.equal(await page.locator('.sv-canvas').getAttribute('aria-hidden'), 'true', 'the canvas is hidden from the accessibility tree');
    assert.equal(await page.locator('.sv-msg').getAttribute('aria-live'), 'polite', 'the message line is a polite live region');
    await page.keyboard.press('Escape');
    await expectOpen(false, 'Escape closes');
    const same = await page.evaluate(() => window.__svCanvas === document.querySelector('.lp-lane canvas') && window.__svCanvas.isConnected);
    assert.equal(same, true, 'the normal lane canvas is the same element after the stage view (no remount)');
  });

  await group('views', async () => {
    await page.evaluate(() => localStorage.removeItem('lf.stageView'));
    await page.reload();
    await page.waitForFunction(() => '__lf' in window);
    await boot(page);
    await setOpen(true);
    assert.equal(await view(), VIEWS[0].id, `a first open shows the default look, ${VIEWS[0].id}`);
    assert.equal(VIEWS[0].id, 'scope', 'the default look is scope, the one that draws the engine\'s live columns');
    await pressSends('3', { SelectTrack: 2 }, 'a digit inside the view sends SelectTrack');
    await emit({ events: [{ Selected: { frame: 0, lane: 2 } }] });
    const seen = [];
    for (let k = 0; k < VIEWS.length; k++) {
      const h = await hud();
      seen.push(await view());
      assert.equal(h.pill, VIEWS[k].name, `the view switch names the look (${h.pill})`);
      assert.equal(await page.locator('.sv canvas').count(), 1, 'one stage canvas');
      assert.deepEqual((await chips()).map((c) => c.current), [false, false, true, false, false], `lane 3 stays selected in ${VIEWS[k].id}`);
      await clearSent();
      if (k % 2 === 0) await page.keyboard.press('v');
      else {
        await page.mouse.move(640, 400);
        await page.locator('.sv-btn--view').click();
      }
      await settle(120);
      // A look switch touches the transport with nothing, as it always did. The one command it may
      // send is the live scope columns being asked for or let go of, and only where `wantsScope`
      // actually changes between the two looks: pin that exactly, so a switch that sends a command
      // it should not, or drops one it should, still fails here.
      const from = VIEWS[k];
      const to = VIEWS[(k + 1) % VIEWS.length];
      const wantsColumns = (d) => d.wantsScope === true;
      const owed = wantsColumns(from) === wantsColumns(to) ? [] : [{ SetScope: wantsColumns(to) }];
      assert.deepEqual(await sent(), owed, `switching ${from.id} to ${to.id} sends the engine only what the columns need`);
    }
    console.log(JSON.stringify({ cycle: seen, wrapsTo: await view() }));
    assert.deepEqual(seen, VIEWS.map((v) => v.id), 'V and the view switch step the looks in order');
    assert.equal(await view(), VIEWS[0].id, 'the cycle wraps to the first look');
    // Leave it on the last look: it must survive a close, a reopen and a reload.
    const lastView = VIEWS.at(-1).id;
    await showView(lastView);
    await setOpen(false);
    await setOpen(true);
    assert.equal(await view(), lastView, 'the look survives close and reopen');
    const size = await page.evaluate(() => {
      const c = document.querySelector('.sv-canvas');
      return { width: c.width, height: c.height, cw: c.clientWidth, ch: c.clientHeight, dpr: devicePixelRatio };
    });
    assert.deepEqual([size.width, size.height], [Math.round(size.cw * Math.min(size.dpr, 1.5)), Math.round(size.ch * Math.min(size.dpr, 1.5))], 'the backing store matches the element');
    await page.setViewportSize({ width: 1000, height: 700 });
    await page.waitForFunction(() => document.querySelector('.sv-canvas').width === 1000 && document.querySelector('.sv-canvas').height === 700);
    await page.reload();
    await page.waitForFunction(() => '__lf' in window);
    await boot(page);
    assert.equal((await isOpen()).open, false, 'a reload starts in the normal UI (open is session-only)');
    await setOpen(true);
    assert.equal(await view(), lastView, 'the look survives a page reload');
    await page.evaluate(() => { window.__svCanvas = document.querySelector('.lp-lane canvas'); });
    // The device-pixel ratio is capped at 1.5: on a 2x screen the backing store is 1.5x the element.
    const context = await browser.newContext({ deviceScaleFactor: 2 });
    const hi = await open({ context, viewport: { width: 1000, height: 700 }, init });
    await boot(hi.page);
    await hi.page.keyboard.press('b');
    await hi.page.waitForSelector('.sv-canvas');
    const capped = await hi.page.evaluate(() => {
      const c = document.querySelector('.sv-canvas');
      return { width: c.width, cw: c.clientWidth, dpr: devicePixelRatio };
    });
    await context.close();
    console.log(JSON.stringify({ size, capped }));
    assert.equal(capped.dpr, 2, 'control: the screen is 2x');
    assert.equal(capped.width, Math.round(capped.cw * 1.5), 'the device-pixel ratio is capped at 1.5');
  });

  await group('chips', async () => {
    await setOpen(true);
    const expectChips = async (scene, want, selected) => {
      await settle(120);
      const got = await chips();
      console.log(JSON.stringify({ scene, chips: got.map((c) => `${c.state}${c.muted ? '+muted' : ''}${c.current ? '*' : ''}`) }));
      for (const [i, [state, token, word]] of want.entries()) {
        assert.equal(got[i].state, state, `${scene}: chip ${i + 1} reads ${got[i].state}, want ${state}`);
        assert.match(got[i].label, new RegExp(`^Track ${i + 1}, ${word}`), `${scene}: chip ${i + 1} is named "${got[i].label}"`);
        if (i === selected) {
          assert.equal(got[i].face, tokens.engaged, `${scene}: the selected chip has the warm face`);
          assert.equal(got[i].color, tokens.bg, `${scene}: the selected chip's number is dark`);
        } else assert.equal(got[i].color, tokens[token], `${scene}: chip ${i + 1}'s number is ${token}`);
        // D14: REC and OVERDUB told from PLAYING without colour, by the round lamp beside the bar.
        if (state === 'rec' || state === 'dub') {
          assert.equal(got[i].lamp?.shown, true, `${scene}: chip ${i + 1} (${state}) shows the rec lamp`);
          assert.equal(got[i].lamp.color, tokens[state], `${scene}: chip ${i + 1}'s rec lamp is lit ${state}`);
        } else if (state === 'play' || state === 'empty') assert.equal(got[i].lamp?.shown, false, `${scene}: chip ${i + 1} (${state}) shows no rec lamp`);
      }
      assert.deepEqual(got.map((c) => c.current), got.map((_, i) => i === selected), `${scene}: aria-current follows the selection`);
      return got;
    };
    const E = ['empty', 'faint', 'empty'];
    const atEmpty = await expectChips('empty', [E, E, E, E, E], 0);
    await emit({ events: [{ Selected: { frame: 0, lane: 4 } }] });
    await countIn(4);
    await expectChips('count-in', [['armed', 'dub', 'armed'], E, E, E, E], 4);
    await emit({ events: [laneEvent(0, lane('Recording', { autoArmed: true }))] });
    // LISTEN is cyan across the app (the app.css header; the looper lanes), never the armed amber.
    await expectChips('listening', [['listening', 'cyan', 'listening'], E, E, E, E], 4);
    await firstTake(1);
    const rec = await expectChips('recording', [['rec', 'rec', 'recording'], E, E, E, E], 4);
    assert.equal(rec[0].animation, 'sv-rec', 'a recording chip pulses');
    await emit({
      events: [transport(LOOP, true, 120), laneEvent(0, playing(LOOP)), laneEvent(1, stopped(LOOP)), laneEvent(2, playing(LOOP)), laneEvent(3, lane('Overdubbing', { length: LOOP })), ...empties(4)],
      anchor: anchorAt(RATE),
      peaks: [0, 1, 2, 3].map((i) => wave(i, LOOP)),
    });
    await page.evaluate(() => window.__lf.looper.setMute(2, true));
    const mixed = await expectChips('mixed', [['play', 'play', 'playing'], ['stop', 'dim', 'stopped'], ['play', 'faint', 'muted'], ['dub', 'dub', 'overdubbing'], E], 4);
    assert.equal(mixed[2].muted, true, 'a muted playing lane is marked muted');
    await emit({ events: [laneEvent(4, lane('Recording', { armed: true })), { Beat: { frame: RATE, beatInBar: 2, countLeft: 0, clicked: false } }] });
    const armed = await expectChips('armed later take', [['play', 'play', 'playing'], ['stop', 'dim', 'stopped'], ['play', 'faint', 'muted'], ['dub', 'dub', 'overdubbing'], ['armed', 'dub', 'armed']], 4);
    assert.deepEqual(armed.map((c) => c.box), atEmpty.map((c) => c.box), 'the chips did not move between EMPTY and the mixed states');
    const { text } = await hud();
    console.log(JSON.stringify({ stageText: text }));
    assert.doesNotMatch(text, /STOP\b|EMPTY|PLAY|\bDUB\b|\bREC\b|MUTE|REV|dB|\d s\b|VOL|BARS?/, 'no state word, dB, loop seconds or MUTE/REV flag is left');
  });

  for (const v of LANED) {
    await group(`pixels-${v.id}`, async () => {
      await setOpen(true);
      await showView(v.id);
      const empty = await census();
      await loops(1, 'Playing');
      await settle(400);
      const play = await census();
      await page.evaluate(() => window.__lf.looper.setMute(0, true));
      await settle(300);
      // HORIZON's now line flares on a beat, bright grey on top of the muted loop: there the clock is parked
      // at four places of the loop, the flare of getting there over and its picture redrawn, and every bar
      // below holds at each of them.
      const muteds = [];
      if (v.id === 'horizon') {
        for (const bars of [0.3, 2.3, 4.3, 6.3]) {
          await emit({ anchor: parkedAt(bars * BAR) });
          await settle(600);
          const flare = await page.evaluate(() => import('/src/ui/stage/visual.ts').then(({ light }) => performance.now() - light.beatAt));
          assert.ok(flare > 400, `control: the beat's flare (260 ms, then up to 8 frames) is over at the census (${Math.round(flare)} ms)`);
          muteds.push(await census());
        }
      } else muteds.push(await census());
      await page.evaluate(() => window.__lf.looper.setMute(0, false));
      await loops(1, 'Stopped');
      await settle(900);
      const stop = await census();
      // At rest the loop is cued at its start: the engine's phase runs on, the drawing holds still.
      const phases = await page.evaluate(async () => {
        const a = window.__lf.looper.phaseValue();
        await new Promise((r) => setTimeout(r, 300));
        return [a, window.__lf.looper.phaseValue()];
      });
      await lightAtRest();
      const restMoved = await moved(300);
      await loops(1, 'Playing');
      await settle(300);
      const playMoved = await moved(300);
      await emit({ events: [laneEvent(0, lane('Overdubbing', { length: LOOP }))] });
      await settle(400);
      // A bar's flash (160 ms of a 2 s bar) widens the now line over the dub's amber head: of two
      // censuses 200 ms apart, at least one falls outside it.
      const dubs = [await census()];
      await settle(200);
      dubs.push(await census());
      const dub = dubs[0].dub >= dubs[1].dub ? dubs[0] : dubs[1];
      // The same overdub 700 ms on: its written layer must have grown (at most one of these is a flash frame).
      await settle(500);
      dubs.push(await census());
      await laterTake(true, 3 * BAR);
      await settle(300);
      const rec = await census();
      console.log(JSON.stringify({ view: v.id, dubs: dubs.map((d) => [d.nowCol, d.dubMin, d.dubMax, d.dubCols]), empty, play, muteds, stop, dub, rec, restMoved, playMoved, phases }));
      assert.ok(play.play > 1500, `PLAYING draws in the play colour (${play.play} px)`);
      assert.ok(empty.play === 0 && empty.lit < play.lit / 3, `EMPTY is near the floor (${empty.lit} lit px against ${play.lit})`);
      for (const muted of muteds) {
        assert.ok(muted.play < play.play * 0.02, `MUTED has no play colour left (${muted.play} px)`);
        assert.ok(muted.grey > empty.grey + 500, `MUTED draws its loop in grey (${muted.grey} px against ${empty.grey} empty)`);
        assert.ok(stop.bright > muted.bright + 1000, `STOPPED is brighter than MUTED (${stop.bright} bright grey px against ${muted.bright})`);
      }
      const muted = muteds[0];
      assert.ok(stop.play < play.play * 0.02 && stop.bright > muted.bright + 1000, `STOPPED is grey and brighter than MUTED (${stop.bright} bright grey px against ${muted.bright})`);
      assert.ok(dub.dub > 60 && dub.play > 500, `an overdub adds amber over the loop's green (${dub.dub} amber, ${dub.play} green px)`);
      // STRATA's playhead alone is amber in the dub's bay, 2 or 3 columns wide: the layer the overdub has
      // written in its 400 ms or more (about 29 CSS px of the 16 s loop at 1280x820) must span far wider.
      if (v.id === 'strata') assert.ok(dub.dubCols >= 15, `strata: the overdub's written layer reads amber across ${dub.dubCols} CSS px of columns (want 15 or more: the playhead alone is about 3)`);
      if (v.id === 'strata') {
        // The layer lies behind the now line (the playhead's own width and a few px of antialiasing apart) and grows with the take.
        for (const d of dubs) assert.ok(d.dubMax <= d.nowCol + 6, `strata: no amber right of the now line (amber reaches x ${d.dubMax}, the now line is at ${d.nowCol} CSS px)`);
        const reach = (d) => d.nowCol - d.dubMin;
        const early = Math.min(reach(dubs[0]), reach(dubs[1]));
        const late = reach(dubs[2]);
        assert.ok(late >= early + 20, `strata: the overdub's layer grows with the take (reaches ${early} CSS px back, then ${late} px 700 ms on; want 20 more)`);
      }
      assert.ok(rec.rec > 300, `a recording take draws in rec-red (${rec.rec} px)`);
      assert.ok(phases[1] !== phases[0], 'control: the engine phase runs on at rest');
      assert.ok(restMoved < 40, `at rest the drawing holds still (${restMoved} px moved in 300 ms)`);
      assert.ok(playMoved > 400, `control: a playing loop moves (${playMoved} px in 300 ms)`);
      // The warm-white selection mark follows the selected lane.
      await loops(4, 'Stopped');
      await emit({ events: [{ Selected: { frame: 0, lane: 0 } }] });
      await settle(900);
      const first = await census();
      await pressSends('4', { SelectTrack: 3 }, 'a digit inside the view sends SelectTrack');
      await emit({ events: [{ Selected: { frame: 0, lane: 3 } }] });
      await settle(150);
      const fourth = await census();
      console.log(JSON.stringify({ view: v.id, selection: { first: [first.warm, first.warmDist, first.warmY, first.warmX], fourth: [fourth.warm, fourth.warmDist, fourth.warmY, fourth.warmX] } }));
      assert.ok(first.warm > 200 && fourth.warm > 200, 'the selected lane carries a warm-white mark');
      // The ring looks (orbit, ember) mark the selection with a circle round the centre: it moves inward, not down.
      if (v.id === 'orbit' || v.id === 'ember') assert.ok(fourth.warmDist < first.warmDist - 20, `${v.id}: the selection circle moves inward for lane 4 (${first.warmDist} to ${fourth.warmDist} px)`);
      // HORIZON's lanes stand side by side, so its mark moves to the right. This reads the pads' mark (the
      // census's warm white is theirs); the road's selected edges are `horizon-pace`'s and `horizon-context`'s.
      else if (v.id === 'horizon') assert.ok(fourth.warmX > first.warmX + 80, `horizon: the selection mark moves right for lane 4 (${first.warmX} to ${fourth.warmX} px)`);
      else assert.ok(fourth.warmY > first.warmY + 40, `${v.id}: the selection mark moves down for lane 4 (${first.warmY} to ${fourth.warmY} px)`);
    });
  }

  await group('scope', async () => {
    // The engine's live scope columns, which only the SCOPE look draws: the taps being asked for and
    // let go, the columns reaching the bays, the accumulation the look's whole claim rests on, and an
    // xrun costing one 4 ms window rather than the trace. Nothing but this group emits a batch, so
    // every other group still runs the look with no column at all, as the browser rig did before them.
    await setOpen(true);
    await showView('scope');
    await setOpen(false);
    await settle(150);

    // ── 1. the taps are asked for, and let go ──────────────────────────────────────────────────────
    // `src/app.tsx` owns the one `SetScope`, and waits for the feed's FIRST reset frame before it
    // sends anything; `fresh` sent that frame, so the ask is owed from here on.
    const other = VIEWS.find((d) => !d.wantsScope);
    assert.ok(VIEWS[0].id === 'scope' && VIEWS[0].wantsScope === true, 'SCOPE is the default look and the one that wants the columns');
    assert.ok(other, 'another look does not want them (the control for letting them go)');
    const asked = [];
    const step = async (what, act) => {
      await clearSent();
      await act();
      await settle(150);
      const got = await sent();
      asked.push([what, got]);
      return got;
    };
    const opened = await step('open on SCOPE', () => setOpen(true));
    const away = await step(`step to ${VIEWS[1].id}`, () => page.keyboard.press('v'));
    const back = await step('step back to SCOPE', () => showView('scope'));
    const closed = await step('close while SCOPE shows', () => setOpen(false));
    console.log(JSON.stringify({ taps: asked }));
    assert.deepEqual(opened, [{ SetScope: true }], 'opening the view on SCOPE asks the engine for the taps, and sends nothing else');
    // Which step owes which command is the `views` group's assertion, computed from the looks' own
    // `wantsScope`; this one owes the OPEN and the CLOSE, and that a step back asks again.
    assert.deepEqual(away, VIEWS[1].wantsScope ? [] : [{ SetScope: false }], `stepping to ${VIEWS[1].id} lets the taps go, and sends nothing else`);
    assert.deepEqual(back.at(-1), { SetScope: true }, `stepping back to SCOPE asks for them again (${JSON.stringify(back)})`);
    assert.deepEqual(closed, [{ SetScope: false }], 'closing the view while SCOPE shows lets the taps go');
    assert.deepEqual(asked.flatMap(([, cs]) => cs).filter((c) => !('SetScope' in c)), [], 'none of those steps touches the transport');

    // ── 2. the columns draw ────────────────────────────────────────────────────────────────────────
    /** `count` lanes PLAYING over a master loop of `span` frames and NO recorded take: the still
     * bitmap holds no contour, so everything lit inside a bay is the live light or the beam. The clock
     * is parked at 0.97 of the sweep, right of every window read here: these sweeps run faster than
     * the clock, so their columns are never fresh by it and the drawn playhead carries the beam.
     *
     * The wait is long on purpose, and twice over. A bay whose lane does not sound CLEARS its live
     * layer instead of fading it, so each lane's light has to be up (150 ms) before any column lands.
     * And a reset frame empties the MIRROR but not the look's trace canvas: what the scene before left
     * there is carried away by the stale-stream fade, which needs 250 ms of silence and then 400 ms.
     * Measured: at a 300 ms wait the previous case's light was still 87 % standing, the next batch
     * froze the fade where it stood, and a baseline read there made a dim case measure NEGATIVE
     * light (2026-10-09). */
    const liveLanes = async (span, count) => {
      await boot(page);
      await emit({
        events: [transport(span, true, 120), ...[0, 1, 2, 3, 4].map((i) => laneEvent(i, i < count ? playing(span) : lane('Empty'))), { Selected: { frame: 0, lane: 0 } }],
        anchor: parkedAt(0.97 * span),
      });
      await settle(900);
    };
    await setOpen(true);
    assert.equal(await view(), 'scope', 'the SCOPE look shows');
    const HERO = [0, 0.04, 0.9];
    const LANE1 = [1, 0.04, 0.9];
    await liveLanes(LOOP, 5);
    const darkBays = await readBays([HERO, LANE1]);
    const dark = await census();
    await sweep({ span: LOOP, amp: RICH_AMP, gain: RICH_GAIN, cuts: RICH_CUTS, passes: 3 });
    const litBays = await readBays([HERO, LANE1]);
    const lit = await census();
    console.log(JSON.stringify({ columnsDraw: { census: { noColumns: dark, columns: lit }, hero: [darkBays[0], litBays[0]], lane1: [darkBays[1], litBays[1]] } }));
    assert.ok(lit.play > dark.play + 20_000, `the lane bays carry live light that was not there before the columns (${lit.play} play-green px against ${dark.play}, whose only green is the beam)`);
    assert.ok(litBays[1].lit > darkBays[1].lit + 8000, `lane 1's bay: the live light is new (${litBays[1].lit} lit px against ${darkBays[1].lit}, whose only light is the beam)`);
    assert.ok(litBays[1].g > darkBays[1].g * 1.4, `lane 1's bay: and it is the lane's own green (${litBays[1].g} green over its rectangle against ${darkBays[1].g})`);
    assert.ok(litBays[0].lit > darkBays[0].lit + 10_000, `the hero bay carries the engine's output as a body (${litBays[0].lit} lit px against ${darkBays[0].lit}, which is the beam alone)`);
    assert.ok(litBays[0].r > darkBays[0].r * 1.4, `and that body is the warm white of the master (${litBays[0].r} red over its rectangle against ${darkBays[0].r})`);

    // ── 3. a locked pass accumulates, a one-off decays ─────────────────────────────────────────────
    // The look dims each new column's own pixel column by FADE and adds the light at ADD over it, so a
    // pass landing on the pass before it converges on ADD / FADE while a one-off tops out at ADD and
    // the next passes of silence carry it away. That is the look's whole claim and the only thing that
    // says a locked loop from a one-off without anything moving.
    //
    // Run at BOTH densities, because the fold is where this can go wrong: on a long loop many raw
    // columns share one device pixel, and a look that dimmed and drew such a pixel once per COLUMN
    // instead of once per PASS would measure how many columns landed there, which repeating a pass
    // does not change. The batch boundaries are moved across the pulse for the same reason: a fold
    // that only holds inside one batch fails exactly where a pulse straddles two.
    const densities = [
      { name: 'short loop: one column over several device px', span: SHORT, cols: SHORT_COLUMNS, pulse: [40, 50], split: [0, 45, SHORT_COLUMNS], passes: 10, silence: 4 },
      { name: 'long loop: several columns to a device px', span: LOOP, cols: LOOP_COLUMNS, pulse: [1200, 1340], split: [0, 700, 1270, 2000, 2700, 3400, LOOP_COLUMNS], passes: 8, silence: 3 },
    ];
    for (const d of densities) {
      const amp = pulseAmp(d.cols, d.pulse[0], d.pulse[1]);
      const whole = cutsEvery(d.cols, CHUNK);
      // The pulse's own stretch of the bay, with a 2 % margin for the width of one column.
      const win = [[1, Math.max(0, d.pulse[0] / d.cols - 0.02), Math.min(1, d.pulse[1] / d.cols + 0.02)]];
      /** One scene's worth: the bay's green with the trace clear, then after `passes` passes. The
       * baseline is read AFTER a primer-only sweep, so both reads meet the look in step with the
       * mirror; the parked clock keeps the beam right of the window in both. */
      const run = async (cuts, passes, silentAfter) => {
        await liveLanes(d.span, 1);
        await sweep({ span: d.span, amp, gain: LANE1_ONLY, cuts, passes: 0 });
        const base = (await readBays(win))[0];
        await sweep({ span: d.span, amp, gain: LANE1_ONLY, cuts, passes, silentAfter });
        const after = (await readBays(win))[0];
        return { light: after.g - base.g, base: base.g, raw: after.g, box: after.box };
      };
      const single = await run(whole, 1, 0);
      const locked = await run(whole, d.passes, 0);
      // The stream stops here. The per-column dim only erases where a new column lands, so the trace
      // would otherwise freeze with light on it: the look fades it out over a bounded time and then
      // holds still. Read the bay once the fade is over, and then that nothing moves but the beam,
      // which the drawn playhead carries on while the loop moves (section 5).
      await settle(1200);
      const faded = (await readBays(win))[0];
      const stillPx = await moved(300, true);
      const oneOff = await run(whole, 1 + d.silence, 1);
      const singleCut = await run(d.split, 1, 0);
      const lockedCut = await run(d.split, d.passes, 0);
      const oneOffCut = await run(d.split, 1 + d.silence, 1);
      const geom = await page.evaluate((span) => ({ ...window.__sc.geom(), cw: window.__sc.geom().cw(span) }), d.span);
      console.log(JSON.stringify({
        accumulation: d.name,
        columnsPerPass: d.cols,
        columnWidthPx: geom.cw,
        tracePx: geom.tw,
        window: single.box,
        passes: d.passes,
        // Green summed over the window, the same scene's still picture subtracted: what the live
        // columns alone put there.
        greenOverTheStillPicture: {
          onePass: single.light,
          passRepeated: locked.light,
          onePassThenSilence: oneOff.light,
          onePassSplitBatch: singleCut.light,
          passRepeatedSplitBatch: lockedCut.light,
          onePassThenSilenceSplitBatch: oneOffCut.light,
        },
        streamStopped: { greenLeft: faded.g - locked.base, movedPx: stillPx },
      }));
      assert.ok(single.light > 20_000, `${d.name}: one pass of columns lights the bay (${single.light} green over the still picture)`);
      assert.ok(locked.light > single.light * 1.8, `${d.name}: the same pass repeated ${d.passes} times is brighter than one (${locked.light} against ${single.light})`);
      assert.ok(oneOff.light < single.light * 0.5, `${d.name}: one pass then ${d.silence} of silence falls below its own single pass (${oneOff.light} against ${single.light})`);
      assert.ok(singleCut.light > 20_000, `${d.name}: one pass split across two batches lights the bay (${singleCut.light})`);
      assert.ok(lockedCut.light > singleCut.light * 1.8, `${d.name}: a pass split across two batches still accumulates (${lockedCut.light} against ${singleCut.light})`);
      assert.ok(oneOffCut.light < singleCut.light * 0.5, `${d.name}: and split, a one-off still decays (${oneOffCut.light} against ${singleCut.light})`);
      assert.ok(Math.abs(lockedCut.light - locked.light) < locked.light * 0.25, `${d.name}: where the batch boundary falls does not change what a locked pass leaves (${lockedCut.light} split against ${locked.light} whole)`);
      assert.ok(faded.g - locked.base < single.light * 0.05, `${d.name}: the stale stream fades out, not freezes mid-light (${faded.g - locked.base} green left of ${locked.light})`);
      assert.ok(stillPx < 20, `${d.name}: and then the drawing holds still but for the beam (${stillPx} px moved in 300 ms)`);
    }

    // ── 4. a gap does not wipe the trace ───────────────────────────────────────────────────────────
    // An xrun, a ring overrun, a held feed: the engine says it cannot splice this batch onto the one
    // before it. That costs one 4 ms window; a full-screen clear mid-jam would read as a bug. (The one
    // case the look IS allowed to clear on is the sweep's SPAN changing, which means every old
    // column's x now means something else.) The read sits in the same evaluate as the emit, so the
    // stale-stream fade 250 ms later cannot be mistaken for the gap's doing.
    const amp = pulseAmp(SHORT_COLUMNS, 40, 50);
    const win = [[1, 0.28, 0.42]];
    const cuts = cutsEvery(SHORT_COLUMNS, CHUNK);
    await liveLanes(SHORT, 1);
    await sweep({ span: SHORT, amp, gain: LANE1_ONLY, cuts, passes: 0 });
    const gapBase = (await readBays(win))[0].g;
    await sweep({ span: SHORT, amp, gain: LANE1_ONLY, cuts, passes: 6 });
    const gap = await page.evaluate(async (o) => {
      const before = window.__sc.read(o.bays)[0];
      window.__lf.native.emit({ seq: o.seq, reset: false, events: [], scope: window.__sc.batch(o.base, o.amp, o.gain, 0, 4, false, true) });
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
      return { before, after: window.__sc.read(o.bays)[0] };
    }, { bays: win, seq: ++seq, base: 9 * SHORT, amp, gain: LANE1_ONLY });
    const held = [gap.before.g - gapBase, gap.after.g - gapBase];
    console.log(JSON.stringify({ gap: { greenOverTheStillPicture: { beforeTheGap: held[0], afterIt: held[1] }, still: gap.after.g } }));
    assert.ok(held[0] > 20_000, `control: the bay holds live light before the gap (${held[0]} green over the still picture)`);
    assert.ok(held[1] > held[0] * 0.8, `a gap costs one 4 ms window, not the trace (${held[1]} green left of ${held[0]})`);
    // ── 5. the beam stands where the HUD's bar says ────────────────────────────────────────────────
    // A later take in flight beside a playing loop, 2.6 bars into 8: the HUD reads bar 3. Read the
    // bar read-out and the beam's x off the canvas in one frame, twice: with no column ever (the
    // browser rig's ordinary case) and after a stream of columns that STOPPED a second before the
    // scene (the screenshot sheets' case: their rich scenes leave columns in the mirror, and a device
    // has the same mirror whenever the columns stop while the loop moves: the taps reopened and not
    // yet answered, a held feed). The beam is read in the hero bay's top tenth, which only the beam
    // reaches (the master's body stays inside the middle 70 %), as the centre of its bright core.
    const beamAndBar = () => page.evaluate(async () => {
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
      const { light } = await import('/src/ui/stage/visual.ts');
      const g = window.__sc.geom();
      const label = document.querySelector('.sv-bar')?.getAttribute('aria-label') ?? '';
      const [, bar, bars] = label.match(/Bar (\d+) of (\d+)/) ?? [];
      const y = g.top + Math.floor(0.1 * 2 * g.unit);
      const row = document.querySelector('.sv-canvas').getContext('2d').getImageData(g.x0, y, g.tw, 1).data;
      let sum = 0;
      let n = 0;
      for (let x = 0; x < g.tw; x++) {
        if (Math.max(row[4 * x], row[4 * x + 1], row[4 * x + 2]) >= 150) {
          sum += x + 0.5;
          n++;
        }
      }
      return { bar: Number(bar), bars: Number(bars), beamPx: n, beam: n > 0 ? sum / n / g.tw : null, drawn: light.phase, tw: g.tw };
    });
    const agree = (what, r) => {
      // One column: the beam's core (2 device px) plus a frame's travel (16 ms of 16 s, 1.3 px).
      const tol = 4 / r.tw;
      assert.ok(r.beam !== null && r.beamPx <= 6, `${what}: one beam stands in the hero bay (${r.beamPx} bright px)`);
      const lo = (r.bar - 1) / r.bars;
      const hi = r.bar / r.bars;
      assert.ok(r.beam >= lo - tol && r.beam <= hi + tol, `${what}: the beam at ${r.beam.toFixed(4)} of the sweep stands inside the HUD's bar ${r.bar} of ${r.bars} ([${lo}, ${hi}])`);
      assert.ok(Math.abs(r.beam - r.drawn) <= tol, `${what}: the beam at ${r.beam.toFixed(4)} is the drawn playhead at ${r.drawn.toFixed(4)}, within one column (${tol.toFixed(4)})`);
    };
    await boot(page);
    await settle(900);
    await laterTake(true, 2.6 * BAR);
    await settle(450);
    const noColumn = await beamAndBar();
    await rich(6.02 * BAR, 450);
    await page.evaluate(() => window.__lf.looper.setMute(1, false));
    await settle(1000);
    await laterTake(true, 2.6 * BAR);
    await settle(450);
    const afterStop = await beamAndBar();
    console.log(JSON.stringify({ beamAndBar: { noColumn, afterAStoppedStream: afterStop } }));
    agree('no column ever', noColumn);
    agree('a stream that stopped', afterStop);

    // The HUD's bar is the bar the drawn playhead stands in, read from the wrapped phase: opened a
    // quarter beat before bar 3's line it reads bar 2, and over the loop's last beat bar 8, where the
    // beam stands (rounding to the nearest beat read bar 3 and bar 1, and a slack added before the
    // wrap read bar 1 inside its last window), in 4/4 and in 6/8 (two dotted quarters a bar); just
    // past the wrap it reads bar 1. Each scene shows the beat the playhead last crossed.
    const SIX_EIGHT = { num: 6, den: 8, beats: 2 };
    const hudScenes = [
      ['a quarter beat before bar 3', 7.75, 4],
      ['a third of a beat before the loop end', 31.68, 4],
      ['inside the last slack window before the loop end', 0.9990234375 * 32, 4],
      ['at the loop start after the wrap', 32, 4],
      ['in 6/8, at 0.999 of the loop', 0.999 * 16, 2],
    ];
    for (const [what, beats, perBar] of hudScenes) {
      await setOpen(false);
      await boot(page);
      const master = 8 * perBar * (RATE / 2);
      const meter = perBar === 2 ? SIX_EIGHT : undefined;
      const crossed = Math.floor(beats);
      await emit({
        events: [{ Transport: { frame: 0, master, bpm: 120, locked: true, ...(meter ? { meter } : {}) } }, laneEvent(0, playing(master)), ...empties(1, 2, 3, 4), { Beat: { frame: crossed * (RATE / 2), beatInBar: crossed % perBar, countLeft: 0, clicked: false } }],
        anchor: parkedAt(beats * (RATE / 2)),
        peaks: [wave(0, master)],
      });
      await setOpen(true);
      const r = await beamAndBar();
      console.log(JSON.stringify({ hudBar: { what, ...r } }));
      assert.equal(r.bar, Math.floor((crossed % (8 * perBar)) / perBar) + 1, `opened ${what}: the HUD reads the bar the playhead stands in`);
      agree(`opened ${what}`, r);
    }
    // The control for the slack: the loop's downbeat shown 5 ms before the playhead reaches it (a
    // timer's millisecond, a new anchor) reads bar 1, not the bar before it.
    await setOpen(false);
    await boot(page);
    await emit({ events: [transport(LOOP, true, 120), laneEvent(0, playing(LOOP)), ...empties(1, 2, 3, 4)], anchor: parkedAt(31.99 * (RATE / 2)), peaks: [wave(0, LOOP)] });
    await setOpen(true);
    await emit({ events: [{ Beat: { frame: LOOP, beatInBar: 0, countLeft: 0, clicked: false } }] });
    await settle(100);
    const early = await hud();
    assert.match(early.bar, /^1\s*\/\s*8$/, `the loop's downbeat shown a moment early reads bar 1 (${early.bar})`);

    /**
     * The SCOPE look's frames run by hand, `dt` ms apart, all in one task, so no real frame lands in
     * between and the stage's own loop resumes after it (`kick` restarts one the view mounted with
     * none). Each frame parks the clock at its own heard frame, `rate` frames a second on from
     * `heard0` (0 holds it still), so the drawn playhead stands exactly there, and `plan[k]` delivers
     * the columns that finished since the last delivery, up to `plan[k]` frames past the heard frame
     * (the engine renders an output latency ahead of what is heard; a negative lead is a late batch),
     * or nothing (null). Returns each frame's beam (the centre of its bright core) and drawn playhead
     * in device px of the trace, with the HUD's bar.
     */
    const byHand = async (o) => {
      const r = await page.evaluate(async (o) => {
        const { light } = await import('/src/ui/stage/visual.ts');
        const s = window.__raf;
        const g = window.__sc.geom();
        const ctx = document.querySelector('.sv-canvas').getContext('2d');
        const y = g.top + Math.floor(0.1 * 2 * g.unit);
        const amp = new Array(Math.ceil((o.heard0 + o.plan.length * o.dt * o.rate) / o.bin) + 64).fill(0.5);
        let seq = o.seq;
        let next = Math.floor((o.heard0 + (o.plan.find((p) => p !== null) ?? 0)) / o.bin) - 400;
        const send = (f) => window.__lf.native.emit({ seq: ++seq, reset: false, events: [], ...f });
        const out = [];
        const t0 = performance.now() + 1;
        s.manual = true;
        for (let k = 0; k < o.plan.length; k++) {
          const heard = o.heard0 + Math.round((k * o.dt * o.rate) / 1000);
          send({ anchor: { frame: heard, atMs: Date.now(), rate: 0, grid: o.grid } });
          if (o.plan[k] !== null) {
            const to = Math.floor((heard + o.plan[k]) / o.bin);
            if (to > next) {
              send({ scope: window.__sc.batch(0, amp, o.gain, next, to, false, false) });
              next = to;
            }
          }
          s.stage(t0 + k * o.dt);
          const row = ctx.getImageData(g.x0, y, g.tw, 1).data;
          let sum = 0;
          let n = 0;
          for (let x = 0; x < g.tw; x++) {
            if (Math.max(row[4 * x], row[4 * x + 1], row[4 * x + 2]) >= 150) {
              sum += x + 0.5;
              n++;
            }
          }
          out.push({ k, beam: n > 0 ? sum / n : null, n, drawn: light.phase * g.tw });
        }
        s.manual = false;
        if (o.kick) requestAnimationFrame(s.stage);
        const label = document.querySelector('.sv-bar')?.getAttribute('aria-label') ?? '';
        const [, bar, bars] = label.match(/Bar (\d+) of (\d+)/) ?? [];
        return { seq, frames: out, bar: Number(bar), bars: Number(bars), tw: g.tw };
      }, { dt: 1000 / 60, rate: RATE, bin: BIN, gain: LANE1_ONLY, kick: false, grid: 0, ...o, seq });
      seq = r.seq;
      return r;
    };
    /** Every frame of a `byHand` run: one beam, inside the HUD's bar, between the drawn playhead and
     * `ahead` frames past it on a sweep of `span` (within one column), and never a step back. Logs the run's worst and
     * asserts with its first three misses. */
    const steady = (what, r, ahead, span = LOOP) => {
      const tol = 4;
      const aheadPx = (ahead / span) * r.tw;
      const lo = ((r.bar - 1) / r.bars) * r.tw;
      const hi = (r.bar / r.bars) * r.tw;
      const worst = { back: 0, behind: 0, ahead: 0 };
      const miss = [];
      for (const [i, f] of r.frames.entries()) {
        if (f.beam === null || f.n > 6) {
          miss.push(`frame ${f.k}: ${f.n} bright px, not one beam`);
          continue;
        }
        if (f.beam < lo - tol || f.beam > hi + tol) miss.push(`frame ${f.k}: the beam at ${f.beam.toFixed(1)} px leaves the HUD's bar ${r.bar} of ${r.bars} ([${lo.toFixed(1)}, ${hi.toFixed(1)}] px)`);
        const off = f.beam - f.drawn;
        worst.behind = Math.min(worst.behind, off);
        worst.ahead = Math.max(worst.ahead, off);
        if (off < -tol || off > aheadPx + tol) miss.push(`frame ${f.k}: the beam at ${f.beam.toFixed(1)} px is ${off.toFixed(1)} px off the drawn playhead at ${f.drawn.toFixed(1)} px`);
        const prev = r.frames[i - 1]?.beam;
        if (prev != null) {
          let step = f.beam - prev;
          if (step < -r.tw / 2) step += r.tw; // across the wrap
          worst.back = Math.min(worst.back, step);
          if (step < -0.5) miss.push(`frame ${f.k}: the beam steps back ${(-step).toFixed(1)} px`);
        }
      }
      console.log(JSON.stringify({ beamRun: what, frames: r.frames.length, aheadPx: +aheadPx.toFixed(2), worst, misses: miss.length }));
      assert.deepEqual(miss.slice(0, 3), [], `${what}: every frame one beam inside the HUD's bar, on the drawn playhead within one column (${tol} px) and a fresh column's lead (${aheadPx.toFixed(1)} px), never a step back (${miss.length} frames miss)`);
    };

    // The look laid out afresh over a mirror whose newest column stands 9 px ahead of the playhead
    // (the view closed and opened again a whole number of loops later: the taps' ask is owed and not
    // yet answered). Those columns did not arrive while this look showed, so they are no live stream:
    // over its first frames, all inside IDLE_WAIT_MS, the beam stands on the drawn playhead.
    const AT = LOOP + 2.6 * BAR;
    const STALE = 6000; // 125 ms: 9 device px of the 8-bar sweep at 1280 wide, inside LEAD_COLUMNS' 200 ms
    await setOpen(false);
    await boot(page);
    await laterTake(true, 2.6 * BAR);
    await emit({ anchor: parkedAt(AT) });
    await setOpen(true);
    await settle(300);
    await byHand({ heard0: AT, rate: 0, plan: Array.from({ length: 4 }, () => STALE) });
    await setOpen(false);
    await page.evaluate(() => void (window.__raf.manual = true));
    await setOpen(true);
    const reopened = await byHand({ heard0: AT, rate: 0, plan: Array.from({ length: 8 }, () => null), kick: true });
    steady('the look opened again over a stopped stream', reopened, 0);

    // A trickle (a delivery every 300 ms, each up to 40 ms past the heard frame), and a late
    // resumption: a live stream, a second of nothing, then a batch of columns 400 ms old before the
    // stream resumes. A column takes the beam only while the clock calls it fresh, so the beam rides
    // the drawn playhead between deliveries and ignores the old batch: it never freezes on a column
    // the loop has passed, never jumps back to one, and never steps back.
    const LEAD = 0.04 * RATE;
    const TRICKLE = Math.round(2.05 * BAR);
    const TRICKLE_AT = LOOP + TRICKLE;
    await boot(page);
    await laterTake(true, TRICKLE, parkedAt);
    await settle(300);
    const trickle = await byHand({ heard0: TRICKLE_AT, plan: Array.from({ length: 84 }, (_, k) => (k % 18 === 0 ? LEAD : null)) });
    await boot(page);
    await laterTake(true, TRICKLE, parkedAt);
    await settle(300);
    const late = await byHand({
      heard0: TRICKLE_AT,
      plan: [...Array(20).fill(LEAD), ...Array(60).fill(null), -0.4 * RATE, ...Array(4).fill(null), ...Array(20).fill(LEAD)],
    });
    steady('a trickle of columns', trickle, LEAD);
    steady('a late batch, then the stream again', late, LEAD);

    // A late batch whole loops behind on a 1 s loop: the stream stopped, and long after it a batch
    // arrives whose newest column is one loop (then three) behind the playhead, 40 ms past it once
    // wrapped, which is just where a fresh column would stand. Its own device frame says it is old,
    // so from its arrival on the beam stays on the drawn playhead.
    const ONE_S = RATE;
    for (const loopsBehind of [1, 3]) {
      const at = 5 * ONE_S + Math.round(0.3 * ONE_S);
      await boot(page);
      await emit({ events: [transport(ONE_S, true, 120), laneEvent(0, playing(ONE_S)), ...empties(1, 2, 3, 4)], anchor: parkedAt(at), peaks: [wave(0, ONE_S)] });
      await settle(300);
      const quiet = Math.round((loopsBehind + 0.5) * 60);
      const r = await byHand({ heard0: at, plan: [...Array(10).fill(LEAD), ...Array(quiet).fill(null), LEAD - loopsBehind * ONE_S, ...Array(14).fill(null)] });
      steady(`a batch ${loopsBehind} loop${loopsBehind > 1 ? 's' : ''} behind on a 1 s loop`, { ...r, frames: r.frames.slice(10 + quiet) }, 0, ONE_S);
    }

    // A new sweep under a beam a fresh column carried 7 px ahead of a parked playhead, just past the
    // wrap: a multiply that doubles the loop, and a restart that re-anchors the grid at the playhead.
    // That x means another place in the new sweep, so with no fresh column the beam stands on the
    // drawn playhead at once rather than holding there until the playhead catches it up.
    const NEAR = 2 * LOOP + 1000;
    for (const [what, change, grid] of [
      ['a multiply that doubles the loop', { events: [transport(2 * LOOP, true, 120)] }, 0],
      ['a restart on a new grid', { anchor: { frame: NEAR, atMs: Date.now(), rate: 0, grid: NEAR } }, NEAR],
    ]) {
      await boot(page);
      await emit({ events: [transport(LOOP, true, 120), laneEvent(0, playing(LOOP)), ...empties(1, 2, 3, 4)], anchor: parkedAt(NEAR), peaks: [wave(0, LOOP)] });
      await settle(300);
      const before = await byHand({ heard0: NEAR, rate: 0, plan: Array(10).fill(3700) });
      const last = before.frames.at(-1);
      assert.ok(last.beam - last.drawn > 4, `control, ${what}: a fresh column carries the beam ahead of the playhead first (${(last.beam - last.drawn).toFixed(1)} px)`);
      await settle(600); // the column is no longer fresh (the frames by hand ran ahead of the clock)
      await emit(change);
      steady(`after ${what}`, await byHand({ heard0: NEAR, rate: 0, grid, plan: Array(5).fill(null) }), 0);
    }

    // Leave the look as the groups after this one expect it: no columns, and the trace faded out.
    await boot(page);
    await settle(900);
  });

  await group('count', async () => {
    // a synth in slot A: a take has something to hear, so the line has nothing to warn of
    await page.evaluate(() => window.__lf.selectSynth(0, 'lead'));
    await page.waitForFunction(() => window.__lf.chainRow()[0].units[0]?.state === 'seated');
    await setOpen(true);
    for (const v of VIEWS) {
      await showView(v.id);
      for (const left of [4, 3, 2, 1]) {
        await countIn(left);
        await page.waitForFunction((n) => document.querySelector('.sv-count').textContent === String(n), left);
        const h = await hud();
        assert.equal(h.msg, '', `${v.id}: the message line is empty under the numeral ${left} (${h.msg})`);
        assert.equal(h.dot, (4 - left) % 4, `${v.id}: the beat dot steps with the count`);
      }
      for (const [width, height] of viewports) {
        await page.setViewportSize({ width, height });
        await settle(150);
        // Under CPU load (probes side by side) a resize can take longer than the settle: re-read until it fits, up to 3 s.
        let l = await layout();
        for (const t = Date.now(); l.problems.length && Date.now() - t < 3000; ) {
          await settle(100);
          l = await layout();
        }
        const box = await page.evaluate(() => {
          const b = document.querySelector('.sv-count__n').getBoundingClientRect();
          return { w: b.width, h: b.height };
        });
        console.log(JSON.stringify({ view: v.id, vp: `${width}x${height}`, numeral: box, problems: l.problems }));
        assert.deepEqual(l.problems, [], `${v.id} ${width}x${height}: the numeral fits the window and overlaps nothing`);
        assert.ok(box.h >= 120, `${v.id} ${width}x${height}: the numeral is large (${Math.round(box.h)} px)`);
      }
      await page.setViewportSize({ width: 1280, height: 820 });
      // The take starts: the count is over.
      await firstTake(0.5);
      await page.waitForFunction(() => document.querySelector('.sv-count').textContent === '');
      await boot(page);
    }
    // An armed later take beside a playing lane waits for the downbeat: a message, never a numeral.
    await laterTake(false, 2 * BAR);
    await page.waitForFunction(() => document.querySelector('.sv-msg').textContent !== '');
    const h = await hud();
    console.log(JSON.stringify({ armedLater: { msg: h.msg, tone: h.tone, count: h.count } }));
    assert.equal(h.msg, '2 · WAITING FOR DOWNBEAT');
    assert.equal(h.tone, 'wait');
    assert.equal(h.count, '', 'an armed later take shows no numeral');
    // A later take armed on stopped loops is counted in by the engine: the numeral and no message, and
    // the loop held at its start (the downbeat restarts it), so once the beat's ripple is gone and the
    // stopped lane's light has fallen, nothing on the canvas moves.
    await boot(page);
    await emit({ events: [transport(LOOP, true, 120), laneEvent(0, stopped(LOOP)), ...empties(1, 2, 3, 4), { Selected: { frame: 0, lane: 1 } }], anchor: anchorAt(3 * BAR), peaks: [wave(0, LOOP)] });
    await emit({ events: [{ Beat: { frame: 3 * BAR, beatInBar: 1, countLeft: 3, clicked: true } }, laneEvent(1, lane('Recording', { armed: true }))] });
    await page.waitForFunction(() => document.querySelector('.sv-count').textContent === '3');
    // The line that was leaving (the wait above) takes 160 ms to empty: wait for it, then it must stay empty.
    await page.waitForFunction(() => document.querySelector('.sv-msg').textContent === '', undefined, { timeout: 2000 })
      .catch(() => assert.fail('a later take counted in from stopped loops shows the numeral, not a wait'));
    await settle(300);
    const counted = await hud();
    assert.equal(counted.msg, '', `no message returns under that numeral (${counted.msg})`);
    await showView(LANED.at(-1).id); // a picture look breathes at rest too
    await settle(600);
    const rest = await lightAtRest();
    const drift = await moved(250);
    console.log(JSON.stringify({ countedLater: { count: counted.count, msg: counted.msg, movedPx: drift, ...rest } }));
    assert.ok(drift < 20, `under that count the loop is held at its start (${drift} px moved in 250 ms)`);
    await boot(page);
    await page.evaluate(() => { const { host, chains } = window.__lf.native.chain; return host.remove(chains()[0].units[0].id); });
  });

  await group('cue', async () => {
    await setOpen(true);
    await loops(2, 'Playing');
    await pressSends('3', { SelectTrack: 2 }, 'digit 3 sends SelectTrack');
    await emit({ events: [{ Selected: { frame: 0, lane: 2 } }] });
    await pressSends('Enter', { Action: 'PlayStop' }, 'Enter inside the view sends the engine action');
    // The engine refuses PLAY/STOP on an EMPTY lane and names why (lf-engine actions.rs).
    await emit({ events: [{ Refused: { frame: 0, lane: 2, reason: 'Empty' } }] });
    await page.waitForFunction(() => document.querySelector('.sv-msg').textContent !== '');
    const h = await hud();
    console.log(JSON.stringify({ cue: h.msg, tone: h.tone }));
    assert.equal(h.msg, '3 · nothing to play, record first');
    assert.equal(h.tone, 'cue');
    assert.equal(await page.evaluate(() => getComputedStyle(document.querySelector('.sv-msg')).color), tokens.engaged, 'a refusal reads warm-white');
    await page.waitForFunction(() => document.querySelector('.sv-msg').textContent === '', undefined, { timeout: 4000 });
    // A pending stop speaks in the same line, in its own tone.
    await emit({ events: [laneEvent(0, lane('Playing', { length: LOOP, stopAt: LOOP }))] });
    await page.waitForFunction(() => document.querySelector('.sv-msg').textContent !== '');
    assert.deepEqual([(await hud()).msg, (await hud()).tone], ['1 · STOPPING AT LOOP END', 'stop']);
  });

  await group('cue-width', async () => {
    await page.setViewportSize({ width: 1000, height: 700 });
    await page.mouse.move(300, 300);
    await setOpen(true);
    await loops(2, 'Playing');
    await page.waitForFunction(() => document.querySelector('.sv-ctl').classList.contains('is-idle'), undefined, { timeout: 6000 })
      .catch(() => assert.fail('the buttons hide after 3 s without the pointer'));
    // Every reason the engine names (`src/platform/engine-wire.ts` REFUSALS) but ConfirmClear, which
    // arms CLEAR on its lane rather than cueing a line (`src/app/boot.ts`), on lane 5, each read whole
    // or cut off by the ellipsis while the buttons are hidden.
    const reasons = ['Stopping', 'PlayFirst', 'Reversed', 'OtherRecording', 'Empty', 'NoUndo', 'NoClear', 'Capturing', 'NoTrim',
      'NoMute', 'NoReverse', 'NoCopy', 'NoFreeLane', 'Fading', 'NoFade', 'FixedCapturing', 'FixedRetake', 'RetakeCapturing', 'AutoRecCapturing', 'AutoRecLocked', 'TunerCapturing'];
    const read = [];
    for (const reason of reasons) {
      const want = await page.evaluate((r) => import('/src/ui/looper/gates.ts').then((m) => `5 · ${m.refusalText(r)}`), reason);
      await emit({ events: [{ Refused: { frame: 0, lane: 4, reason } }] });
      await page.waitForFunction((w) => document.querySelector('.sv-msg').textContent === w, want, { timeout: 4000 })
        .catch(async () => assert.fail(`${reason}: the line reads ${JSON.stringify(await page.evaluate(() => document.querySelector('.sv-msg').textContent))}, not ${JSON.stringify(want)}`));
      read.push(await page.evaluate((r) => {
        const el = document.querySelector('.sv-msg');
        return { reason: r, chars: el.textContent.length, scroll: el.scrollWidth, client: el.clientWidth, fits: el.scrollWidth <= el.clientWidth };
      }, reason));
    }
    const longest = read.reduce((a, b) => (b.chars > a.chars ? b : a));
    await emit({ events: [{ Refused: { frame: 0, lane: 4, reason: longest.reason } }] });
    await page.screenshot({ path: `${outDir}/1000x700-${await view()}-cue-idle.png` });
    console.log(JSON.stringify({ cueWidth: read, cutOff: read.filter((x) => !x.fits).map((x) => x.reason) }));
    assert.equal(await page.evaluate(() => document.querySelector('.sv-ctl').classList.contains('is-idle')), true, 'the buttons stayed hidden');
    // The line may take the window less the HUD's padding, and no longer the buttons' room. Some
    // reasons are wider than even that at 1000x700 (logged as cutOff above): their wording is the owner's.
    const room = await page.evaluate(() => innerWidth - 2 * parseFloat(getComputedStyle(document.querySelector('.sv-msg')).bottom)); // bottom: var(--sv-pad)
    assert.ok(longest.client >= room - 1, `the longest reason's line spans the window less its padding (${longest.client} of ${room} px)`);
    const retake = read.find((x) => x.reason === 'RetakeCapturing');
    assert.ok(retake.fits, `RETAKE's refusal reads whole (${retake.scroll} > ${retake.client} px)`);
  });

  await group('bar', async () => {
    await setOpen(true);
    assert.equal((await hud()).bar, null, 'no loop: no bar read-out');
    await loops(2, 'Stopped');
    await settle(150);
    assert.match((await hud()).bar, /^1\s*\/\s*8$/, 'at rest the loop is cued at its start: bar 1');
    assert.equal((await hud()).dot, -1, 'at rest no beat dot is lit');
    await setOpen(false);
    // A loop at 240 BPM (one bar a second) on a clock anchored now, a `Beat` on the feed at each beat as
    // the engine sends them, sampled every 40 ms for a loop and a half: the read-out beside the loop
    // phase read in the same instant. Away from a bar line the reading is the phase's bar; at a bar line
    // it may still show the bar before (it moves on the beat, not per frame).
    const BEAT240 = RATE / 4;
    for (const bars of [2, 4]) {
      const master = bars * 4 * BEAT240;
      await emit({ events: [transport(master, true, 240), laneEvent(0, playing(master)), ...empties(1, 2, 3, 4)], anchor: anchorAt(0), peaks: [wave(0, master)] });
      await setOpen(true);
      const samples = await page.evaluate(async ({ bars, beat, seq0 }) => {
        const seen = [];
        const t0 = performance.now();
        window.__lf.native.emit({ seq: seq0, reset: false, events: [], anchor: { frame: 0, atMs: Date.now(), rate: 48000, grid: 0 } });
        let next = 0;
        let seq = seq0;
        const until = t0 + 300 + (bars + 1.5) * 1000;
        while (performance.now() < until) {
          const elapsed = performance.now() - t0;
          // The engine sends a beat as it renders it; the store shows it when it is heard.
          while (next * 250 <= elapsed) {
            window.__lf.native.emit({ seq: ++seq, reset: false, events: [{ Beat: { frame: next * beat, beatInBar: next % 4, countLeft: 0, clicked: false } }] });
            next++;
          }
          if (elapsed > 300) {
            seen.push({
              text: document.querySelector('.sv-bar').textContent,
              phase: window.__lf.looper.phaseValue(),
              dot: [...document.querySelectorAll('.sv-dot')].findIndex((d) => d.classList.contains('is-on')),
              beat: (next - 1) % 4,
            });
          }
          await new Promise((resolve) => setTimeout(resolve, 40));
        }
        return seen;
      }, { bars, beat: BEAT240, seq0: (seq += 1000) });
      await setOpen(false);
      const readings = samples.map(({ text, phase }) => {
        const m = /^(\d+)\s*\/\s*(\d+)$/.exec(text.trim());
        const at = phase * bars;
        return { bar: m ? Number(m[1]) : null, of: m ? Number(m[2]) : null, want: Math.floor(at) + 1, nearLine: at % 1 < 0.15 || at % 1 > 0.9 };
      });
      const sequence = readings.map((x) => x.bar).filter((b, i, all) => i === 0 || b !== all[i - 1]);
      console.log(JSON.stringify({ scene: `bar-${bars}`, samples: readings.length, sequence }));
      assert.ok(readings.every((x) => x.of === bars), `${bars}-bar loop: every reading is "N / ${bars}" (${[...new Set(samples.map((x) => x.text))].join(', ')})`);
      assert.deepEqual(readings.filter((x) => !x.nearLine && x.bar !== x.want), [], `${bars}-bar loop: away from a bar line the read-out shows the phase's bar`);
      assert.ok(sequence.every((b, i) => i === 0 || b === (sequence[i - 1] % bars) + 1), `${bars}-bar loop: it steps one bar at a time and wraps (${sequence.join(' ')})`);
      assert.ok(sequence.some((b, i) => i > 0 && b === 1 && sequence[i - 1] === bars), `${bars}-bar loop: it crossed the loop boundary ${bars} → 1 (${sequence.join(' ')})`);
      assert.deepEqual([...new Set(sequence)].sort((a, b) => a - b), Array.from({ length: bars }, (_, i) => i + 1), `${bars}-bar loop: every bar shows`);
      assert.ok(samples.filter((x) => x.dot === x.beat).length >= samples.length * 0.9, `${bars}-bar loop: the lit beat dot follows the scripted Beat`);
    }
  });

  await group('controls', async () => {
    await page.mouse.move(300, 300);
    await setOpen(true);
    const hidden = () => page.evaluate(() => {
      const ctl = document.querySelector('.sv-ctl');
      return ctl.classList.contains('is-idle') && getComputedStyle(ctl).pointerEvents === 'none';
    });
    assert.equal(await page.locator('.sv-ctl button').count(), 2, 'exactly two buttons');
    assert.equal(await page.locator('.sv button').count(), 2, 'and no other button in the view');
    assert.deepEqual(await page.locator('.sv-ctl button').evaluateAll((all) => all.map((b) => b.tabIndex)), [-1, -1], 'neither takes the transport keys');
    assert.equal(await hidden(), false, 'the buttons show as the view opens');
    // The hide is waited for, never slept past: a stalled machine may be late, but it must come, and
    // not before 3 s (checked at 1.8 s, with a second to spare for a stall).
    const hides = (what) => page.waitForFunction(() => {
      const ctl = document.querySelector('.sv-ctl');
      return ctl.classList.contains('is-idle') && getComputedStyle(ctl).pointerEvents === 'none';
    }, undefined, { timeout: 6000 }).catch(() => assert.fail(what));
    await settle(1800);
    assert.equal(await hidden(), false, 'still there after 1.8 s');
    await hides('hidden after 3 s without the pointer');
    await page.mouse.move(420, 360);
    assert.equal(await hidden(), false, 'a pointer move brings them back');
    await hides('hidden again');
    await page.keyboard.press('Shift');
    assert.equal(await hidden(), false, 'a key brings them back');
    await hides('hidden a third time');
    await page.keyboard.press('b');
    await expectOpen(false, 'B exits while the buttons are hidden');
  });

  for (const v of LANED) {
    await group(`pointer-${v.id}`, async () => {
      await setOpen(true);
      await showView(v.id);
      // Only lane 4 holds a loop: any play-green pixel is its form.
      await emit({ events: [transport(LOOP, true, 120), ...empties(0, 1, 2, 4), laneEvent(3, playing(LOOP))], anchor: anchorAt(BAR), peaks: [wave(3, LOOP, 1)] });
      await settle(400);
      const at = await page.evaluate(async () => {
        await new Promise((r) => requestAnimationFrame(r));
        const c = document.querySelector('.sv-canvas');
        const scale = c.width / c.clientWidth;
        const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
        // The leftmost play-green pixel in the middle band of the canvas's height.
        for (let x = 0; x < c.width; x++) {
          for (let y = Math.round(c.height * 0.3); y < c.height * 0.8; y++) {
            const p = 4 * (y * c.width + x);
            if (d[p + 1] > 80 && d[p + 1] - d[p] > 40 && d[p + 1] - d[p + 2] > 15) return { x: x / scale, y: y / scale };
          }
        }
        return null;
      });
      assert.ok(at, `${v.id}: lane 4's form is on the canvas`);
      await clearSent();
      await page.mouse.click(at.x + 1, at.y);
      assert.deepEqual(await sentAtLeast(1), [{ SelectTrack: 3 }], `${v.id}: a pointer press on lane 4's form sends SelectTrack 3`);
      if (v.id === 'orbit' || v.id === 'ember') {
        const centre = await page.evaluate(() => {
          const sv = document.querySelector('.sv').style;
          return { x: parseFloat(sv.getPropertyValue('--sv-count-x')), y: parseFloat(sv.getPropertyValue('--sv-count-y')) };
        });
        await clearSent();
        await page.mouse.click(centre.x, centre.y);
        await settle(150);
        assert.deepEqual(await sent(), [], `${v.id}: a press in the centre hole sends nothing`);
      } else {
        // The panel card starts at the HUD's side inset (12 CSS px or more): its gutter is no lane.
        await clearSent();
        await page.mouse.click(4, at.y);
        await settle(150);
        assert.deepEqual(await sent(), [], `${v.id}: a press beside the panel card, at lane 4's height, sends nothing`);
      }
      console.log(JSON.stringify({ view: v.id, pressedAt: at }));
    });
  }

  await group('in-meter', async () => {
    await setOpen(true);
    await showView('strata');
    /** The canvas's meter-green and meter-red pixels (the census's play and rec families), and how far
     * right either reaches, in CSS px; all lanes are empty, so nothing else draws in those colours. */
    const meterRead = () => page.evaluate(async () => {
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
      const c = document.querySelector('.sv-canvas');
      const scale = c.width / c.clientWidth;
      const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
      const out = { green: 0, amber: 0, red: 0, right: 0 };
      for (let p = 0; p < d.length; p += 4) {
        const r = d[p], g = d[p + 1], b = d[p + 2];
        if (Math.max(r, g, b) < 40) continue;
        const green = g > 80 && g - r > 40 && g - b > 15;
        const red = r > 140 && g < 90 && r - g > 70;
        const amber = r > 150 && g >= 90 && r - b > 80;
        if (green) out.green++;
        if (red) out.red++;
        if (amber) out.amber++;
        if (green || red || amber) out.right = Math.max(out.right, (p / 4) % c.width);
      }
      return { ...out, right: Math.round(out.right / scale) };
    });
    const silent = await meterRead();
    await emit({ meter: { peak: [0.32, 0], clip: [false, false] } });
    await settle(150);
    const playing = await meterRead();
    // -30 and -6 dBFS (linear peaks) on the -60..0 scale: the louder input lights more segments.
    await emit({ meter: { peak: [0.0316, 0], clip: [false, false] } });
    await settle(150);
    const quiet = await meterRead();
    await emit({ meter: { peak: [0.5, 0], clip: [false, false] } });
    await settle(150);
    const loud = await meterRead();
    // Every segment lit (the ladder's full area): the top of the scale, in the colours of its zones.
    await emit({ meter: { peak: [0.99, 0], clip: [false, false] } });
    await settle(150);
    const full = await meterRead();
    await emit({ meter: { peak: [1, 0], clip: [true, false] } });
    await settle(150);
    const clipping = await meterRead();
    await emit({ meter: { peak: [0, 0], clip: [false, false] } });
    await settle(900);
    const after = await meterRead();
    console.log(JSON.stringify({ silent, playing, quiet, loud, full, clipping, after }));
    assert.ok(silent.green === 0 && silent.red === 0, `a silent input lights no segment (${silent.green} green, ${silent.red} red px)`);
    assert.ok(playing.green > 60 && playing.red === 0, `a played input lights IN's ladder green (${playing.green} green, ${playing.red} red px)`);
    assert.ok(playing.right < 110, `IN's ladder sits in the head column (its light reaches x ${playing.right} CSS px)`);
    assert.ok(clipping.red > playing.green && clipping.green === 0, `a clip lights every segment red (${clipping.red} red, ${clipping.green} green px)`);
    const lit = (m) => m.green + m.amber + m.red;
    assert.ok(lit(quiet) > 0 && lit(loud) >= lit(quiet) + 28, `a louder input lights at least two more segments (14 px each) (-30 dBFS ${lit(quiet)} px, -6 dBFS ${lit(loud)} px)`);
    assert.ok(lit(playing) < lit(loud) && lit(full) > lit(loud), `the ladder rises with the level (-10 dBFS ${lit(playing)} px, -6 ${lit(loud)}, 0 ${lit(full)})`);
    assert.ok(clipping.red >= lit(full) * 0.97 && clipping.green === 0, `a clip lights every segment red, the whole ladder (${clipping.red} red px against ${lit(full)} lit at full scale)`);
    assert.ok(after.green === 0 && after.red === 0, `the ladder falls dark once the input is silent (${after.green} green, ${after.red} red px)`);
  });

  // Still on `VIEWS[0]` alone, and that is a measured hole, not a preference: the other two looks'
  // reduced-motion behaviour is checked by nobody, and the CONTROL below (the drawing MUST move while
  // motion is allowed) changes meaning whenever the look order moves. Running it per look, as `pixels`
  // and `budget` do, costs about 8 s and cannot be done on THIS scene: measured 2026-10-09, a beat in
  // a first take's count-in moves scope 2408 px and orbit 1580, and strata 0 — strata draws no beat
  // ripple at rest, so its control would be vacuous and `still < 20` would pass however strata read
  // the preference. Per look needs a scene that moves all three AND still holds still under the
  // preference, which the count-in is the only scene the group has: a playing loop's playhead moves
  // under reduced motion too. That scene is the open question, not the loop over VIEWS.
  await group('reduced', async () => {
    await setOpen(true);
    await showView(VIEWS[0].id);
    const acrossBeat = async () => {
      await countIn(3);
      await settle(700);
      // The beat lands 40 ms into a 320 ms window (a ripple lives 450 ms): a late emit still falls inside.
      const [, n] = await Promise.all([settle(40).then(() => countIn(2)), moved(320)]);
      return n;
    };
    const control = await acrossBeat();
    await boot(page);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await settle(200);
    const still = await acrossBeat();
    await firstTake(1);
    await settle(150);
    const rec = (await chips())[0];
    console.log(JSON.stringify({ look: VIEWS[0].id, movedAcrossBeat: { control, reduced: still }, recChipAnimation: rec.animation }));
    assert.ok(control > 300, `control: a beat moves the drawing (${control} px)`);
    assert.ok(still < 20, `reduced motion: the drawing holds still across a beat (${still} px)`);
    assert.equal(rec.animation, 'none', 'reduced motion: the recording chip does not pulse');
  });

  // A shader that does not build shows ORBIT, and a console line alone says so.
  const stageLines = [];
  page.on('console', (m) => void (m.text().startsWith('[stage]') && stageLines.push(m.text())));
  for (const v of PICTURES) {
    await group(`picture-${v.id}`, async () => {
      await setOpen(true);
      await showView(v.id);
      await loops(5, 'Playing');
      await page.waitForFunction(() => {
        const c = document.querySelector('.sv-canvas');
        const d = c.getContext('2d').getImageData(0, c.height * 0.2, c.width, c.height * 0.6).data;
        let form = 0;
        for (let p = 0; p < d.length; p += 4) if (Math.max(d[p], d[p + 1], d[p + 2]) > 60) form++;
        return form > 500;
      }, undefined, { timeout: 20000 });
      assert.deepEqual(stageLines, [], `${v.id}: its own picture, not the one shown without WebGL2`);
      await clearSent();
      await page.mouse.click(640, 410);
      assert.deepEqual(await sent(), [], `${v.id}: a press on the picture selects no lane`);
    });
  }
  await group('picture-parts', async () => {
    await setOpen(true);
    await showView(PICTURES[0].id);
    await loops(3, 'Playing');
    // Lanes 1 and 2 sound for a second at a time, and lane 2's columns stay loud once it is muted: the look itself lets it go.
    const parts = (lane2) => page.evaluate(async ([seq, lane2]) => {
      const { voice } = await import('/src/ui/stage/stage-sound.ts');
      for (let k = 0; k < 60; k++) {
        const from = (seq + k) * 4;
        window.__lf.native.emit({ seq: seq + k + 1, reset: false, events: [], scope: window.__sc.batch(0, new Array(from + 4).fill(0.5), { 0: 1, 1: lane2 }, from, from + 4, false, false) });
        await new Promise((r) => setTimeout(r, 16));
      }
      return [...voice.level].map((v) => Math.round(v * 100) / 100);
    }, [seq, lane2]).finally(() => void (seq += 60));
    const both = await parts(1);
    await page.evaluate(() => window.__lf.looper.setMute(1, true));
    const one = await parts(1);
    console.log(JSON.stringify({ both, lane2Muted: one }));
    assert.ok(both[0] > 0.8 && both[1] > 0.8 && both[2] < 0.05 && both[5] < 0.05, `lanes 1 and 2 have a voice; silent lane 3 and the input have none (${both})`);
    assert.ok(one[0] > 0.8 && one[1] < 0.05, `muting lane 2 stills its voice and no other (${one})`);
  });

  for (const v of VIEWS) {
    await group(`legibility-${v.id}`, async () => {
      await setOpen(true);
      await showView(v.id);
      await rich(3 * BAR);
      // The longest standing message: lane 5 armed for the next boundary.
      await emit({ events: [laneEvent(4, lane('Recording', { armed: true }))] });
      for (const [width, height] of legible) {
        await page.setViewportSize({ width, height });
        await page.mouse.move(width / 2, height / 2);
        await settle(200);
        const l = await layout();
        console.log(JSON.stringify({ view: v.id, vp: `${width}x${height}`, ...l }));
        assert.deepEqual(l.problems, [], `${v.id} ${width}x${height}: nothing overlaps or leaves the window`);
        assert.ok(l.capPx >= 14, `${v.id} ${width}x${height}: a chip number's cap height is at least 14 px (${l.capPx})`);
        assert.ok(l.boxes.msg, 'the message line shows the wait');
      }
    });
  }

  // The heap bar counts objects and leaves boxed numbers out. V8 boxes a number that crosses a call it did not
  // inline, and what it inlines (`phaseValue`, `levelValue`, engine-store.ts) changes from run to run and holds
  // for the rest of it: one source read 11 to 96 bytes a frame of them. The sampling profiler reports a boxed
  // number (12 bytes) as BOXED bytes at this interval. A sample over the bar is taken again (something that
  // allocates once lands in one of them), and only three over it in a row are red.
  const BOXED = 72;
  for (const v of VIEWS) {
    await group(`budget-${v.id}`, async () => {
      await page.setViewportSize({ width: 1920, height: 1080 });
      await setOpen(true);
      await showView(v.id);
      await loops(5, 'Playing');
      await emit({ meter: { peak: [0.3, 0], clip: [false, false] } });
      await page.mouse.move(900, 500);
      await settle(3200); // the two buttons gone
      // The JIT's warm-up: the frame run by hand until its code is optimised (unoptimised code boxes
      // every fractional intermediate, which says nothing about the steady state). A FIXED count
      // measured the tier instead of the code: 6000 iterations optimised strata and scope but not
      // orbit, whose draw is the largest, and an unoptimised orbit reported ~1 kB a frame of boxed
      // doubles against a 32-byte bar, red on CI and on the dev box while the same source read clean
      // (2026-10-09). So run bursts until the hand-run frame stops getting faster, which is what
      // "optimised" looks like from here, and cap the wait. A look that never settles fails the bar
      // below, as it should.
      const warm = await page.evaluate(() => {
        const s = window.__raf;
        s.manual = true;
        const until = performance.now() + 20000;
        // One burst is bounded in BOTH frames and wall time, so a slow look cannot run past the
        // deadline inside a burst the loop only checks between them.
        const burst = () => {
          const t0 = performance.now();
          let k = 0;
          for (; k < 4000 && performance.now() - t0 < 2000; k++) s.stage(performance.now());
          return (performance.now() - t0) / Math.max(1, k);
        };
        // TWO consecutive bursts without a real improvement, not one: a single flat burst is as likely
        // to be timing noise before the tier changes as it is to be the tier having changed.
        let best = Infinity;
        let flat = 0;
        let passes = 0;
        while (passes < 16 && performance.now() < until) {
          const ms = burst();
          passes++;
          if (ms < best * 0.85) flat = 0;
          else flat++;
          if (ms < best) best = ms;
          if (flat >= 2) break;
        }
        s.manual = false;
        return { passes, bestMs: +best.toFixed(4), settled: flat >= 2 };
      });
      await settle(400);
      const cdp = await page.context().newCDPSession(page);
      await cdp.send('HeapProfiler.enable');
      // A sample over the bar is taken again (above).
      let stats;
      let by;
      const samples = [];
      do {
        await cdp.send('HeapProfiler.startSampling', { samplingInterval: 64, includeObjectsCollectedByMajorGC: true, includeObjectsCollectedByMinorGC: true });
        stats = await page.evaluate(async () => {
          const s = window.__raf;
          for (const k of ['stageFrame', 'frame']) Object.assign(s[k], { n: 0, ms: 0, max: 0 });
          s.on = true;
          const until = performance.now() + 20000; // a dead loop fails below instead of hanging here
          while (s.stageFrame.n < 240 && performance.now() < until) await new Promise((r) => setTimeout(r, 50));
          s.on = false;
          const c = document.querySelector('.sv-canvas');
          return { stage: { ...s.stageFrame }, lanes: { ...s.frame }, canvas: [c.width, c.height], hiddenLaneWidth: document.querySelector('.lp-lane canvas').clientWidth };
        });
        const { profile } = await cdp.send('HeapProfiler.stopSampling');
        // Everything allocated under the stage's frame, by the function the profiler names for it. The
        // probe's own trampoline (its performance.now()) has no url and is left out.
        const names = new Map();
        const walk = (node, inside) => {
          const here = inside || node.callFrame.functionName === 'stageFrame';
          if (here && node.callFrame.url !== '') names.set(node.id, `${node.callFrame.functionName || '(anonymous)'}@${node.callFrame.url.split('/').pop().split('?')[0]}`);
          for (const child of node.children) walk(child, here);
        };
        walk(profile.head, false);
        by = { objects: {}, boxed: {} };
        let bytes = 0;
        for (const { nodeId, size } of profile.samples) {
          const name = names.get(nodeId);
          if (!name) continue;
          const kind = size === BOXED ? by.boxed : by.objects;
          kind[name] = (kind[name] ?? 0) + size;
          if (size !== BOXED) bytes += size;
        }
        samples.push(+(bytes / stats.stage.n).toFixed(1));
      } while (stats.stage.n >= 240 && samples.at(-1) >= 8 && samples.length < 3);
      await cdp.detach();
      const mean = stats.stage.ms / stats.stage.n;
      console.log(JSON.stringify({ view: v.id, warm, frames: stats.stage.n, meanMs: +mean.toFixed(3), maxMs: +stats.stage.max.toFixed(2), canvas: stats.canvas,
        frameIntervalMs: +((stats.stage.last - stats.stage.first) / (stats.stage.n - 1)).toFixed(2),
        objectBytesPerFrame: samples, allocatedBy: by,
        hiddenLooperLanes: { meanMs: +(stats.lanes.ms / Math.max(1, stats.lanes.n)).toFixed(3), clientWidth: stats.hiddenLaneWidth } }));
      // Without this the warm-up can run out of bursts or clock having never settled, and the heap bar
      // below would then be read off a frame still climbing down the tiers, which is the exact failure
      // the fixed warm-up had: it went red on code with no allocation site in it.
      assert.ok(warm.settled, `${v.id}: the frame's cost settled before the heap window was sampled (${warm.passes} warm-up bursts, best ${warm.bestMs} ms)`);
      assert.ok(stats.stage.n >= 240, `${v.id}: the stage frame ran 240 times within 20 s (${stats.stage.n})`);
      assert.ok(mean < 6, `${v.id}: mean frame script time under 6 ms (${mean.toFixed(3)} ms)`);
      assert.ok(samples.at(-1) < 8, `${v.id}: the frame allocates no object in the steady state (${samples.join(', ')} bytes a frame: ${JSON.stringify(by.objects)})`);

      // A take in flight: lane 5 records beside four playing lanes and a peak bin arrives every frame, so
      // its form changes every frame and the cached drawing is rebuilt each time (in playback it never
      // is). The same time bar. The rebuild is not held to the heap bar: that one is steady playback's.
      await emit({
        events: [transport(LOOP, true, 120), ...[0, 1, 2, 3].map((i) => laneEvent(i, playing(LOOP))), laneEvent(4, lane('Recording'), LOOP), beatAt(BAR)],
        anchor: anchorAt(LOOP + BAR),
        peaks: [...[0, 1, 2, 3].map((i) => wave(i, LOOP)), wave(4, 0, 3, Math.floor(BAR / PEAK_FRAMES))],
      });
      await settle(300);
      const rec = await page.evaluate(async ({ start, seq0 }) => {
        const s = window.__raf;
        Object.assign(s.stageFrame, { n: 0, ms: 0, max: 0 });
        s.on = true;
        let bins = start;
        let seq = seq0;
        const until = performance.now() + 20000;
        while (s.stageFrame.n < 240 && performance.now() < until) {
          await new Promise((r) => requestAnimationFrame(r));
          window.__lf.native.emit({ seq: ++seq, reset: false, events: [], peaks: [{ lane: 4, start: bins, count: bins + 1, min: [-0.3 - 0.2 * Math.sin(bins / 3)], max: [0.35 + 0.25 * Math.sin(bins / 5)] }] });
          bins++;
        }
        s.on = false;
        return { n: s.stageFrame.n, ms: s.stageFrame.ms, max: s.stageFrame.max, seq, binsAdded: bins - start };
      }, { start: Math.floor(BAR / PEAK_FRAMES), seq0: seq });
      seq = rec.seq;
      const recMean = rec.ms / Math.max(1, rec.n);
      console.log(JSON.stringify({ view: v.id, recording: { frames: rec.n, meanMs: +recMean.toFixed(3), maxMs: +rec.max.toFixed(2), binsAdded: rec.binsAdded } }));
      assert.ok(rec.n >= 240, `${v.id}: the stage frame ran 240 times while a lane records (${rec.n})`);
      assert.ok(rec.binsAdded >= 200, `${v.id}: the recording lane's peaks changed on those frames (${rec.binsAdded} bins)`);
      assert.ok(recMean < 6, `${v.id}: mean frame script time under 6 ms while a lane records (${recMean.toFixed(3)} ms)`);
      // Closing the stage stops its loop: no frame of it runs afterwards.
      await setOpen(false);
      const after = await page.evaluate(async () => {
        const before = window.__raf.stageFrame.seen;
        await new Promise((r) => setTimeout(r, 400));
        return window.__raf.stageFrame.seen - before;
      });
      assert.equal(after, 0, `${v.id}: no stage frame runs after the view closes (${after})`);
    });
  }

  await group('long-take', async () => {
    // A free take 1.4 loops in is drawn over two loops (its span), so its head sits at about 0.7 of the
    // ring, where its contour ends, not on the loop's playhead (0.4). Along a ray through the head the
    // red runs the band's whole thickness; the contour alone is under half of it there.
    await page.setViewportSize({ width: 1920, height: 1080 });
    await setOpen(true);
    await showView('orbit');
    const at = 1.4 * LOOP;
    await emit({ events: [transport(LOOP, true, 120), laneEvent(0, playing(LOOP)), ...empties(1, 2, 3, 4), { Selected: { frame: 0, lane: 0 } }, beatAt(BAR)], anchor: anchorAt(BAR), peaks: [wave(0, LOOP)] });
    await emit({ events: [laneEvent(1, lane('Recording'), LOOP)], anchor: anchorAt(LOOP + at), peaks: [wave(1, 0, 3, Math.floor(at / PEAK_FRAMES))] });
    await settle(450);
    const red = await page.evaluate(async () => {
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
      const sv = document.querySelector('.sv');
      const c = document.querySelector('.sv-canvas');
      const scale = c.width / c.clientWidth;
      const cx = parseFloat(sv.style.getPropertyValue('--sv-count-x')) * scale;
      const cy = parseFloat(sv.style.getPropertyValue('--sv-count-y')) * scale;
      const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
      /** Rec-red pixels along the ray at `turn` of the ring (0 = twelve o'clock, clockwise). */
      const along = (turn) => {
        const dx = Math.sin(2 * Math.PI * turn);
        const dy = -Math.cos(2 * Math.PI * turn);
        let n = 0;
        for (let r = 0; r < c.height / 2; r++) {
          const x = Math.round(cx + dx * r);
          const y = Math.round(cy + dy * r);
          if (x < 0 || y < 0 || x >= c.width || y >= c.height) break;
          const p = 4 * (y * c.width + x);
          if (d[p] > 140 && d[p + 1] < 90 && d[p] - d[p + 1] > 70) n++;
        }
        return n;
      };
      let head = 0;
      let headAt = 0;
      for (let t = 0.69; t <= 0.76; t += 0.001) {
        const n = along(t);
        if (n > head) [head, headAt] = [n, t];
      }
      return { head, headAt: +headAt.toFixed(3), contour: along(0.6), atLoopPhase: along(0.42) };
    });
    console.log(JSON.stringify({ longTake: red }));
    assert.ok(red.head >= 36, `orbit: a take longer than the loop has its head where its contour ends (longest red run ${red.head} px at ${red.headAt} of the ring)`);
    assert.ok(red.contour > 0 && red.contour < red.head, `orbit: the contour reaches past the loop's playhead (${red.contour} px at 0.6 of the ring)`);
    vp = '1920x1080';
    await shoot('long-take');
  });

  // HORIZON beyond its colours: what the road shows follows the looper on the very next frame, a lost GL
  // context and a failed shader build leave the pads true, the close wave, a take's span, an overdub's
  // wake and reduced motion. The frame is run by hand and read where it goes to the GPU (`glSpy`), on
  // both tiers: software GL as it is, and the GPU's full picture with the timing that tells them apart held still.
  const tier = async (full, failShaders = false) => {
    const { page: p } = await open({ viewport: { width: 1280, height: 820 }, init: async (q) => {
      await q.addInitScript(glSpy, { full, failShaders });
      await init(q);
    } });
    await boot(p);
    await p.keyboard.press('b');
    await p.waitForSelector('.sv-canvas');
    for (let k = 0; k < VIEWS.length && (await p.evaluate(() => document.querySelector('.sv').dataset.view)) !== 'horizon'; k++) await p.keyboard.press('v');
    await settle(1500); // the tier is judged over the first frames
    await p.evaluate(() => { window.__raf.manual = true; });
    await settle(400);
    const step = (n = 1) => p.evaluate((k) => window.__glSpy.step(k), n);
    return { p, step, emit: (f) => emitOn(p, f), close: () => p.close() };
  };
  /** Reduced motion on, and told to the page: the stage listens for the change, which a busy machine brings late.
   * This listener is the younger, so the stage has heard it when this one has. */
  const reduceMotion = async (p) => {
    await p.evaluate(() => {
      const m = (window.__reduced = matchMedia('(prefers-reduced-motion: reduce)'));
      window.__reducedSeen = m.matches ? null : new Promise((r) => m.addEventListener('change', r, { once: true }));
    });
    await p.emulateMedia({ reducedMotion: 'reduce' });
    await p.evaluate(async () => { await window.__reducedSeen; });
  };
  /** The lanes of `infos`, each with a loop's peaks, the clock parked or running `at` frames in. */
  const scene = (t, infos, at, { running = false, events = [], peaks = true } = {}) => t.emit({
    events: [transport(LOOP, true, 120), ...infos.map((x, i) => laneEvent(i, x)), ...events],
    anchor: (running ? anchorAt : parkedAt)(at),
    ...(peaks ? { peaks: infos.flatMap((x, i) => (x.state === 'Empty' ? [] : [wave(i, LOOP, i % 4)])) } : {}),
  });
  const E = lane('Empty');
  const P = playing(LOOP);

  await group('horizon-pace', async () => {
    // The software tier's pace is for motion only.
    const soft = await tier(false);
    const size = await soft.p.evaluate(() => Math.max(window.__glSpy.ctx.canvas.width, window.__glSpy.ctx.canvas.height));
    assert.ok(size <= 480, `control: the software tier is on (the picture's long side is ${size} px)`);
    await scene(soft, [P, P, E, E, E], BAR);
    await soft.step(8);
    const pace = await soft.step(32);
    assert.equal(pace.made, 4, `control: in plain playback a picture stands 8 frames (${pace.made} pictures in 32 frames)`);
    /** Change something mid-pace and run one frame: did the road draw again, and what does it hold? */
    const next = async (what, change, holds) => {
      for (let k = 0; k < 8 && (await soft.step(1)).made === 0; k++); // a picture was just made
      await soft.step(2);
      await change();
      await settle(40);
      const r = await soft.step(1);
      console.log(JSON.stringify({ nextFrame: what, made: r.made }));
      assert.equal(r.made, 1, `${what}: the road draws again on the next frame`);
      assert.ok(holds(r.last), `${what}: the new picture shows it (${JSON.stringify(r.last)})`);
      return r.last;
    };
    const tintOf = (pic, i) => pic.tint.slice(4 * i, 4 * i + 4).map((x) => Math.round(x * 100) / 100);
    const selects = (u, i) => u.frames.length === 3 && u.frames.every((f) => f[1] === i);
    const edges = (t) => t.p.evaluate(() => window.__glSpy.edges());
    assert.deepEqual(await edges(soft), [0, 1], "control: lane 1's two road edges are the bright ones");
    await next('selection', () => soft.emit({ events: [{ Selected: { frame: 0, lane: 3 } }] }), (u) => selects(u, 3));
    assert.deepEqual(await edges(soft), [3, 4], "selection: the road's bright edges are lane 4's on that frame");
    const unmuted = tintOf((await soft.step(8)).last, 1);
    await next('mute', () => soft.p.evaluate(() => window.__lf.looper.setMute(1, true)), (u) => String(tintOf(u, 1)) !== String(unmuted));
    await soft.p.evaluate(() => window.__lf.looper.setMute(1, false));
    await next('stop', () => soft.emit({ events: [laneEvent(1, stopped(LOOP))] }), (u) => String(tintOf(u, 1)) !== String(unmuted));
    await next('play again', () => soft.emit({ events: [laneEvent(1, P)] }), (u) => String(tintOf(u, 1)) === String(unmuted));
    await next('fade', () => soft.emit({ events: [laneEvent(1, lane('Playing', { length: LOOP, fading: true, stopAt: 2 * LOOP }))] }), (u) => tintOf(u, 1)[3] < unmuted[3]);
    await next('arm', () => soft.emit({ events: [laneEvent(2, lane('Recording', { armed: true }))] }), (u) => u.state[4 * 2 + 2] > 0);
    await next('take starts', () => soft.emit({ events: [laneEvent(2, lane('Recording'), LOOP)], anchor: parkedAt(LOOP + BAR), peaks: [wave(2, 0, 3, Math.floor(BAR / PEAK_FRAMES))] }), (u) => u.state[4 * 2 + 1] > 0 && u.state[4 * 2] > 0);
    // A take's own peaks, arriving every frame, are motion: the pace holds through them.
    for (let k = 0; k < 8 && (await soft.step(1)).made === 0; k++);
    let streamed = 0;
    for (let k = 1; k <= 16; k++) {
      const bins = Math.floor(BAR / PEAK_FRAMES);
      await soft.emit({ peaks: [{ lane: 2, start: bins + k - 1, count: bins + k, min: [-0.4], max: [0.4] }] });
      streamed += (await soft.step(1)).made;
    }
    assert.equal(streamed, 2, `a take's streaming peaks keep the pace (${streamed} pictures in 16 frames)`);
    await next('a RETAKE pass begins', () => soft.emit({ events: [laneEvent(2, lane('Recording', { retakePass: 2 }), 2 * LOOP)], anchor: parkedAt(2 * LOOP + 1024) }), (u) => u.state[4 * 2] < 0.01);
    await next('take closes', () => soft.emit({ events: [laneEvent(2, P, 3 * LOOP)], anchor: parkedAt(3 * LOOP), peaks: [wave(2, LOOP, 3)] }), (u) => u.state[4 * 2 + 1] === 0);
    await next('cleared', () => soft.emit({ events: [laneEvent(2, E)] }), (u) => tintOf(u, 2)[3] === 0.25);
    await next('a refused press', () => soft.emit({ events: [{ Refused: { frame: 0, lane: 4, reason: 'Empty' } }] }), (u) => u.state[4 * 4 + 3] > 0);
    await next('reduced motion', () => reduceMotion(soft.p), (u) => u.wake[3] === 0);
    await soft.close();
  });

  await group('horizon-context', async () => {
    // A lost context, its restore, and a build that fails.
    const soft = await tier(false);
    const full = await tier(true);
    const fullSize = await full.p.evaluate(() => Math.max(window.__glSpy.ctx.canvas.width, window.__glSpy.ctx.canvas.height));
    assert.equal(fullSize, 1280, 'control: the full tier is on');
    for (const [name, t] of [['software', soft], ['full', full]]) {
      await scene(t, [P, P, P, P, E], BAR, { events: [{ Selected: { frame: 0, lane: 0 } }] });
      await t.step(9);
      const before = await t.p.evaluate(() => window.__glSpy.road());
      // The frames before the browser's event, and after it.
      const raw = await t.p.evaluate(() => { window.__glSpy.lose(); window.__glSpy.step(1); return window.__glSpy.road(); });
      await settle(100);
      await t.step(2);
      const lost = await t.p.evaluate(() => window.__glSpy.road());
      await t.emit({ events: [{ Selected: { frame: 0, lane: 3 } }, laneEvent(1, stopped(LOOP))] });
      await t.step(1);
      const after = await t.p.evaluate(() => window.__glSpy.road());
      await t.p.evaluate(() => window.__glSpy.restore());
      await settle(400);
      await t.step(2);
      const back = await t.p.evaluate(() => window.__glSpy.road());
      const held = (await t.step(8)).last;
      console.log(JSON.stringify({ context: name, before, raw, lost, after, back }));
      assert.ok(before.other > 5000, `${name} control: the road is drawn (${before.other} px unlike the ground)`);
      for (const [when, r] of [['before the event', raw], ['after it', lost], ['after a state change', after]]) {
        assert.equal(r.other, 0, `${name}, context lost, ${when}: the road shows the plain ground, no stale or blank picture (${r.other} px unlike it)`);
        assert.ok(r.pads > 1000, `${name}, context lost, ${when}: the lane pads are drawn (${r.pads} px)`);
      }
      assert.ok(after.warmX > lost.warmX + 80, `${name}, context lost: the pads follow the selection (${lost.warmX} to ${after.warmX} px)`);
      assert.ok(back.other > 5000, `${name}: the road is back after the restore (${back.other} px)`);
      assert.ok(held.frames.every((f) => f[1] === 3), `${name}: every pass of the restored road takes the selection made meanwhile (${held.frames.map((f) => f[1])})`);
      assert.deepEqual(await t.p.evaluate(() => window.__glSpy.edges()), [3, 4], `${name}: the restored road's bright edges are that lane's`);
      await t.emit({ events: [laneEvent(1, P)] });
    }
    // The restore's shaders do not build: the fallback stays, and nothing is left behind.
    await full.p.evaluate(() => window.__glSpy.lose());
    await settle(100);
    await full.p.evaluate(() => { window.__glSpy.failShaders = true; window.__glSpy.live.clear(); window.__glSpy.restore(); });
    await settle(400);
    await full.step(2);
    const rebuilt = await full.p.evaluate(() => ({ ...window.__glSpy.road(), live: [...window.__glSpy.live.values()] }));
    console.log(JSON.stringify({ restoreFails: rebuilt }));
    assert.equal(rebuilt.other, 0, 'a restore whose shaders fail leaves the fallback');
    assert.ok(rebuilt.pads > 1000, 'a restore whose shaders fail leaves the pads drawn');
    assert.deepEqual(rebuilt.live, [], 'a restore whose shaders fail leaves no GL object behind');
    await full.close();
    const failed = await tier(true, true);
    await scene(failed, [P, P, P, P, E], BAR);
    await failed.step(2);
    const first = await failed.p.evaluate(() => ({ ...window.__glSpy.road(), live: [...window.__glSpy.live.values()], lost: window.__glSpy.ctx.isContextLost(), width: window.__glSpy.ctx.canvas.width }));
    console.log(JSON.stringify({ firstBuildFails: first }));
    assert.deepEqual([first.other, first.live, first.lost, first.width], [0, [], true, 0], 'a first build that fails leaves the fallback, no GL object, and hands its context back');
    assert.ok(first.pads > 1000, 'a first build that fails leaves the pads drawn');
    await failed.close();
    await soft.close();
  });

  await group('horizon-close', async () => {
    const soft = await tier(false);
    // Check the close wave when a take ends playing or stopped.
    const wave3 = (u) => u.close[4 * 2 + 1];
    /** Run one frame; it must draw, so what is read is never the picture before the change. */
    const drawn = async (what) => {
      await settle(40);
      const r = await soft.step(1);
      assert.equal(r.made, 1, `${what}: the road draws again on this frame`);
      return r.last;
    };
    /** Lane 3 a bar into its take, the clock running; what `then` does with it, then the picture of that. */
    const closing = async (what, then) => {
      await scene(soft, [P, P, E, E, E], 3 * LOOP, { running: true });
      await soft.emit({ events: [laneEvent(2, lane('Recording'), LOOP)], anchor: anchorAt(LOOP + BAR), peaks: [wave(2, 0, 3, Math.floor(BAR / PEAK_FRAMES))] });
      const take = await drawn(`${what}, control: the take`);
      assert.ok(take.state[4 * 2 + 1] > 0, `${what}, control: lane 3's take is on the road`);
      await then();
      const u = await drawn(what);
      return { wave: wave3(u), take: u.state[4 * 2 + 1], tint: Math.round(u.tint[4 * 2 + 3] * 100) / 100 };
    };
    const at = LOOP + BAR; // the take is committed where the clock stands
    const commit = (info) => soft.emit({ events: [laneEvent(2, info, at)], anchor: anchorAt(at + 2000), peaks: [wave(2, LOOP, 3)] });
    const read = {
      closed: await closing('closed', () => commit(P)),
      stopped: await closing('stopped', () => commit(stopped(LOOP))),
    };
    console.log(JSON.stringify({ read }));
    // Each picture shows the lane's end state (playing or stopped), with no take left on the road.
    const ends = { stopped: 0.66 };
    for (const [what, r] of Object.entries(read)) assert.deepEqual([r.take, r.tint], [0, ends[what] ?? 0.9], `${what}: the picture read shows the lane as it ends`);
    const { closed, ...none } = read;
    assert.ok(closed.wave > 0.8, `a take that closes into playing starts the wave at once (${closed.wave})`);
    for (const [what, r] of Object.entries(none)) assert.equal(r.wave, 0, `no close wave: ${what} (${r.wave})`);
    await soft.close();
  });

  await group('horizon-take', async () => {
    // A take across two master loops, and an overdub's wake.
    const wide = await tier(true);
    /** A take on lane 3 since one loop in, `into` frames ago, the clock parked. */
    const taking = async (into) => {
      await wide.emit({ events: [laneEvent(2, E)] });
      await scene(wide, [P, E, E, E, E], LOOP + into, { events: [laneEvent(2, lane('Recording'), LOOP)] });
      await wide.step(3);
    };
    /** The bar lines' local contrast down lane 3's middle: at the bars of the take's span, and of the one loop's. */
    const lines = (p, spanLoops, frac) => p.evaluate(([n, f]) => window.__glSpy.barLines(n, f), [spanLoops, frac]);
    // A downbeat of the take stays on its own bar line as the take advances, over one loop and over two: where
    // the line stands is read off the grid alone, where the ridge stands off a pulse recorded on that downbeat.
    // Head and downbeat in bars: the head stands a quarter into its bar, so a line placed the other way round
    // stands half a bar off, and each downbeat is the middle of a ridge.
    const downbeats = [[1, 1, 2.25], [1, 1, 3.25], [2, 6, 8.25], [2, 6, 10.25]].map(([loops, bar, headBars]) => ({ loops, bar, headBars, want: (headBars - bar) / (8 * loops) }));
    // Every line is read first, the span cases' below too: no peaks of lane 3 yet, so its road holds the grid alone.
    for (const d of downbeats) {
      await taking(d.headBars * BAR);
      const near = 0.5 / (8 * d.loops);
      d.line = await wide.p.evaluate(([a, b]) => window.__glSpy.strongestLine(a, b), [d.want - near, d.want + near]);
    }
    const head = 1.4 * LOOP + 0.25 * BAR;
    await taking(head);
    const u2 = (await wide.step(1)).last;
    assert.ok(Math.abs(u2.state[4 * 2] - head / (2 * LOOP)) < 1e-3, `control: the take's head is ${head / (2 * LOOP)} of two loops (${u2.state.slice(8, 12)})`);
    const onTake = await lines(wide.p, 2, head / (2 * LOOP));
    const onLoop = await lines(wide.p, 1, (head / LOOP) % 1);
    /** Where the ridge of one pulse stands on the road: a pulse around `at` frames into a take `into` frames
     * long, `half` bins to each side. */
    const ridge = async (into, at, half = 12) => {
      const take = (mid) => {
        const max = Array.from({ length: Math.floor(into / PEAK_FRAMES) }, (_, b) => (Math.abs(b - mid / PEAK_FRAMES) < half ? 1 : 0));
        return { lane: 2, start: 0, count: max.length, min: max.map((x) => -x), max };
      };
      await wide.emit({ peaks: [take(-100 * PEAK_FRAMES)] }); // silence, whose ridges still lie on the road
      await wide.step(2);
      await wide.p.evaluate(() => window.__glSpy.keep());
      await wide.emit({ peaks: [take(at)] });
      await wide.step(2);
      return wide.p.evaluate(() => window.__glSpy.crest());
    };
    // Shortest take first: a lane's peaks only grow.
    for (const d of downbeats) {
      await taking(d.headBars * BAR);
      d.ridge = await ridge(d.headBars * BAR, d.bar * BAR, 8);
    }
    await taking(head);
    // Four bars are a quarter of the two-loop span, and 21 ridges, so both pulses stand alike in their slices.
    const crests = [await ridge(head, head - BAR), await ridge(head, head - 5 * BAR)];
    const apart = crests[1] - crests[0];
    console.log(JSON.stringify({ downbeats, onTake, onLoop, crests, apart }));
    for (const d of downbeats) {
      const what = `${d.loops}-loop take ${d.headBars} bars in`;
      assert.ok(d.line.contrast >= 60 && Math.abs(d.line.ahead - d.ridge) < 0.012, `${what}: the downbeat's ridge stands on a bar line (ridge ${d.ridge}, line ${d.line.ahead}, contrast ${d.line.contrast}, want ${d.want.toFixed(4)})`);
      assert.ok(Math.abs(d.ridge - d.want) < 0.012, `${what}: and as far down the road as the take has come since (${d.ridge}, want ${d.want.toFixed(4)})`);
    }
    for (const [early, late] of [downbeats.slice(0, 2), downbeats.slice(2)]) assert.ok(late.line.ahead > early.line.ahead + 0.08, `${early.loops}-loop take: the bar line moves away with its ridge (${early.line.ahead} to ${late.line.ahead})`);
    assert.ok(onTake.every((c) => c >= 60), `the take's lane draws its grid over the take's own span (bar lines' contrast ${onTake})`);
    assert.ok(onLoop.every((c) => c < 60), `and not the master loop's (${onLoop})`);
    assert.ok(Math.abs(apart - 0.25) < 0.01, `the contour stands on the grid's span: four bars of it lie ${apart.toFixed(4)} of it apart (want 0.25)`);
    // An overdub: amber lies only where it has written. The clock stands still, so every picture shows the
    // same stretch of the loop; what differs is how long ago the press came.
    const amber = {};
    for (const written of [0, 0.02, 0.2]) {
      await scene(wide, [P, E, E, E, E], 3.3 * LOOP, { peaks: false });
      const flat = Array.from({ length: Math.ceil(LOOP / PEAK_FRAMES) }, () => 0.8);
      await wide.emit({ events: [laneEvent(0, lane('Overdubbing', { length: LOOP }), Math.round((3.3 - written) * LOOP))], peaks: [{ lane: 0, start: 0, count: flat.length, min: flat.map((x) => -x), max: flat }] });
      await wide.step(3);
      await settle(900);
      await wide.step(3);
      amber[written] = await wide.p.evaluate(() => window.__glSpy.wakeAmber());
    }
    console.log(JSON.stringify({ amber }));
    assert.equal(amber[0], 0, `an overdub that has written nothing paints no amber behind the now line (${amber[0]} px)`);
    assert.ok(amber[0.02] > 0 && amber[0.2] > amber[0.02] * 1.3, `its amber grows with what it has written (${amber[0.02]} px, then ${amber[0.2]})`);
    const far = await wide.p.evaluate(() => window.__glSpy.ctx.canvas.width);
    assert.equal(far, 1280, 'control: still the full tier');
    await wide.close();
  });

  await group('horizon-reduced', async () => {
    const wide = await tier(true);
    // Reduced motion: no reflection and no far repeat, on either tier.
    await scene(wide, [P, P, P, P, P], BAR);
    const moving = (await wide.step(1)).last.instances;
    await reduceMotion(wide.p);
    const calm = (await wide.step(1)).last.instances;
    await wide.close();
    const softer = await tier(false);
    await scene(softer, [P, P, P, P, P], BAR);
    await reduceMotion(softer.p);
    const calmSoft = (await softer.step(1)).last.instances;
    await softer.close();
    console.log(JSON.stringify({ instances: { moving, calm, calmSoft } }));
    assert.deepEqual(moving, [420, 840], 'control: the full picture draws the reflections and the loop with its far repeat');
    assert.deepEqual(calm, [420], 'reduced motion, full picture: the loop alone, no reflection and no far repeat');
    assert.deepEqual(calmSoft, [420], 'reduced motion, software tier: the loop alone');
  });

  await group('keys', async () => {
    // Each key is HELD and the keyboard's own lit cell read (its downNotes) with the notes it sent, first
    // outside the view as the control that the key does play there, then inside, where it must not.
    const hold = async (key, litSelector) => {
      await clearSent();
      await page.keyboard.down(key);
      await settle(250);
      const lit = await page.evaluate((s) => document.querySelector(s) !== null, litSelector);
      await page.keyboard.up(key);
      await settle(150);
      const commands = await sent();
      const played = await notesSent();
      return { lit, notes: played.filter((n) => n.on).length, played, commands };
    };
    const outsideA = await hold('a', '.kb__key--down');
    assert.equal(outsideA.lit, true, 'control: outside the view, A lights a key');
    assert.ok(outsideA.notes > 0, 'control: outside the view, A sends its note');
    await setOpen(true);
    const insideA = await hold('a', '.kb__key--down');
    assert.equal(insideA.lit, false, 'inside the view, A lights no key');
    assert.equal(insideA.notes, 0, `inside the view, A sends no note (${JSON.stringify(insideA.commands)})`);
    await setOpen(false);
    await page.evaluate(() => window.__lf.selectSynth(window.__lf.activeSlot(), 'drum'));
    await page.waitForSelector('.kb__pads');
    const outside3 = await hold('3', '.kb__pad--down');
    assert.equal(outside3.lit, true, 'control: outside the view, drum mode 3 plays the Cowbell pad');
    assert.ok(outside3.notes > 0, 'control: outside the view, drum mode 3 sends its pad note');
    assert.ok(!outside3.commands.some((c) => c.SelectTrack !== undefined), 'control: outside the view, drum mode 3 does not select');
    // V is the Hi Tom pad outside the view and the look's key inside it.
    const stored = () => page.evaluate(() => localStorage.getItem('lf.stageView'));
    const before = await stored();
    const outsideV = await hold('v', '.kb__pad--down');
    assert.equal(outsideV.lit, true, 'outside the view, drum mode V plays the Hi Tom pad');
    assert.ok(outsideV.played.some((n) => n.on && n.note === 50), 'outside the view, V sends the Hi Tom note');
    assert.equal(await stored(), before, 'outside the view, V leaves the look alone');
    // The same action from a pedal (no key involved) does nothing while the view is closed.
    await clearSent();
    await page.evaluate(() => import('/src/app/actions.ts').then((m) => m.runAction('stageNextView')));
    await settle(100);
    assert.equal(await stored(), before, 'outside the view, the stageNextView action leaves the look alone');
    assert.deepEqual(await sent(), [], 'and sends the engine nothing');
    // A pad key released with Shift down (its key reads '!') still releases its pad, and plays again.
    // Named by code: Playwright then shifts the release's key as a keyboard does ('1' would not).
    await clearSent();
    await page.keyboard.down('Digit1');
    await page.keyboard.down('Shift');
    await page.keyboard.up('Digit1');
    await page.keyboard.up('Shift');
    await settle(150);
    const shifted = await notesSent();
    assert.ok(shifted.some((n) => !n.on && n.note === 49), 'a pad key released with Shift held sends its release');
    assert.equal(await page.evaluate(() => document.querySelector('.kb__pad--down') !== null), false, 'a pad key released with Shift held leaves its pad unlit');
    const again1 = await hold('1', '.kb__pad--down');
    assert.ok(again1.played.some((n) => n.on && n.note === 49), 'the next 1 after a shifted release plays the Crash pad');
    await setOpen(true);
    const inside3 = await hold('3', '.kb__pad--down');
    assert.equal(inside3.lit, false, 'inside the view, drum mode 3 plays no pad');
    assert.equal(inside3.notes, 0, 'inside the view, drum mode 3 sends no note');
    assert.deepEqual(inside3.commands.filter((c) => c.SelectTrack !== undefined), [{ SelectTrack: 2 }], 'inside the view, drum mode 3 sends SelectTrack 2');
    const look = await view();
    const insideV = await hold('v', '.kb__pad--down');
    console.log(JSON.stringify({ v: { outside: outsideV.played, inside: insideV.commands, look: [look, await view()] } }));
    assert.equal(insideV.lit, false, 'inside the view, V plays no pad');
    // V inside the view steps the look and is never read as a note key: no `Press`, whatever else it
    // does. The one command it may send is the live scope columns being asked for or let go of, and
    // only where `wantsScope` differs between the look it leaves and the one it steps to (the `views`
    // group pins that mapping look by look).
    const def = (id) => VIEWS.find((d) => d.id === id);
    const steppedTo = def(await view());
    const owedV = def(look).wantsScope === steppedTo.wantsScope ? [] : [{ SetScope: steppedTo.wantsScope }];
    assert.deepEqual(insideV.commands, owedV, `inside the view, V sends the engine nothing but what the columns need (${JSON.stringify(insideV.commands)})`);
    assert.deepEqual(insideV.played, [], 'inside the view, V plays no note');
    assert.notEqual(await view(), look, 'inside the view, V steps the look');
    await setOpen(false);
  });

  await group('covered', async () => {
    const LOUD = { peak: [0.7, 0], clip: [false, false], record: 0.5 };
    const QUIET = { peak: [0.05, 0], clip: [false, false], record: 0.05 };
    /** The five lanes' pixels and the bars' readings on the frame after `cover` closes (or with nothing over
     * them), and what the lanes drew under it. `end` is the last that happened under it (the header). */
    const lanesAfter = async (cover, end) => {
      await fresh();
      await page.setViewportSize({ width: 1280, height: 820 });
      const T = await page.evaluate(() => {
        window.__realNow ??= Date.now;
        const at = window.__realNow();
        Date.now = () => at;
        return at;
      });
      const anchor = { ...anchorAt(RATE), atMs: T };
      await emit({
        events: [transport(LOOP, true, 120), ...[0, 1, 2, 3].map((i) => laneEvent(i, playing(LOOP))), ...empties(4), beatAt(RATE)],
        anchor,
        peaks: [0, 1, 2, 3].map((i) => wave(i, LOOP)),
        live: [true, false],
        meter: { peak: [0, 0], clip: [false, false], record: 1 },
      });
      await settle();
      if (cover === 'stage') await setOpen(true);
      if (cover === 'tuner') await emit({ events: [{ Tuner: { frame: 0, on: true } }] });
      await settle();
      await page.evaluate(() => {
        window.__laneDraws = 0;
        for (const c of document.querySelectorAll('.lp-lane canvas')) {
          const g = c.getContext('2d');
          g.drawImage = function (...a) {
            window.__laneDraws++;
            return CanvasRenderingContext2D.prototype.drawImage.apply(this, a);
          };
        }
      });
      await emit({ events: [laneEvent(0, stopped(LOOP)), laneEvent(1, lane('Playing', { length: LOOP, canReverse: true, fading: true, stopAt: RATE + 2 * BAR })), laneEvent(2, lane('Overdubbing', { length: LOOP })), laneEvent(4, lane('Recording'), RATE)] });
      await settle(100);
      const loud = wave(2, LOOP);
      await emit({ peaks: [{ ...loud, min: loud.min.map((v) => v * 1.5), max: loud.max.map((v) => v * 1.5) }, wave(4, 0, 3, 30)] });
      await page.evaluate(() => window.__lf.looper.setMute(3, true));
      if (end === 'resize') await page.setViewportSize({ width: 1100, height: 760 });
      if (end === 'takes') {
        // The overdub is kept, lane 2's layer is undone, lane 4 is cleared.
        await emit({ events: [laneEvent(2, playing(LOOP)), laneEvent(1, playing(LOOP)), laneEvent(3, lane('Empty'))], peaks: [wave(1, LOOP, 0)] });
      }
      if (end === 'tempo') {
        await emit({ events: [...empties(0, 1, 2, 3, 4), transport(0, false, 60)] });
        await settle(100);
        await emit({ events: [transport(LOOP, true, 60), laneEvent(0, playing(LOOP))], anchor, peaks: [wave(0, LOOP)] });
      }
      await settle(100);
      await page.evaluate((at) => { Date.now = () => at; }, T + 1500);
      await emit({ meter: LOUD });
      await emit({ meter: QUIET });
      await settle();
      const seen = await page.evaluate(async ({ how, frame }) => {
        const drawn = window.__laneDraws;
        if (how === 'stage') (await import('/src/app/actions.ts')).runAction('stageView');
        window.__lf.native.emit(frame);
        await new Promise((next) => requestAnimationFrame(next)); // behind the looper's own callback
        const meter = document.querySelector('.transport__inmeter');
        const card = document.querySelector('.slot--a .slot__meter');
        const bars = {
          position: document.querySelector('.transport__pos-v').textContent,
          progress: document.querySelector('.cmd [stroke-dashoffset]').getAttribute('stroke-dashoffset'),
          record: [meter.style.getPropertyValue('--lvl'), meter.classList.contains('is-hot'), meter.getAttribute('aria-valuetext')],
          held: card.style.getPropertyValue('--pk'),
        };
        const pixels = [...document.querySelectorAll('.lp-lane canvas')].map((c) => c.toDataURL());
        return { drawn, pixels, bars };
      }, { how: cover, frame: { seq: ++seq, reset: false, events: [{ Tuner: { frame: 0, on: false } }], meter: QUIET } });
      await page.evaluate(() => {
        Date.now = window.__realNow;
        for (const c of document.querySelectorAll('.lp-lane canvas')) delete c.getContext('2d').drawImage;
      });
      return seen;
    };
    // Slot A plays its input, so its card has a meter: the keys group's drum synth goes.
    await page.evaluate(async () => {
      const { host, chains } = window.__lf.native.chain;
      for (const u of chains()[0].units) await host.remove(u.id);
    });
    for (const end of ['resize', 'takes', 'tempo']) {
      const open = await lanesAfter(null, end);
      assert.ok(open.drawn > 0, 'the count sees the lanes draw');
      if (end !== 'tempo') assert.equal(new Set(open.pixels).size, 5, `${end}: five different lanes`);
      assert.ok(Number(open.bars.held) > 0.9, `the slot card holds its peak (${JSON.stringify(open.bars)})`);
      for (const cover of ['stage', 'tuner']) {
        const under = await lanesAfter(cover, end);
        assert.equal(under.drawn, 0, `no lane draws under the ${cover}`);
        under.pixels.forEach((p, i) => assert.ok(p === open.pixels[i], `${end}: lane ${i + 1} is right on the first frame after the ${cover} closes`));
        assert.deepEqual(under.bars, open.bars, `${end}: the bars are right on the first frame after the ${cover} closes`);
      }
    }
  });

  await group('shots', async () => {
    // The owner's display (a 27" 2560x1440, played standing about 1.5 m off) is shot for the eye too.
    const shotSizes = [...viewports, [2560, 1440]];
    const GUITAR = { meter: { peak: [0.32, 0], clip: [false, false] } };
    await setOpen(true);
    for (const v of VIEWS) {
      await showView(v.id);
      for (const [width, height] of shotSizes) {
        vp = `${width}x${height}`;
        await page.setViewportSize({ width, height });
        await page.mouse.move(width / 2, height / 2);
        for (const [name, at] of [['rich-a', 0.6 * BAR], ['rich-b', 2.9 * BAR], ['rich-c', 6.02 * BAR]]) {
          // The settle is inside the scene, before its columns: the shot must catch the live trace
          // while the stream still counts as alive (the look fades a stale one out after 250 ms).
          await rich(at, 450);
          await emit(GUITAR); // the scope columns' frames carry no meter, so the input read silent: play on
          await shoot(name);
        }
        await page.evaluate(() => window.__lf.looper.setMute(1, false));
        await loops(4, 'Stopped');
        await settle(1000);
        await shoot('rest');
        await laterTake(true, 2.6 * BAR);
        await emit(GUITAR); // a take is played: the input at a working level, for the looks that draw it
        await settle(450);
        await shoot('later-take');
        await laterTake(false, 5.3 * BAR);
        await emit(GUITAR); // the guitar played into the wait: the looks that draw the input show where it lands
        await settle(450);
        await shoot('armed');
        await boot(page);
        await countIn(3);
        await settle(250);
        await shoot('count-in');
        await firstTake(3);
        await emit(GUITAR); // a first take is played too (boot left the input silent)
        await settle(450);
        await shoot('first-take');
        await boot(page);
        await emit({ events: [laneEvent(0, lane('Recording', { autoArmed: true }))] });
        await settle(300);
        await shoot('listening');
        await boot(page);
      }
      // The app's minimum window: one rich scene per look.
      vp = '960x600';
      await page.setViewportSize({ width: 960, height: 600 });
      await page.mouse.move(480, 300);
      await rich(2.9 * BAR, 450);
      await emit(GUITAR); // as in the rich scenes above
      await shoot('rich-b');
      await boot(page);
    }
    // Tiled sheets for the eye: per look, sizes across, scenes down.
    const sheet = await browser.newPage({ viewport: { width: 2560, height: 1000 } });
    for (const v of VIEWS) {
      for (const [part, scenes] of [['a', ['rich-a', 'rich-b', 'rich-c', 'rest']], ['b', ['later-take', 'armed', 'count-in', 'first-take', 'listening']]]) {
        const rows = [];
        for (const scene of scenes) {
          const cells = [];
          for (const [width, height] of shotSizes) {
            const shot = shots.find((s) => s.view === v.id && s.scene === scene && s.vp === `${width}x${height}`);
            if (shot) cells.push(`<figure><img src="data:image/png;base64,${(await readFile(shot.file)).toString('base64')}"><figcaption>${v.id} · ${scene} · ${shot.vp}</figcaption></figure>`);
          }
          rows.push(`<div class="row">${cells.join('')}</div>`);
        }
        await sheet.setContent(`<style>body{margin:8px;background:#333;color:#ddd;font:12px system-ui}.row{display:flex;gap:8px;align-items:flex-start;margin-bottom:6px}figure{margin:0}img{height:${part === 'a' ? 380 : 320}px;display:block}</style>${rows.join('')}`);
        await sheet.screenshot({ path: `${outDir}/sheet-${v.id}-${part}.png`, fullPage: true });
      }
    }
    await sheet.close();
    console.log(`${shots.length} screenshots and their sheets in ${outDir}`);
  });

  assert.deepEqual(consoleErrors, [], 'no console.error');
  assert.deepEqual(failures, [], `red groups: ${failures.join(', ')}`);
  const unknown = (only ?? []).filter((name) => !groups.has(name));
  assert.deepEqual(unknown, [], `--case names no group has: ${unknown.join(', ')} (groups: ${[...groups].join(', ')})`);
  assert.ok(ran > 0, 'at least one group ran');
});
