// The runner side of `chain-probe.mjs --reverb-ott` (docs/VERIFY.md): REVERB and OTT as JACK chain units on
// the running app, through the page's own controls. The page (`chain-controls.mjs`, `fx`) does each phase and
// reports what the feed and the plates show; this file checks that and the capture. Every check is recorded
// and the run goes on, so a negative control fails its phases and the rest still run.
//
// The inputs, each picked to make its checks exact:
// - REVERB sits in slot A, live, on the 0.1 input pulse (`chain-signal.c`): the guitar's own path, and the
//   pulse ends at a known frame, so whatever follows it is the unit's tail on a capture whose dry signal is
//   exact zero there. A level is a linear gain on the wet (`input_fx.rs`) and the convolver is linear and
//   time-invariant, so level 1 against the default 0.5 doubles the tail, and level 0 or a shut input leaves
//   exact zeros. The live input monitor skips the master limiter (`chain-sources.mjs`), so the pulse reads
//   exact where nothing is added to it.
// - OTT sits in slot B behind LF Test Tone, on its held key: a DC of 0.1 × the tone's default GAIN 0.5 =
//   0.05 (−26 dBFS) for as long as the key is held. A steady DC settles every follower, passes the crossovers
//   whole in the low band, and comes out at exactly that band's static gain (`dsp/ott.rs`, `gainDb` below):
//   ×1.1844 at the defaults, ×1 at DEPTH 0, ×10^(3/20) at DEPTH 1 with UP and DOWN at 0 (the makeup alone).
//   The pulse would not do: at its −20 dBFS the default curve's cut (−3 dB) and makeup (+3 dB) cancel. The
//   tone plays onto the bus through the limiter's makeup (`LIMITER_MAKEUP`). A DC is read before the pulse
//   reaches slot A (the capture's first quarter second), and the page lets a REVERB tail ring out before a
//   capture that must hear none (`RING_OUT` there), so slot A adds exact zeros to it.
// - The IN FX kind toggles (8, 9): the chain page draws no IN FX row, so the probe runs the action a learned
//   pedal or key runs (`runAction('inFxReverb' | 'inFxOtt')`). Each kind's toggle must leave the other unit
//   processing: in 8 the held tone still reads the OTT's level as set (not the bypassed one), and in 9 the
//   pulse still rings at the REVERB's level under the held tone's DC (exact when the OTT is bypassed, so it is
//   subtracted before the tail is read).
import { LIMITER_MAKEUP, channels, pulseError, rms } from './chain-sources.mjs';

/** The phases in order: `n` is the phase number, `rate` the capture's (null: no capture). */
export const PHASES = [
  { name: 'dry', n: 1, rate: 48000 },
  { name: 'reverb-added', n: 2, rate: 48000 },
  { name: 'reverb-level-1', n: 3, rate: 48000 },
  { name: 'reverb-level-0', n: 4, rate: 48000 },
  { name: 'reverb-lamp-before', n: 5, rate: 48000 },
  { name: 'reverb-lamp', n: 5, rate: 48000 },
  { name: 'reverb-lamp-rung', n: 5, rate: 48000 },
  { name: 'ott-on', n: 6, rate: 48000 },
  { name: 'ott-lamp', n: 6, rate: 48000 },
  { name: 'ott-depth-0', n: 7, rate: 48000 },
  { name: 'ott-set', n: 7, rate: 48000 },
  { name: 'row-reverb', n: 8, rate: 48000 },
  { name: 'row-reverb-ott', n: 8, rate: 48000 },
  { name: 'row-ott', n: 9, rate: 48000 },
  { name: 'change-rate', n: 10, rate: null },
  { name: 'reopen-reverb', n: 10, rate: 44100 },
  { name: 'reopen-ott', n: 10, rate: 44100 },
];

/**
 * Each negative control (the page skips one gesture class) and the phases it must fail.
 * - `--no-add`: OTT's `+` item is not pressed. Every phase that measures or names the OTT fails (6, 7, 9, 10;
 *   8 checks the REVERB's toggle leaves the OTT on and processing).
 * - `--no-knob`: no face knob is turned: REVERB stays at 0.5, the OTT at its defaults. 3 (no doubled tail), 4
 *   (no silence), 5 (its tail is measured at level 1), 7 (DEPTH 0, then the set), 10 (the params kept).
 * - `--no-lamp`: neither plate's lamp is pressed: 5, 6, and 7 (DEPTH 0 is compared with phase 6's bypassed capture).
 * - `--no-row`: the IN FX kind toggles (the learned pedal/key actions) are not run: 8 and 9.
 * A control holds only when each of its phases failed on a named check and no capture or check threw
 * (`chain-probe.mjs`).
 */
