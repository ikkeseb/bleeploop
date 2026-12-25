import { SCOPE_MONITOR, looper, type ScopeView } from '../state/audio';
import { LANES, feed } from './stage-feed';
import { clamp, light } from './visual';

/**
 * OWNS: what the picture looks (`picture.ts`: FOLD, FERRO) hear. FOLD reads `voice`: what each lane plays and no
 * other's sound. FERRO reads `sound`, five parts, one a lane: 1 the notes, 2 the bass, 3 the drums, 4 the pad,
 * 5 the lead. The source is the engine's live scope columns
 * (`wantsScope`): 4 ms of min and max per lane and for the monitor. A wave longer than a column swings the
 * column's middle, a shorter one its width, so the pair tells a kick from a hat with no spectrum: on a song with
 * 62 known kicks the middle finds 61 with 4 extra, where the overview's 21 ms peaks add 35.
 *
 * In `sound`, a lane that holds a loop owns its part, and silent (muted, stopped) it takes the part away. A part whose lane
 * holds none follows all that sounds, the live input included, so one loop or a guitar alone moves the
 * whole picture. Reads the plain feed and `scopeInto` only, and allocates nothing (invariant 6).
 */
export const sound = {
  /** Seconds since the look opened, and since the last frame. */
  t: 0,
  dt: 0,
  /** Per part, 0..1: its level within 20 dB of its own recent peak. */
  part: new Float32Array(LANES),
  /** The same for all that sounds; its 4 s average; 1 after a second of silence. */
  level: 0,
  energy: 0,
  silence: 1,
  /** Set on the frame it happens, else 0: a drum's low onset, its high one, a note's; a beat (1 on the bar, else 0.55). */
  kickNow: 0,
  hitNow: 0,
  noteNow: 0,
  beatNow: 0,
  /** Envelopes of the kick and the hit, and the drums' high level. */
  kick: 0,
  hit: 0,
  high: 0,
  /** Seconds a beat, and bars counted since the look opened. */
  beat: 0.5,
  bar: 0,
  /** The loop's phase, 0..1. */
  phase: 0,
  /** Slow: the share of short waves, and how many parts sound. */
  bright: 0.3,
  rich: 0.3,
};
export type Sound = typeof sound;

/** The live input's place in `voice`, after the lanes. */
export const LIVE = LANES;
/**
 * What one lane plays, and the live input (`LIVE`): never another's sound. A lane that records or overdubs has the
 * live input in it, and `LIVE` is still meanwhile.
 */
export const voice = {
  /** 0..1: the level within 20 dB of its own recent peak, quick up and down. */
  level: new Float32Array(LANES + 1),
  /** 0..1: its place between its own recent dips and peaks, so each pluck shows in a sound that never stops. */
  shape: new Float32Array(LANES + 1),
  /** 0..1: how much of it is long waves (a bass, a kick). */
  low: new Float32Array(LANES + 1),
  /** 1 while it has a place in the picture: the lane holds or takes a loop, the input has been heard of late. */
  there: new Float32Array(LANES + 1),
  /** 1 while it may sound: neither muted nor stopped. */
  open: new Float32Array(LANES + 1),
};
export type Voice = typeof voice;

const NOTES = 0;
const DRUMS = 2;
const MIX = LANES;
const COLUMN = 0.004; // s
const DECAY = 10 ** ((-0.5 * COLUMN) / 20); // a reference peak falls 0.5 dB/s
const BORROWED = 0.7; // a part without a loop of its own follows the rest at this gain
const STALE = 0.1; // s without a column: nothing sounds

/** An onset: the level rising out of its recent dip, near its recent peak. Counts in columns. */
const onset = (rise: number, near: number, gap: number) => ({ env: 0.5, dip: 0.5, ref: 0.5, since: 0.5, now: 0.5, rise, near, gap });
const kick = onset(2, 0.4, 0.25 / COLUMN);
/** The drums' lane may hold a guitar. Its middle swings under a third as far as its width, a kit's over half: there
 * the strongest attacks are the blows. */
const strike = onset(1.6, 0.35, 0.25 / COLUMN);
const SLIGHT = 0.36;
const hit = onset(1.7, 0.2, 0.09 / COLUMN);
const note = onset(1.6, 0.16, 0.08 / COLUMN);

