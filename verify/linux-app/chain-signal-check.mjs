// The pure comparators for `chain-signal.c`'s captures that more than one runner uses: the built-ins'
// waveform (`checkSignal`, chain-probe.mjs's default mode and appimage-chain.mjs's P1/P2/P7) and a CLAP
// fixture tone's GAIN (`toneGain`). No CLI, no rig: importing this file starts nothing.
import assert from 'node:assert/strict';

/** The capture rate `checkSignal` assumes: one second of stereo float32 at 48 kHz. */
const SIGNAL_RATE = 48000;

/**
 * One channel of a capture of the 0.1 input pulse against RING MOD (1500 Hz, level 0.5) and ECHO
 * (1/16 at 120 BPM = 125 ms, feedback 0, level 0.5) in either order. `phase` is `dry`, `ring-echo`,
 * `echo-ring`, `ring-bypassed` or `both-bypassed`; `dry` (an array, one entry per channel) keeps the
 * direct level measured on the `dry` phase, and every later phase is judged against it times `scale`
 * (a linear gain anywhere in the chain, LF Test Gain at 0.5 or 1.5 say; 1 when there is none), within
 * `level` relative (0.025 by default; a caller that knows its gains exactly passes a tighter one).
 * `repeatLevel` (opt-in; the default keeps chain-probe.mjs's debug comparator as it was) also judges the
 * echo repeat's own level: its least-squares fit to the predicted repeat shape, against the ECHO level
 * (0.5; none where no echo sounds) within `repeatLevel` relative. Without it the repeat is judged only by
 * the shape's RMS allowance, which a repeat 5 % off passes.
 * The 40 ms pulse's central 32 ms spans 48 carrier periods. At the 125 ms delay the carrier advances
 * exactly 187.5 periods: an echo after the ring copies the modulation, one ahead of the ring gets its
 * opposite. Both predictions use the phase actually measured in the direct pulse. Throws an
 * AssertionError naming the channel on a mismatch; answers the channel's measurements as one line, and hands
 * it to `onLine` first, once measured, so a log shows the numbers before the verdict on them.
 */