export const CONTROLS = {
  '--no-add': ['6', '7', '8', '9', '10'],
  '--no-knob': ['3', '4', '5', '7', '10'],
  '--no-lamp': ['5', '6', '7'],
  '--no-row': ['8', '9'],
};

const MASTER = 0.5, PULSE = 0.1;
/** LF Test Tone's DC into the OTT: 0.1 × its default GAIN 0.5. */
const TONE = 0.1 * 0.5;
/** The REVERB level the page sets (its knob's End) and the default. */
const LEVEL_SET = 1, LEVEL_DEFAULT = 0.5;
/** The OTT's controls as the page sets them through its face (End or Home: exact), and the defaults. */
export const OTT_SET = { ottDepth: 1, ottTime: 1, ottUpward: 0, ottDownward: 0 };
const OTT_DEFAULT = { ottDepth: 0.5, ottTime: 0.5, ottUpward: 1, ottDownward: 1 };
/** A capture's first JACK cycle can be empty while the helper's links come up (`chain-sources.mjs`). */
const SETTLE = 1024;
/** Nothing rings after the pulse: its peak there under this (a tail's is above 1e-3 at level 0.5). */
const SILENT = 1e-6;
/** A tail is there above this RMS (the dry signal is exact zero after the pulse). */
const TAIL_FLOOR = 1e-5;
/**
 * The reopen's REVERB tail against phase 3's, per channel (L to L, R to R): the IR is rebuilt at 44.1 kHz from
 * the same draws, so the hall is the same but not its samples. Measured (deterministic over runs): 1.0571 and
 * 1.0110. The bound is that spread with a 0.03 margin each way; a level lost to the default reads 0.5, and
 * swapped channels read 1.149 and 0.930.
 */
const REOPEN_TAIL = [1.011 - 0.03, 1.057 + 0.03];
/** The reopen's tail L/R ratio over phase 3's: measured 1.0456; swapped channels give 1.236. */
const REOPEN_LR = [0.92, 1.08];

/** `dsp/ott.rs` `gain_db`: the static curve at `level` dBFS. */
function curve(level) {
  const [threshold, ratio, knee, upThreshold, upRatio, upMax, floor, floorRamp] = [-24, 4, 6, -36, 3, 12, -60, 12];
  if (level >= threshold + knee / 2) return (threshold - level) * (1 - 1 / ratio);
  if (level > threshold - knee / 2) {
    const x = level - (threshold - knee / 2);
    return -(1 - 1 / ratio) * x * x / (2 * knee);
  }
  if (level >= upThreshold) return 0;
  const lift = Math.min((upThreshold - level) * (1 - 1 / upRatio), upMax);
  return lift * Math.min(Math.max((level - floor) / floorRamp, 0), 1);
}
/** The OTT's linear gain on a steady DC at `x`: DEPTH · (UP · lift + DOWN · cut + makeup 3 dB), in dB. */
export function ottGain(x, { ottDepth, ottUpward, ottDownward }) {
  const c = curve(20 * Math.log10(x));
  const db = ottDepth * (ottUpward * Math.max(c, 0) + ottDownward * Math.min(c, 0) + 3);
  return 10 ** (db / 20);
}
/** The held tone at the monitor: through the OTT's gain `g`, slot B's level 1, the master and the limiter. */
const toneAt = (g) => TONE * g * MASTER * LIMITER_MAKEUP;

/** The pulse's onset and end in one channel (the dry pulse's 0.05 at the monitor, its first half-height). */
function pulseSpan(s, rate) {
  const onset = s.findIndex((v) => v > (PULSE * MASTER) / 2);
  return { onset, end: onset + rate / 25 };
}
/** RMS of `s` over [from, to). */
const rmsOf = (s, from, to) => (to > from ? rms(s.subarray(Math.max(from, 0), Math.min(to, s.length))) : NaN);

/**
 * The checks of one phase. `seen` is the page's report (units A and B, plates, held, rate, keys slot),
 * `memo` what earlier phases kept, `record(name, ok, detail)` the runner's log.
 */
