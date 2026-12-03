// The runner side of `chain-probe.mjs --sources` (docs/VERIFY.md): SYNTH and an instrument plugin at
// slot A's head on private JACK. The page (`chain-controls.mjs`, `sources`) does each phase and reports
// what the feed and the row show; this file checks that and the capture. Every check is recorded and the
// run goes on, so a negative control fails its phases and the rest still run. Levels: the 0.1 input
// pulse (`chain-signal.c`), the master at 0.5, LF Test Gain and LF Test Tone at their default GAIN 0.5.
// A source-headed slot plays onto the bus, through the master limiter and its makeup (`LIMITER_MAKEUP`);
// an input-fed slot's live monitor bypasses the limiter (`lf-engine` `engine.rs`), so the pulse does not.
// Also the runners' shared pieces: `swings` (a SYNTH note told from a DC source) and `endGroups` (teardown).
import { setTimeout as sleep } from 'node:timers/promises';

/** The phases in order: `n` is the plan's phase number (7b: the pick invalidation), `rate` the capture's
 * (null: no capture). */
export const PHASES = [
  { name: 'dry', n: 1, rate: 48000 },
  { name: 'gain', n: 2, rate: 48000 },
  { name: 'synth-silent', n: 3, rate: 48000 },
  { name: 'synth-note', n: 4, rate: 48000 },
  { name: 'synth-released', n: 5, rate: 48000 },
  { name: 'organ-note', n: 6, rate: 48000 },
  { name: 'organ-half', n: 7, rate: 48000 },
  { name: 'organ-again', n: '7b', rate: 48000 },
  { name: 'tone-note', n: 8, rate: 48000 },
  { name: 'tone-released', n: 8, rate: 48000 },
  { name: 'change-rate', n: 9, rate: null },
  { name: 'tone-44k', n: 9, rate: 44100 },
  { name: 'keys-follow', n: '9b', rate: 44100 },
  { name: 'input-back', n: 10, rate: 44100 },
  { name: 'take-live', n: 11, rate: 44100 },
  { name: 'loop-replay', n: 11, rate: 44100 },
  { name: 'loop-stopped', n: 11, rate: 44100 },
];

/**
 * Each negative control (the fault is the page's: it skips one gesture) and the phases it must fail.
 * The plan names 4, 6, 7, 8 for `--no-key`; 7b, 9, 9b and 11 hold a key too, so they fail with it.
 * `--no-pick` skips phase 6's pick; 7 fails with it (Organ's level does not scale the Lead that still
 * sounds) and 7b (it is compared with phase 6's capture, then a Lead).
 */
export const CONTROLS = { '--no-key': ['4', '6', '7', '7b', '8', '9', '9b', '11'], '--no-pick': ['6', '7', '7b'], '--no-level': ['7'] };

const MASTER = 0.5, PULSE = 0.1, GAIN = 0.5, TONE = 0.1 * 0.5;
/**
 * The master limiter's post-gain on a signal far below its threshold: Blink's makeup,
 * (1 / curve(0 dBFS))^0.6 (`dsp/compressor.rs`, `linear_post_gain`), with threshold −1 dB, knee 0 and
 * ratio 20 (`Compressor::master_limiter`): 0 dBFS comes out at −0.95 dB, so +0.57 dB, ×1.0678.
 */
export const LIMITER_MAKEUP = 10 ** ((0.6 * 0.95) / 20);
/** A capture's first JACK cycle can be empty while the helper's monitor links come up (seen: 512 zero
 * frames, then the level): a DC check starts after it. */
const SETTLE = 1024;
/** Silence at the monitor: the pulse a source-headed slot must not pass is 0.05 there. */
const SILENT = 1e-4;
/** A held SYNTH note is louder than this RMS on each channel. */
const SOUNDING = 1e-3;
/** Above this spectral similarity two captures are one instrument (`spectrum`, tuned on this rig). */
export const SAME_INSTRUMENT = 0.9;
/** The tempo and meter the page sets (`lf.clock.setBpm(120)`, 4/4): one bar is 2 s. */
const BPM = 120, BEATS = 4;