function rises(o: typeof kick, v: number): void {
  o.env = Math.max(v, o.env * 0.88);
  o.ref = Math.max(o.env, o.ref * DECAY, 0.004);
  if (++o.since > o.gap && o.env > o.dip * o.rise && o.env > o.ref * o.near) {
    o.now = 0.5 + (0.5 * o.env) / o.ref;
    o.since = 0;
    o.dip = o.env;
  } else o.dip = Math.min(o.env, o.dip * 1.07 + 1e-5);
}

const view: ScopeView = { lo: null, hi: null, at: 0, count: 0, frame: 0, bin: 0, epoch: -1 };
/** Per part and for the mix: mean power over some 20 ms, and its reference peak in dB. */
const power = new Float32Array(LANES + 1);
const ref = new Float32Array(LANES + 1);
/** Slow and short waves' power, of the mix; the drums' short waves alone and their reference, and the drums'
 * mean swing and width. */
const m = { seen: 0.5, epoch: 0, idle: 0.5, slow: 0.5, short: 0.5, drums: 0.5, drumsRef: -40.5, swing: 0.5, width: 0.5, quiet: 0.5, beatAt: 0.5, beat: 0.5, rest: 0.5 };

export function resetSound(): void {
  power.fill(0);
  ref.fill(-40);
  sound.part.fill(0);
  // From silence, ready to strike: a loud past would keep a quiet guitar's first notes under `near` for many seconds.
  for (const o of [kick, strike, hit, note]) Object.assign(o, { env: 0, dip: 0, ref: 0, since: o.gap, now: 0 });
  Object.assign(sound, { t: 0, dt: 0, level: 0, energy: 0, silence: 1, kick: 0, hit: 0, high: 0, bar: 0, bright: 0.3, rich: 0.3 });
  // The columns already in the ring are from before the look opened.
  looper.scopeInto(view);
  Object.assign(m, { seen: view.frame, epoch: view.epoch, idle: 1, slow: 0, short: 0, drums: 0, drumsRef: -40, swing: 0, width: 0, quiet: 1.5, beatAt: light.beatAt, beat: 0.5, rest: REST });
  middle.fill(0);
  width.fill(0);
  top.fill(-40);
  dips.fill(-40);
  peaks.fill(-40);
  voice.level.fill(0);
  voice.shape.fill(0);
  voice.low.fill(0.3);
}

/** The lane has a loop of its own (a first take in flight has none yet: it is heard through the monitor). */
const owns = (i: number): boolean => feed.kind[i] === 'play' || feed.kind[i] === 'dub' || feed.kind[i] === 'stop';

function column(lo: readonly Float32Array[], hi: readonly Float32Array[], k: number): void {
  let slow = (lo[SCOPE_MONITOR][k] + hi[SCOPE_MONITOR][k]) / 2;
  let short = ((hi[SCOPE_MONITOR][k] - lo[SCOPE_MONITOR][k]) / 2) ** 2;
  for (let i = 0; i < LANES; i++) {
    if (feed.muted[i]) continue;
    slow += (lo[i][k] + hi[i][k]) / 2;
    short += ((hi[i][k] - lo[i][k]) / 2) ** 2;
  }
  for (let i = 0; i <= LANES; i++) {
    let a = slow; // the column's middle
    let b = short; // its half width, squared
    if (i < LANES && owns(i)) {
      a = feed.muted[i] ? 0 : (lo[i][k] + hi[i][k]) / 2;
      b = feed.muted[i] ? 0 : ((hi[i][k] - lo[i][k]) / 2) ** 2;
    } else if (i < LANES) {
      a *= BORROWED;
      b *= BORROWED * BORROWED;
    }
    power[i] += (a * a + b / 2 - power[i]) * 0.33;
    if (i === NOTES) rises(note, Math.sqrt(a * a + b));
    else if (i === DRUMS) {
      rises(kick, Math.abs(a));
      rises(strike, Math.sqrt(a * a + b));
      rises(hit, Math.sqrt(b));
      m.drums += (b / 2 - m.drums) * 0.33;
      m.swing += (Math.abs(a) - m.swing) * 0.002;
      m.width += (Math.sqrt(b) - m.width) * 0.002;
    }
  }
  m.slow += (slow * slow - m.slow) * 0.02;
  m.short += (short / 2 - m.short) * 0.02;
}

/** Per voice: mean power of the column's middle and of its width, and the reference peak in dB. */
const middle = new Float32Array(LANES + 1);
const width = new Float32Array(LANES + 1);
const top = new Float32Array(LANES + 1);
/** The recent dip and peak in dB, for `shape`: they close in on the sound within a second or two. */
const dips = new Float32Array(LANES + 1);
const peaks = new Float32Array(LANES + 1);
const REST = 4; // s the live input keeps its place after its last sound