export function checkSignalChannel(pcm, ch, phase, dry, scale = 1, { level = 0.025, repeatLevel, onLine } = {}) {
  const RATE = SIGNAL_RATE;
  assert.equal(pcm.length, RATE * 2 * 4, 'one second of stereo float32');
  const gain = 0.5; // The insert defaults for ring level and echo level, with feedback set to zero.
  const ring = phase === 'ring-echo' || phase === 'echo-ring';
  const echo = ring || phase === 'ring-bypassed';
  const sign = phase === 'echo-ring' ? -1 : 1;
  const samples = Float32Array.from({ length: RATE }, (_, i) => pcm.readFloatLE((2 * i + ch) * 4));
  const peak = samples.reduce((m, v) => Math.max(m, Math.abs(v)), 0);
  assert(peak > 0.0001 && peak < 1, `${phase} ch ${ch + 1}: peak ${peak}`);
  const onset = samples.findIndex((v) => Math.abs(v) > peak * 0.1);
  const n = 1536;
  const start = onset + 192;
  assert(onset > 0 && start + n + 6000 <= RATE, `Invalid pulse onset ${onset}`);
  const direct = samples.subarray(start, start + n);
  const mean = direct.reduce((sum, v) => sum + v, 0) / n;
  if (phase === 'dry') dry[ch] = mean;
  const ref = dry[ch] * scale;
  assert(dry[ch] > 0.0001 && Math.abs(mean / ref - 1) < level,
    `dry gain changed: ${mean} vs ${ref}${scale === 1 ? '' : ` (${dry[ch]} × ${scale})`}, relative error ${(mean / ref - 1).toExponential(2)} (within ${level})`);
  let sin = 0, cos = 0;
  for (let i = 0; i < n; i++) {
    const angle = i * 2 * Math.PI * 1500 / RATE;
    sin += (direct[i] / ref - 1) * Math.sin(angle) * 2 / n;
    cos += (direct[i] / ref - 1) * Math.cos(angle) * 2 / n;
  }
  const depth = Math.hypot(sin, cos);
  assert(Math.abs(depth - (ring ? gain : 0)) < 0.025, `${phase}: 1500 Hz modulation depth ${depth}`);
  let directError = 0, repeatError = 0, oppositeError = 0, repeatDot = 0, shapeDot = 0, repeatSquares = 0;
  for (let i = 0; i < n; i++) {
    const angle = i * 2 * Math.PI * 1500 / RATE;
    const modulation = ring ? sin * Math.sin(angle) + cos * Math.cos(angle) : 0;
    directError += (direct[i] / ref - (1 + modulation)) ** 2;
    const expectedRepeat = echo ? gain * (1 + sign * modulation) : 0;
    const repeat = samples[start + i + 6000] / ref;
    repeatError += (repeat - expectedRepeat) ** 2;
    oppositeError += (repeat - gain * (1 - sign * modulation)) ** 2;
    const shape = 1 + sign * modulation;
    repeatDot += repeat * shape;
    shapeDot += shape * shape;
    repeatSquares += repeat * repeat;
  }
  const directRms = Math.sqrt(directError / n);
  const repeatRms = Math.sqrt(repeatError / n);
  const oppositeRms = ring ? Math.sqrt(oppositeError / n) : null;
  const outsidePeak = samples.reduce((m, v, i) => {
    const inside = (offset) => i >= onset + offset - 96 && i < onset + offset + RATE / 25 + 96;
    return inside(0) || (echo && inside(6000)) ? m : Math.max(m, Math.abs(v));
  }, 0) / ref;
  // The repeat's level: its fit to the predicted shape where an echo sounds (relative to the ECHO level),
  // its RMS against the direct where none does (a level of 0 has no relative error).
  const repeatFit = echo ? repeatDot / shapeDot : Math.sqrt(repeatSquares / n);
  const repeatOff = echo ? repeatFit / gain - 1 : repeatFit;
  const line = `${phase} ch ${ch + 1} dry=${mean.toFixed(5)} depth=${depth.toFixed(4)} directRms=${directRms.toFixed(4)} repeatRms=${repeatRms.toFixed(4)} oppositeRms=${oppositeRms?.toFixed(4) ?? '-'} outsidePeak=${outsidePeak.toFixed(4)}${
    repeatLevel === undefined ? '' : ` repeat=${repeatFit.toFixed(7)} (${echo ? `want ${gain}, relative error` : 'want none, level'} ${repeatOff.toExponential(2)})`}`;
  onLine?.(line);
  if (ring) assert(oppositeRms > 0.30, `${phase}: insufficient separation from the opposite order (${line})`);
  assert(directRms < 0.035 && repeatRms < 0.035 && outsidePeak < 0.025, `${phase}: monitor differs from the predicted waveform (${line})`);
  if (repeatLevel !== undefined) assert(Math.abs(repeatOff) <= repeatLevel, `${phase}: the echo repeat's level is off by ${repeatOff.toExponential(2)} (within ${repeatLevel}) (${line})`);
  return line;
}

/** Both channels in turn, each one's numbers logged before its verdict (chain-probe.mjs's log); the first
 * mismatch throws. */
export function checkSignal(pcm, phase, dry, scale = 1) {
  for (let ch = 0; ch < 2; ch++) checkSignalChannel(pcm, ch, phase, dry, scale, { onLine: console.log });
}

/**
 * LF Test Gain's GAIN from one of its `.tone` files (`unit-<id>.tone` in the profile's `tones`): the
 * BLTN header, version 1, four u32-prefixed strings (format, path, id, name), the u32-prefixed state, an
 * FNV-1a 64 of all before it. The fixture's state is GAIN as one little-endian f64.
 */
export function toneGain(bytes) {
  let at = 0;
  const take = (n) => {
    assert(at + n <= bytes.length, 'truncated tone');
    return bytes.subarray(at, (at += n));
  };
  const sized = () => take(take(4).readUInt32LE(0));
  assert.equal(take(4).toString('latin1'), 'BLTN');
  assert.equal(take(2).readUInt16LE(0), 1);
  const [format, , id] = [sized(), sized(), sized(), sized()].map((b) => b.toString('utf8'));
  const state = sized();
  let hash = 0xcbf29ce484222325n;
  for (const byte of bytes.subarray(0, at)) hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  assert.equal(take(8).readBigUInt64LE(0), hash, 'tone checksum');
  assert.equal(at, bytes.length, 'bytes after the checksum');
  assert.deepEqual([format, id, state.length], ['clap', 'dev.bleeploop.test-gain', 8]);
  return state.readDoubleLE(0);
}