/**
 * Whether a channel holds a SYNTH note rather than a DC source (LF Test Tone) or one under the note: it swings
 * both ways past 1e-3 and its mean is under 0.4 of its RMS. Measured on this rig: Lead 0.000, Organ 0.184 (its
 * voice is lopsided, max 0.040 against min -0.026), LF Test Tone alone 0.99, its 0.0133 under a Lead note at
 * RMS 0.02 0.55. The input pulse is one-signed too.
 */
export function swings(s) {
  let min = Infinity, max = -Infinity, sum = 0;
  for (const v of s) {
    min = Math.min(min, v);
    max = Math.max(max, v);
    sum += v;
  }
  const mean = sum / s.length, r = rms(s);
  return { ok: min < -1e-3 && max > 1e-3 && Math.abs(mean) < 0.4 * r, detail: `min ${min.toFixed(5)} max ${max.toFixed(5)} mean ${mean.toFixed(6)} RMS ${r.toFixed(5)}` };
}

/**
 * End detached children's process groups (the runners spawn every child as its own group): `which` (by default
 * all of `children`, the runner's tracked list) gets SIGTERM, then SIGKILL to a group still there after `bound`
 * ms, and a check that each is gone (`kill(-group, 0)` answers ESRCH). A child leaves `children` only once its
 * group is confirmed gone, so the exit handler's `killGroups` still reaches it if the runner is interrupted
 * during the wait. Returns the groups still there, each logged (they stay tracked).
 */
export async function endGroups(children, which = children, bound = 3000) {
  const ending = [...which].reverse().filter((c) => c.pid);
  const groups = ending.map((c) => c.pid);
  const alive = (group) => {
    try {
      process.kill(-group, 0);
      return true;
    } catch (error) {
      return error.code !== 'ESRCH';
    }
  };
  const wait = async (ms) => {
    for (const end = Date.now() + ms; groups.some(alive) && Date.now() < end;) await sleep(50);
  };
  for (const group of groups) try { process.kill(-group, 'SIGTERM'); } catch {}
  await wait(bound);
  for (const group of groups.filter(alive)) {
    console.log(`Process group ${group} still there ${bound} ms after SIGTERM: SIGKILL`);
    try { process.kill(-group, 'SIGKILL'); } catch {}
  }
  await wait(2000);
  const left = groups.filter(alive);
  for (const child of ending) if (!left.includes(child.pid) && children.includes(child)) children.splice(children.indexOf(child), 1);
  for (const group of left) console.log(`TEARDOWN: process group ${group} still there after SIGKILL`);
  return left;
}
/** The exit's last word for a path that never reached `endGroups`: SIGKILL to every group still listed. */
export function killGroups(children) {
  for (const child of children.splice(0)) try { process.kill(-child.pid, 'SIGKILL'); } catch {}
}

export function channels(pcm, rate) {
  if (pcm.length !== rate * 2 * 4) throw new Error(`expected one second of stereo float32 at ${rate} Hz, got ${pcm.length} bytes`);
  return [0, 1].map((ch) => Float32Array.from({ length: rate }, (_, i) => pcm.readFloatLE((2 * i + ch) * 4)));
}
const peak = (s) => s.reduce((m, v) => Math.max(m, Math.abs(v)), 0);
export const rms = (s) => Math.sqrt(s.reduce((sum, v) => sum + v * v, 0) / s.length);

/** A 0.1 × `gain` × master pulse at 0.25 s for 40 ms and nothing else; the limiter may round its edges. */
export function pulseError(s, rate, expected) {
  const onset = s.findIndex((v) => v > expected / 2);
  const end = onset + rate / 25;
  if (!(onset > rate / 5 && end < rate / 2)) return { onset, error: Infinity };
  let error = 0;
  for (let i = 0; i < rate; i++) {
    if (Math.abs(i - onset) <= 32 || Math.abs(i - end) <= 32) continue;
    error = Math.max(error, Math.abs(s[i] - (i > onset && i < end ? expected : 0)));
  }
  return { onset, level: s[onset + Math.floor(rate / 50)], error };
}
/** A DC level held over the whole second: the worst sample's distance from it. */
const dcError = (s, expected) => s.subarray(SETTLE).reduce((m, v) => Math.max(m, Math.abs(v - expected)), 0);