export function check(phase, pcm, seen, memo, record) {
  const { name, n, rate } = phase;
  const tag = (what) => `${n} ${name}: ${what}`;
  const s = pcm ? channels(pcm, rate) : null;
  const a = seen?.units ?? [], b = seen?.unitsB ?? [];
  const reverb = a.find((u) => u.kind === 'reverb');
  const ott = b.find((u) => u.kind === 'ott');
  const fmt = (v) => (Number.isFinite(v) ? v.toExponential(3) : String(v));
  const param = (u, key, def) => u?.params?.[key] ?? def;
  const sameRow = (units, plates) => JSON.stringify(plates ?? []) === JSON.stringify(units.map((u) => [u.kind, u.id, !u.bypass]));
  const seated = (units) => units.length > 0 && units.every((u) => u.state === 'seated');
  // A unit the feed holds, under the id an earlier phase kept (a missing unit never matches, even a missing id).
  const is = (u, id) => u != null && id != null && u.id === id;

  // The tail after the pulse (from its end + 64 frames to the capture's end), per channel, of `sig`.
  const tail = (sig = s) => sig.map((c) => {
    const { onset, end } = pulseSpan(c, rate);
    return { onset, rms: onset > rate / 5 ? rmsOf(c, end + 64, rate) : NaN, peak: onset > rate / 5 ? c.subarray(end + 64).reduce((m, v) => Math.max(m, Math.abs(v)), 0) : NaN };
  });
  const rings = (what, sig = s) => {
    const t = tail(sig);
    record(tag(what), t.every((x) => x.rms > TAIL_FLOOR), t.map((x, ch) => `ch ${ch + 1} onset ${x.onset}, tail RMS ${fmt(x.rms)}`).join(', ') + ` (rings above ${TAIL_FLOOR})`);
    return t.map((x) => x.rms);
  };
  // No tail: the dry pulse exact (within 3 %, the limiter-free monitor reads it exact) and nothing after it.
  const dryOnly = (what) => {
    const p = s.map((c) => pulseError(c, rate, PULSE * MASTER));
    const t = tail();
    record(tag(what), p.every((x) => x.error <= PULSE * MASTER * 0.03) && t.every((x) => x.peak < SILENT),
      s.map((_, ch) => `ch ${ch + 1} pulse ${p[ch].level?.toFixed(5) ?? '-'} max error ${p[ch].error.toFixed(6)}, peak after it ${fmt(t[ch].peak)}`).join(', ') + ` (want the pulse 0.05 and nothing after it above ${SILENT})`);
  };
  // A held tone's DC over the capture's first quarter second (before the pulse reaches slot A), each sample
  // within 3 % of `expected`; answers the means.
  const dc = (expected, what) => {
    const w = s.map((c) => c.subarray(SETTLE, rate / 4));
    const mean = w.map((c) => c.reduce((x, v) => x + v, 0) / c.length);
    const error = w.map((c) => c.reduce((m, v) => Math.max(m, Math.abs(v - expected)), 0));
    record(tag(what), error.every((e) => e <= expected * 0.03),
      `want ${expected.toFixed(6)} at ${rate} Hz over frames ${SETTLE}..${rate / 4}: ${mean.map((m, ch) => `ch ${ch + 1} mean ${m.toFixed(6)} max error ${error[ch].toFixed(6)}`).join(', ')}`);
    return mean;
  };
  const held = (what) => record(tag(what), seen?.held?.length > 0 && seen?.active === 1, `held ${JSON.stringify(seen?.held)}, keys slot ${seen?.active}`);
  const reverbOn = (level, what) => record(tag(what), seated(a) && a.length === 1 && is(reverb, memo.reverb) && reverb.bypass === false &&
    param(reverb, 'reverbLevel', LEVEL_DEFAULT) === level && sameRow(a, seen?.plates), `A ${JSON.stringify(a)}, plates ${JSON.stringify(seen?.plates)}`);
  const ottAs = (controls, bypass, what) => record(tag(what), seated(b) && JSON.stringify(b.map((u) => u.id)) === JSON.stringify([memo.tone, memo.ott]) &&
    ott?.bypass === bypass && Object.entries(controls).every(([k, v]) => param(ott, k, OTT_DEFAULT[k]) === v) && sameRow(b, seen?.platesB),
  `B ${JSON.stringify(b)}, plates ${JSON.stringify(seen?.platesB)}`);

  switch (name) {
    case 'dry': {
      const p = s.map((c) => pulseError(c, rate, PULSE * MASTER));
      return record(tag('the dry pulse'), p.every((x) => x.error <= PULSE * MASTER * 0.03), p.map((x, ch) => `ch ${ch + 1} level ${x.level?.toFixed(5)} max error ${x.error.toFixed(6)}`).join(', '));
    }
    case 'reverb-added':
      memo.reverb = reverb?.id;
      record(tag("REVERB from slot A's + seats: feed and plates [reverb], an effect, its level the default 0.5"),
        a.length === 1 && reverb && reverb.source !== true && seated(a) && reverb.bypass === false && param(reverb, 'reverbLevel', LEVEL_DEFAULT) === LEVEL_DEFAULT &&
        sameRow(a, seen?.plates), `A ${JSON.stringify(a)}, plates ${JSON.stringify(seen?.plates)}`);
      memo.tailDefault = rings('the pulse rings past itself on both channels (the dry signal is zero there)');
      return;
    case 'reverb-level-1': {
      reverbOn(LEVEL_SET, "the face's LEVEL knob (End) reads 1 on the feed");
      const t = rings('it still rings');
      memo.tailSet = t;
      const ratio = t.map((v, ch) => v / memo.tailDefault?.[ch]);
      record(tag('the tail doubles at level 1 against the default 0.5 (a linear gain on the wet)'), ratio.every((v) => Math.abs(v - 2) <= 0.04),
        `tail RMS ratio ${ratio.map((v) => v.toFixed(4)).join(', ')} (want 2 ± 2 %)`);
      return;
    }
    case 'reverb-level-0':
      reverbOn(0, "the face's LEVEL knob (Home) reads 0 on the feed");
      return dryOnly('at level 0 nothing rings: the dry pulse alone');
    case 'reverb-lamp-before': {
      reverbOn(LEVEL_SET, 'the knob back at 1 (End), the REVERB on');
      const t = rings('it rings');
      memo.lampFresh = s.map((c) => { const { end } = pulseSpan(c, rate); return rmsOf(c, end + 64, end + 64 + rate / 10); });
      const ratio = t.map((v, ch) => v / memo.tailSet?.[ch]);
      record(tag('as at phase 3'), ratio.every((v) => Math.abs(v - 1) <= 0.02), `tail RMS ratio to phase 3 ${ratio.map((v) => v.toFixed(4)).join(', ')} (want 1 ± 2 %)`);
      return;
    }
    case 'reverb-lamp': {
      // The lamp pressed right after the capture before: the tail that pulse started still rings when this
      // capture begins (the bypass shuts the input, not the tail), and this capture's pulse adds no tail.
      record(tag('the lamp bypasses the REVERB: feed and plate'), is(reverb, memo.reverb) && reverb.bypass === true && seated(a) && sameRow(a, seen?.plates),
        `A ${JSON.stringify(a)}, plates ${JSON.stringify(seen?.plates)}`);
      const w = s.map((c) => {
        const { onset, end } = pulseSpan(c, rate);
        return { onset, before: rmsOf(c, SETTLE, onset - 64), after: rmsOf(c, end + 64, end + 64 + rate / 10) };
      });
      record(tag('the earlier tail still rings after the bypass, before this pulse'), w.every((x) => x.onset > rate / 5 && x.before > TAIL_FLOOR),
        w.map((x, ch) => `ch ${ch + 1} RMS ${fmt(x.before)} over frames ${SETTLE}..${x.onset - 64}`).join(', '));
      record(tag('this pulse adds no tail: after it only the old tail, still decaying, far under a fresh one'),
        w.every((x, ch) => x.after <= x.before && x.after < 0.1 * memo.lampFresh?.[ch]),
        w.map((x, ch) => `ch ${ch + 1} RMS ${fmt(x.after)} in the 0.1 s after the pulse, ${fmt(x.before)} before it, a fresh tail ${fmt(memo.lampFresh?.[ch])} there`).join(', '));
      return;
    }
    case 'reverb-lamp-rung':
      record(tag('still bypassed'), reverb?.bypass === true, JSON.stringify(reverb));
      return dryOnly('rung out and bypassed: the dry pulse alone');
    case 'ott-on': {
      memo.tone = b[0]?.id;
      memo.ott = ott?.id;
      record(tag("LF Test Tone, then OTT from slot B's +: [tone, ott] on the feed and the plates, the OTT an effect at its defaults"),
        b.length === 2 && b[0]?.source === true && ott === b[1] && ott.source !== true && memo.tone !== memo.ott && seated(b) && ott.bypass === false &&
        Object.entries(OTT_DEFAULT).every(([k, v]) => param(ott, k, v) === v) && sameRow(b, seen?.platesB) && seen?.levelB === 1,
        `B ${JSON.stringify(b)}, plates ${JSON.stringify(seen?.platesB)}, slot B level ${seen?.levelB}`);
      held('the key held on the feed, slot B the keys slot');
      const g = ottGain(TONE, OTT_DEFAULT);
      memo.ottOn = dc(toneAt(g), `the held tone through the OTT at its defaults: ×${g.toFixed(4)} its bypassed level`);
      return;
    }
    case 'ott-lamp': {
      ottAs(OTT_DEFAULT, true, 'the lamp bypasses the OTT: feed and plate');
      held('the key held on the feed, slot B the keys slot');
      const mean = dc(toneAt(1), 'bypassed, the tone at its own level');
      memo.ottOff = mean;
      const ratio = mean.map((v, ch) => memo.ottOn?.[ch] / v);
      record(tag('the OTT changed the level: on against bypassed'), ratio.every((v) => Math.abs(v - 1) > 0.1), `on / bypassed ${ratio.map((v) => v.toFixed(4)).join(', ')} (want beyond 1 ± 10 %)`);
      return;
    }
    case 'ott-depth-0': {
      ottAs({ ...OTT_DEFAULT, ottDepth: 0 }, false, "the face's DEPTH knob (Home) reads 0, the OTT on");
      held('the key held on the feed, slot B the keys slot');
      const mean = dc(toneAt(ottGain(TONE, { ...OTT_DEFAULT, ottDepth: 0 })), 'DEPTH 0 is unity: the bypassed level');
      const ratio = mean.map((v, ch) => v / memo.ottOff?.[ch]);
      record(tag('DEPTH 0 gives the bypassed level back within 5 %'), ratio.every((v) => Math.abs(v - 1) <= 0.05), `to bypassed ${ratio.map((v) => v.toFixed(4)).join(', ')}`);
      return;
    }
    case 'ott-set': {
      ottAs(OTT_SET, false, 'the face sets DEPTH 1, TIME 1, UP 0, DOWN 0 (End, End, Home, Home)');
      held('the key held on the feed, slot B the keys slot');
      const g = ottGain(TONE, OTT_SET);
      memo.ottSet = dc(toneAt(g), `the tone at the makeup alone: ×${g.toFixed(4)}`);
      return;
    }
    case 'row-reverb':
      record(tag("the learned pedal/key action inFxReverb (Toggle.Units reverb) bypasses the REVERB and leaves the OTT on"),
        is(reverb, memo.reverb) && reverb.bypass === true && is(ott, memo.ott) && ott.bypass === false && seated(a) && seated(b),
        `A ${JSON.stringify(a)}, B ${JSON.stringify(b)}`);
      return dryOnly('switched off by its kind: the dry pulse alone');
    case 'row-reverb-ott': {
      // The other unit still processes: the held tone at the OTT's level as phase 7 set it, not the bypassed one.
      record(tag('still the REVERB off and the OTT on, on the feed'), is(reverb, memo.reverb) && reverb.bypass === true && is(ott, memo.ott) && ott.bypass === false,
        `A ${JSON.stringify(a)}, B ${JSON.stringify(b)}`);
      held('the key held on the feed, slot B the keys slot');
      const w = s.map((c) => c.subarray(SETTLE, rate / 4));
      const mean = w.map((c) => c.reduce((x, v) => x + v, 0) / c.length);
      const toSet = mean.map((v, ch) => v / memo.ottSet?.[ch]), toOff = mean.map((v, ch) => v / memo.ottOff?.[ch]);
      record(tag("the OTT still processes with the REVERB's kind off: the held tone at phase 7's level, not the bypassed one"),
        toSet.every((v) => Math.abs(v - 1) <= 0.01) && toOff.every((v) => Math.abs(v - 1) > 0.1),
        `means ${mean.map((v) => v.toFixed(6)).join(', ')}; to phase 7 ${toSet.map((v) => v.toFixed(5)).join(', ')} (want 1 ± 1 %), to bypassed ${toOff.map((v) => v.toFixed(4)).join(', ')} (want beyond 1 ± 10 %)`);
      return;
    }
    case 'row-ott': {
      record(tag("the learned pedal/key action inFxOtt (Toggle.Units ott) bypasses the OTT; the REVERB back on by inFxReverb"),
        is(ott, memo.ott) && ott.bypass === true && is(reverb, memo.reverb) && reverb.bypass === false && seated(a) && seated(b),
        `A ${JSON.stringify(a)}, B ${JSON.stringify(b)}`);
      held('the key held on the feed, slot B the keys slot');
      const mean = dc(toneAt(1), 'switched off by its kind: the tone at its own level');
      // The other unit still processes: the pulse rings at the REVERB's level. The bypassed tone's DC is exact,
      // so it is taken off before the tail is read.
      const t = rings("the REVERB still rings with the OTT's kind off (the tone's DC taken off)", s.map((c, ch) => c.map((v) => v - mean[ch])));
      const ratio = t.map((v, ch) => v / memo.tailSet?.[ch]);
      record(tag("the REVERB's tail at its level: as at phase 3"), ratio.every((v) => Math.abs(v - 1) <= 0.02), `tail RMS ratio to phase 3 ${ratio.map((v) => v.toFixed(4)).join(', ')} (want 1 ± 2 %)`);
      return;
    }
    case 'change-rate':
      return;
    case 'reopen-reverb': {
      record(tag('the reopen at 44.1 kHz keeps slot A [reverb] at level 1 and slot B [tone, ott] in order, every param and lamp'),
        seen?.rate === 44100 && a.length === 1 && is(reverb, memo.reverb) && reverb.bypass === false && param(reverb, 'reverbLevel', LEVEL_DEFAULT) === LEVEL_SET &&
        sameRow(a, seen?.plates) && JSON.stringify(b.map((u) => u.id)) === JSON.stringify([memo.tone, memo.ott]) && ott?.bypass === false &&
        Object.entries(OTT_SET).every(([k, v]) => param(ott, k, OTT_DEFAULT[k]) === v) && sameRow(b, seen?.platesB) && seated(a) && seated(b),
        `rate ${seen?.rate}, A ${JSON.stringify(a)}, B ${JSON.stringify(b)}`);
      const t = rings('the pulse rings at 44.1 kHz');
      // Per channel (`REOPEN_TAIL`), and the L/R balance (`REOPEN_LR`). OTT's TIME is checked on the feed
      // only: the steady DC that measures the OTT settles whatever TIME is.
      const ratio = t.map((v, ch) => v / memo.tailSet?.[ch]);
      const lr = (t[0] / t[1]) / (memo.tailSet?.[0] / memo.tailSet?.[1]);
      record(tag('the tail at the level set, L to L and R to R: its RMS as at 48 kHz'), ratio.every((v) => v >= REOPEN_TAIL[0] && v <= REOPEN_TAIL[1]),
        `tail RMS ratio to phase 3 ${ratio.map((v) => v.toFixed(4)).join(', ')} (want ${REOPEN_TAIL.map((v) => v.toFixed(3)).join('..')}; the default level reads 0.5)`);
      record(tag("the tail's L/R balance as at 48 kHz"), lr >= REOPEN_LR[0] && lr <= REOPEN_LR[1],
        `L/R ${(t[0] / t[1]).toFixed(4)} against ${(memo.tailSet?.[0] / memo.tailSet?.[1]).toFixed(4)} at phase 3: ${lr.toFixed(4)} (want ${REOPEN_LR.join('..')})`);
      return;
    }
    case 'reopen-ott': {
      held('the key held on the feed, slot B the keys slot');
      const mean = dc(toneAt(ottGain(TONE, OTT_SET)), 'the tone through the OTT as set, at 44.1 kHz');
      const ratio = mean.map((v, ch) => v / memo.ottSet?.[ch]);
      record(tag('the same level as at 48 kHz'), ratio.every((v) => Math.abs(v - 1) <= 0.01), `to phase 7 ${ratio.map((v) => v.toFixed(5)).join(', ')} (want 1 ± 1 %)`);
      return;
    }
    default:
      throw new Error(`no checks for ${name}`);
  }
}