const takes = (i: number): boolean => feed.kind[i] === 'rec' || feed.kind[i] === 'dub';

function voices(lo: readonly Float32Array[], hi: readonly Float32Array[], k: number): void {
  let free = 1;
  for (let i = 0; i < LANES; i++) if (takes(i)) free = 0;
  const inMid = (lo[SCOPE_MONITOR][k] + hi[SCOPE_MONITOR][k]) / 2;
  const inWide = ((hi[SCOPE_MONITOR][k] - lo[SCOPE_MONITOR][k]) / 2) ** 2;
  for (let i = 0; i <= LANES; i++) {
    const live = i === LIVE ? free : takes(i) ? 1 : 0;
    const loop = i < LANES && owns(i) && !feed.muted[i] ? 1 : 0;
    const a = live * inMid + (loop ? (lo[i][k] + hi[i][k]) / 2 : 0);
    const b = live * inWide + (loop ? ((hi[i][k] - lo[i][k]) / 2) ** 2 : 0);
    middle[i] += (a * a - middle[i]) * 0.33;
    width[i] += (b / 2 - width[i]) * 0.33;
  }
}

function hearVoices(dt: number, calm: boolean): void {
  for (let i = 0; i <= LANES; i++) {
    const v = db(middle[i] + width[i]);
    top[i] = Math.max(v, top[i] - 0.5 * dt, -40);
    const to = v > -70 ? clamp(1 + (v - top[i]) / 20, 0, 1) : 0;
    voice.level[i] = toward(voice.level[i], to, dt, calm ? 1 : 0.008, calm ? 1 : 0.09);
    peaks[i] = Math.max(v, peaks[i] - 3 * dt, top[i] - 16);
    dips[i] = Math.max(Math.min(v, dips[i] + 8 * dt), top[i] - 16);
    // A steady sound swings little: it stands half open and stirs.
    const swing = Math.max(peaks[i] - dips[i], 5);
    const place = clamp(1 + (v - peaks[i]) / swing, 0, 1) * clamp(to * 3, 0, 1);
    voice.shape[i] = toward(voice.shape[i], place, dt, calm ? 1 : 0.008, calm ? 1 : 0.06);
    if (to > 0.1) voice.low[i] = toward(voice.low[i], middle[i] / (middle[i] + width[i] + 1e-12), dt, 0.15, 0.15);
    if (i === LIVE) m.rest = to > 0.25 ? 0 : m.rest + dt;
    voice.there[i] = i === LIVE ? (m.rest < REST ? 1 : 0) : owns(i) || takes(i) ? 1 : 0;
    voice.open[i] = i === LIVE ? voice.there[i] : (takes(i) || (feed.kind[i] === 'play' && !feed.muted[i])) ? 1 : 0;
  }
}

const db = (p: number): number => 10 * Math.log10(p + 1e-12);
const toward = (from: number, to: number, dt: number, up: number, down: number): number => from + (to - from) * (1 - Math.exp(-dt / (to > from ? up : down)));