function fft(re, im) {
  const n = re.length;
  for (let i = 1, j = 0; i < n; i++) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) {
      [re[i], re[j]] = [re[j], re[i]];
      [im[i], im[j]] = [im[j], im[i]];
    }
  }
  for (let len = 2; len <= n; len <<= 1) {
    const angle = (-2 * Math.PI) / len;
    for (let i = 0; i < n; i += len) {
      for (let k = 0; k < len / 2; k++) {
        const wr = Math.cos(angle * k), wi = Math.sin(angle * k);
        const a = i + k, b = a + len / 2;
        const tr = re[b] * wr - im[b] * wi, ti = re[b] * wi + im[b] * wr;
        re[b] = re[a] - tr;
        im[b] = im[a] - ti;
        re[a] += tr;
        im[a] += ti;
      }
    }
  }
}
/** The start of the steadiest 2^14 frames (the least spread of 10 ms RMS): a replay's capture holds the
 * loop's seam (the take's start, before the key went down), which is not the note's timbre. */
function steadiest(s, rate, n) {
  const hop = Math.floor(rate / 100);
  let best = 0, spread = Infinity;
  for (let start = 0; start + n <= s.length; start += n / 4) {
    const r = [];
    for (let i = start; i + hop <= start + n; i += hop) r.push(rms(s.subarray(i, i + hop)));
    const mean = r.reduce((a, v) => a + v, 0) / r.length;
    const now = mean ? (Math.max(...r) - Math.min(...r)) / mean : Infinity;
    if (now < spread) [best, spread] = [start, now];
  }
  return best;
}
/** The magnitude spectrum (square root, so the overtones weigh beside the fundamental) of the capture's
 * steadiest 2^14 frames, Hann-windowed, up to 8 kHz: the timbre, whatever the phase the capture began at. */
export function spectrum(s, rate) {
  const n = 16384;
  const start = steadiest(s, rate, n);
  const re = new Float64Array(n), im = new Float64Array(n);
  for (let i = 0; i < n; i++) re[i] = s[start + i] * (0.5 - 0.5 * Math.cos((2 * Math.PI * i) / (n - 1)));
  fft(re, im);
  const bins = Math.floor((8000 * n) / rate);
  return Float64Array.from({ length: bins }, (_, k) => Math.sqrt(Math.hypot(re[k], im[k])));
}
/** Cosine similarity of two spectra (1: the same timbre). */
export function similarity(a, b) {
  let ab = 0, aa = 0, bb = 0;
  for (let k = 0; k < Math.min(a.length, b.length); k++) {
    ab += a[k] * b[k];
    aa += a[k] * a[k];
    bb += b[k] * b[k];
  }
  return aa && bb ? ab / Math.sqrt(aa * bb) : 0;
}

/**
 * The checks of one phase. `seen` is the page's report (units, plates, held, live, lane), `memo` what
 * earlier phases kept (ids, captures), `record(name, ok, detail)` the runner's log.
 */