/** Hear what came since the last frame. `stepLight` has run for this one. */
export function hearSound(dtMs: number): void {
  const s = sound;
  const dt = clamp(dtMs / 1000, 0.001, 0.1);
  s.dt = dt;
  s.t += dt;
  looper.scopeInto(view);
  const { lo, hi } = view;
  let fresh = view.bin > 0 ? Math.round((view.frame - m.seen) / view.bin) : 0;
  // The stream broke or started over: what it holds now is all new.
  if (view.epoch !== m.epoch || fresh < 0) fresh = view.count;
  m.epoch = view.epoch;
  fresh = Math.min(fresh, view.count, 25);
  kick.now = strike.now = hit.now = note.now = 0;
  if (lo && hi) for (let k = fresh; k > 0; k--) {
    const at = (view.at - k + lo[0].length) % lo[0].length;
    column(lo, hi, at);
    voices(lo, hi, at);
  }
  if (fresh > 0) m.seen = view.frame;
  m.idle = fresh > 0 ? 0 : m.idle + dt;
  if (m.idle > STALE) {
    power.fill((m.drums = 0));
    middle.fill(0);
    width.fill(0);
  }

  // Reduced motion: no blow, no beat and no sway with the loop, the levels alone, slowly.
  const calm = feed.reduced;
  s.phase = calm ? 0 : light.phase;
  hearVoices(dt, calm);
  let sounding = 0;
  for (let i = 0; i <= LANES; i++) {
    const v = db(power[i]);
    ref[i] = Math.max(v, ref[i] - 0.5 * dt, i === MIX ? -24 : -40);
    const to = v > -70 ? clamp(1 + (v - ref[i]) / 20, 0, 1) : 0;
    if (i === MIX) s.level = toward(s.level, to, dt, calm ? 1 : 0.01, calm ? 1 : 0.25);
    else {
      s.part[i] = toward(s.part[i], to, dt, calm ? 1 : 0.01, calm ? 1 : 0.2);
      if (owns(i) && s.part[i] > 0.1) sounding++;
    }
  }
  const high = db(m.drums);
  m.drumsRef = Math.max(high, m.drumsRef - 0.5 * dt, -40);
  s.high = calm ? 0 : toward(s.high, clamp(1 + (high - m.drumsRef) / 24, 0, 1), dt, 0.005, 0.12);
  s.energy = toward(s.energy, s.level, dt, 4, 4);
  m.quiet = db(power[MIX]) < -50 ? m.quiet + dt : 0;
  const q = clamp((m.quiet - 0.2) / 1, 0, 1);
  s.silence = m.quiet > 0 ? Math.max(s.silence, q * q * (3 - 2 * q)) : toward(s.silence, 0, dt, 0.05, 0.05);
  if (m.quiet === 0) s.bright = toward(s.bright, (0.68 * m.short) / (m.short + 2 * m.slow + 1e-9), dt, 0.5, 0.5);
  s.rich = toward(s.rich, 0.28 + 0.08 * sounding, dt, 0.8, 0.8);

  s.kickNow = calm ? 0 : m.swing < SLIGHT * m.width ? strike.now : kick.now;
  s.hitNow = calm ? 0 : hit.now;
  s.noteNow = calm ? 0 : note.now;
  s.kick = Math.max(s.kickNow, s.kick * Math.exp(-dt / 0.18));
  s.hit = Math.max(s.hitNow, s.hit * Math.exp(-dt / 0.12));

  // The beat is the loop's own (`stepLight`), not a guess from the sound.
  const struck = light.beatAt > m.beatAt;
  m.beatAt = light.beatAt;
  s.beatNow = struck && !calm && s.silence < 0.5 ? (light.beatBar ? 1 : 0.55) : 0;
  const gap = (light.beatAt - light.prevAt) / 1000;
  if (struck && gap > 0.2 && gap < 2) m.beat += (gap - m.beat) * 0.3;
  s.beat = calm ? 8 : m.beat;
  if (calm) return;
  if (struck && light.beatBar) s.bar = Math.floor(s.bar) + 1;
  else s.bar = Math.min(Math.floor(s.bar) + 0.999, s.bar + dt / (s.beat * feed.beatsPerBar));
}

/** A damped spring toward a target: below 1 `zeta` it overshoots. */
export function spring(hz: number, zeta: number, x = 0.0) {
  const w = Math.PI * 2 * hz;
  return {
    x,
    v: 0,
    step(target: number, dt: number): number {
      const n = Math.max(1, Math.ceil(dt * 240));
      for (let i = 0; i < n; i++) {
        this.v += ((w * w * (target - this.x) - 2 * zeta * w * this.v) * dt) / n;
        this.x += (this.v * dt) / n;
      }
      return this.x;
    },
  };
}

const FRAMES = 256; // of level kept

/** What each of `n` voices was, for a picture where a sound travels: `fill` writes its last values, `every` seconds apart. */
export function trail(n: number) {
  const past = new Float32Array(n * FRAMES);
  const at = new Float64Array(FRAMES).fill(-1e9);
  let head = 0;
  return {
    push(t: number, levels: Float32Array): void {
      head = (head + 1) % FRAMES;
      at[head] = t;
      for (let i = 0; i < n; i++) past[i * FRAMES + head] = levels[i];
    },
    fill(i: number, to: Float32Array, from: number, count: number, every: number): void {
      let j = head;
      for (let k = 0; k < count; k++) {
        const when = at[head] - k * every;
        let next = (j + FRAMES - 1) % FRAMES;
        while (at[next] > when && next !== head) {
          j = next;
          next = (j + FRAMES - 1) % FRAMES;
        }
        const gap = at[j] - at[next];
        const f = next === head || gap <= 0 || gap > 1 ? 0 : clamp((at[j] - when) / gap, 0, 1);
        to[from + k] = past[i * FRAMES + j] * (1 - f) + past[i * FRAMES + next] * f;
      }
    },
  };
}