export function check(phase, pcm, seen, memo, record) {
  const { name, n, rate } = phase;
  const tag = (what) => `${n} ${name}: ${what}`;
  const s = pcm ? channels(pcm, rate) : null;
  const kinds = (seen?.units ?? []).map((u) => [u.kind, u.plugin ?? null]);
  const ids = (seen?.units ?? []).map((u) => u.id);
  const plates = seen?.plates ?? [];
  const sameRow = () => JSON.stringify(plates) === JSON.stringify((seen?.units ?? []).map((u) => [u.kind, u.id]));
  const seated = () => (seen?.units ?? []).every((u) => u.state === 'seated');
  const head = seen?.units?.[0];
  const pulse = (expected, what) => {
    const found = s.map((c) => pulseError(c, rate, expected));
    record(tag(what), found.every((f) => f.error <= expected * 0.03),
      `want ${expected.toFixed(5)} at ${rate} Hz: ${found.map((f, ch) => `ch ${ch + 1} level ${f.level?.toFixed(5) ?? '-'} max error ${f.error.toFixed(6)}`).join(', ')}`);
  };
  const silent = (what) => {
    const p = s.map(peak);
    record(tag(what), p.every((v) => v < SILENT), `peaks ${p.map((v) => v.toExponential(2)).join(', ')} (silent below ${SILENT})`);
  };
  const sounding = (what) => {
    const r = s.map(rms), p = s.map(peak);
    record(tag(what), r.every((v) => v > SOUNDING) && p.every((v) => v < 1),
      `RMS ${r.map((v) => v.toFixed(5)).join(', ')}, peaks ${p.map((v) => v.toFixed(4)).join(', ')} (sounding above ${SOUNDING})`);
    return r;
  };
  const held = (what) => record(tag(what), seen?.held?.length > 0, `held ${JSON.stringify(seen?.held)}`);
  const dc = (expected, what) => {
    const e = s.map((c) => dcError(c, expected));
    record(tag(what), e.every((v) => v <= expected * 0.03),
      `want ${expected.toFixed(6)} at ${rate} Hz from frame ${SETTLE}: ${s.map((c, ch) => `ch ${ch + 1} mean ${(c.reduce((a, v) => a + v, 0) / c.length).toFixed(6)} max error ${e[ch].toFixed(6)}, ${c.filter((v) => v === 0).length} zero frames`).join(', ')}`);
  };
  switch (name) {
    case 'dry':
      return pulse(PULSE * MASTER, 'the dry pulse');
    case 'gain':
      memo.gain = ids[0];
      record(tag('slot A is [LF Test Gain]'), JSON.stringify(kinds) === JSON.stringify([['plugin', 'LF Test Gain']]) && sameRow() && seated(), JSON.stringify(seen?.units));
      return pulse(PULSE * GAIN * MASTER, 'the pulse at the gain');
    case 'synth-silent':
      memo.synth = ids[0];
      record(tag('the SYNTH asked at the end went ahead of the gain: feed and plates [synth, gain]'),
        JSON.stringify(kinds) === JSON.stringify([['synth', null], ['plugin', 'LF Test Gain']]) && ids[1] === memo.gain && ids[0] !== memo.gain &&
        sameRow() && seated() && head?.source === true && (head?.params?.instrument ?? 0) === 0, JSON.stringify(seen?.units));
      record(tag("GO LIVE hidden for slot A; the keys play slot A"), seen?.liveShown === false && seen?.active === 0, `live shown ${seen?.liveShown}, keys slot ${seen?.active}`);
      return silent('no pulse passes a source-headed slot');
    case 'synth-note':
      held('the key held on the feed');
      memo.leadRms = sounding('the held Lead note sounds on both channels');
      memo.lead = s.map((c) => spectrum(c, rate));
      return;
    case 'synth-released':
      return silent("silence after the Lead's release");
    case 'organ-note': {
      record(tag('the pick lands: the head SYNTH plays Organ (instrument 4)'), head?.kind === 'synth' && head?.id === memo.synth && head?.params?.instrument === 4,
        JSON.stringify(head));
      held('the key held on the feed');
      memo.organRms = sounding('the held Organ note sounds on both channels');
      const spec = s.map((c) => spectrum(c, rate));
      memo.organ = spec;
      const sim = spec.map((c, ch) => (memo.lead ? similarity(c, memo.lead[ch]) : NaN));
      record(tag('Organ sounds unlike Lead'), sim.every((v) => v < SAME_INSTRUMENT), `spectral similarity to Lead ${sim.map((v) => v.toFixed(4)).join(', ')} (same instrument above ${SAME_INSTRUMENT})`);
      return;
    }
    case 'organ-half': {
      record(tag("Organ's level is 0.5 on the feed"), head?.kind === 'synth' && head?.params?.gainOrgan === 0.5, JSON.stringify(head?.params));
      held('the key held on the feed');
      const r = s.map(rms);
      const ratio = r.map((v, ch) => v / (memo.organRms?.[ch] ?? NaN));
      record(tag('the Organ note at half its level'), ratio.every((v) => Math.abs(v - 0.5) <= 0.025),
        `RMS ${r.map((v) => v.toFixed(5)).join(', ')}, ratio to organ-note ${ratio.map((v) => v.toFixed(4)).join(', ')} (want 0.5 ± 5 %)`);
      return;
    }
    case 'organ-again': {
      // The SYNTH that played Organ removed, a fresh Lead added, Organ picked again: the chain's add
      // forgets the old unit's picks in the page's input router (chain_add → forget_picks → with_midi).
      record(tag('a fresh SYNTH heads [synth, gain] and the second Organ pick lands'),
        head?.kind === 'synth' && ![memo.synth, memo.gain].includes(head?.id) && ids[1] === memo.gain && ids.length === 2 && sameRow() && seated() &&
        head?.params?.instrument === 4, `${JSON.stringify(seen?.units)}; the removed SYNTH was ${memo.synth}`);
      memo.synth = head?.id;
      held('the key held on the feed');
      const r = sounding('the held note sounds on both channels');
      const ratio = r.map((v, ch) => v / (memo.organRms?.[ch] ?? NaN));
      const spec = s.map((c) => spectrum(c, rate));
      const organ = spec.map((c, ch) => (memo.organ ? similarity(c, memo.organ[ch]) : NaN));
      const lead = spec.map((c, ch) => (memo.lead ? similarity(c, memo.lead[ch]) : NaN));
      record(tag('it sounds as the first Organ did, at its level (a fresh unit: Organ at 1)'),
        organ.every((v) => v >= SAME_INSTRUMENT) && lead.every((v) => v < SAME_INSTRUMENT) && ratio.every((v) => Math.abs(v - 1) <= 0.1),
        `spectral similarity to organ-note ${organ.map((v) => v.toFixed(4)).join(', ')}, to Lead ${lead.map((v) => v.toFixed(4)).join(', ')}; RMS ratio to organ-note ${ratio.map((v) => v.toFixed(4)).join(', ')} (want 1 ± 10 %)`);
      return;
    }
    case 'tone-note':
      memo.tone = ids[0];
      record(tag('LF Test Tone replaced the SYNTH at the head: [tone, gain]'),
        JSON.stringify(kinds) === JSON.stringify([['plugin', 'LF Test Tone'], ['plugin', 'LF Test Gain']]) && ids[1] === memo.gain &&
        ![memo.gain, memo.synth].includes(ids[0]) && sameRow() && seated() && head?.source === true, JSON.stringify(seen?.units));
      held('the key held on the feed');
      return dc(TONE * GAIN * MASTER * LIMITER_MAKEUP, 'the held key gives 0.1 x tone x gain x master x limiter makeup on both channels, no pulse');
    case 'tone-released':
      return silent('the key up gives silence');
    case 'change-rate':
      return;
    case 'tone-44k':
      record(tag('the reopen at 44.1 kHz keeps [tone, gain] and their ids'),
        JSON.stringify(ids) === JSON.stringify([memo.tone, memo.gain]) && sameRow() && seated() && seen?.rate === 44100, `${JSON.stringify(seen?.units)} at ${seen?.rate}`);
      held('the key held on the feed');
      return dc(TONE * GAIN * MASTER * LIMITER_MAKEUP, 'the held key gives the same level at 44.1 kHz');
    case 'keys-follow': {
      // The player's add of a source to slot B, with slot A the keys slot and no slot chosen by hand, makes
      // B the keys slot (src/ui/state/chain.ts `keysFollowSources`); A still holds LF Test Tone, whose DC
      // under the note, or alone, fails `swings`, so the sound is B's.
      const b = seen?.unitsB ?? [];
      record(tag("the SYNTH added from slot B's + heads slot B; slot A keeps [tone, gain]"),
        b.length === 1 && b[0].kind === 'synth' && b[0].state === 'seated' && b[0].source === true && JSON.stringify(ids) === JSON.stringify([memo.tone, memo.gain]),
        `A ${JSON.stringify(ids)}, B ${JSON.stringify(b)}`);
      record(tag('the keys follow the add: slot A before it, slot B after, no slot chosen by hand'), seen?.activeBefore === 0 && seen?.active === 1,
        `keys slot ${seen?.activeBefore} before the add, ${seen?.active} after`);
      held('the key held on the feed');
      const r = sounding("the key sounds slot B's SYNTH on both channels");
      const w = s.map(swings);
      record(tag("it is the SYNTH's note, not slot A's tone: it swings both ways, no tone's DC under it"), r.every((v) => v > SOUNDING) && w.every((x) => x.ok),
        w.map((x, ch) => `ch ${ch + 1} ${x.detail}`).join(', '));
      return;
    }
    case 'input-back':
      record(tag('the tone removed: [gain]'), JSON.stringify(ids) === JSON.stringify([memo.gain]) && sameRow() && seated(), JSON.stringify(seen?.units));
      record(tag('GO LIVE shown again and still on'), seen?.liveShown === true && seen?.live === true, `shown ${seen?.liveShown}, on ${seen?.live}${seen?.relive ? ', the probe pressed it again' : ''}`);
      return pulse(PULSE * GAIN * MASTER, 'the pulse is heard again at the gain');
    case 'take-live':
      record(tag('a SYNTH re-added heads [synth, gain]; lane 1 records; the keys followed the add back to slot A'),
        JSON.stringify(kinds) === JSON.stringify([['synth', null], ['plugin', 'LF Test Gain']]) && ids[1] === memo.gain && sameRow() && seated() && seen?.lane === 'rec' &&
        seen?.active === 0, `${JSON.stringify(seen?.units)}, lane ${seen?.lane}, keys slot ${seen?.active}`);
      held('the key held on the feed');
      memo.liveRms = sounding('the held note sounds live while lane 1 records');
      memo.live = s.map((c) => spectrum(c, rate));
      return;
    case 'loop-replay': {
      // The take's length as the feed holds it, lane 1's and the master loop's, against one bar at the tempo.
      const bar = Math.round((60 / BPM) * BEATS * rate);
      record(tag('lane 1 plays its take; no key held'), seen?.lane === 'play' && seen?.held?.length === 0,
        `lane ${seen?.lane}, held ${JSON.stringify(seen?.held)}`);
      record(tag(`the take is one bar on the feed: lane 1 and the loop ${bar} frames (${BPM} BPM, ${BEATS}/4, ${rate} Hz)`),
        seen?.bpm === BPM && seen?.beats === BEATS && seen?.laneFrames === bar && seen?.loopFrames === bar,
        `lane 1 ${seen?.laneFrames} frames, loop ${seen?.loopFrames} frames, FIXED ${seen?.bars} bar(s), ${seen?.bpm} BPM, ${seen?.beats} beats`);
      const r = sounding('the replay sounds with no key held');
      const ratio = r.map((v, ch) => v / (memo.liveRms?.[ch] ?? NaN));
      const sim = s.map((c, ch) => (memo.live ? similarity(spectrum(c, rate), memo.live[ch]) : NaN));
      record(tag('the replay is the take: the live note at its level and timbre'),
        ratio.every((v) => v > 0.7 && v < 1.3) && sim.every((v) => v >= SAME_INSTRUMENT),
        `RMS ratio to the live note ${ratio.map((v) => v.toFixed(4)).join(', ')} (want 0.7..1.3), spectral similarity ${sim.map((v) => v.toFixed(4)).join(', ')}`);
      return;
    }
    case 'loop-stopped':
      record(tag('lane 1 stopped'), seen?.lane === 'stop', `lane ${seen?.lane}`);
      return silent('silence once the lane stops (the replay was the sound, not a stuck note)');
    default:
      throw new Error(`no checks for ${name}`);
  }
}
