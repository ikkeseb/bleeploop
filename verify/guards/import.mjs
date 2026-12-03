// verify/guards/import.mjs — deterministic guard for src/session/session-schema.ts (validateSession,
// validateSessionPlugins: the slot tones engine mode's export names, and validateSessionRig: the v3 rig's
// per-unit tones).
// Imports the REAL session validator from the PURE schema module (Node TS type-stripping — import.ts
// itself statically imports engine/looper and is browser-only) so it cannot drift from the source.
// Asserts the export.ts session.json schema gate: a golden session round-trips, the formatVersion gate
// (missing = legacy v1, 1..3 accepted, newer rejected) and the meter it carries (v1 is 4/4, v2 and v3 name an
// offered meter in this build's beats; an archive `prepareStemArchive` writes for each offered meter reads
// back with its bars, as export and recovery write it, always format v3 with stereo Float32 stems), each
// stem's channels (2 in v3, 1 before it: `docs/unit-contract.md` §8), the 60 s grid, the largest legal
// archive round-tripping through the real importer (`readSessionArchive`, all of `importSession` but its
// hand-off to the looper) under the import's
// limits (`archive-limits.ts`, its `MAX_UNITS` held equal to the engine's), the importer's checks of
// session.json's size and each stem's header before a sample is decoded, which v3 files the build before
// v3 refuses as too large rather than as newer, the v3 rig's plugin-unit tones read back by unit in archive
// order (a unit without `state` none, an unknown kind skipped and reported, a malformed rig, a missing,
// oversize or shared entry refused: section O; a loading unit's empty name, a v1/v2 file's rig ignored, a
// slot past MAX_UNITS, a `plugins` mirror that disagrees with the rig: section P), every malformed shape throws descriptively, and
// volume clamp + legacy muted/state values normalize (a missing dubFeedback reads as 1, a missing pan as
// the centre), while invalid shapes reject. This is what SESSION IMPORT relies on to never hand looper.loadSession a payload that
// could corrupt the master grid.
// Run: node verify/guards/import.mjs
import { validateSession as validateWith, validateSessionPlugins, validateSessionRig } from '../../src/session/session-schema.ts';
import { prepareStemArchive, snapshotBars } from '../../src/session/stem-archive.ts';
import { MAX_ARCHIVE_ENTRIES, MAX_SESSION_JSON_BYTES, MAX_TONE_BYTES, MAX_UNITS, maxImportArchiveBytes } from '../../src/session/archive-limits.ts';
import { readSessionArchive } from '../../src/session/archive-read.ts';
import { prepareRigArchive } from '../../src/session/rig-archive.ts';
import { parseZip } from '../../src/session/unzip.ts';
import { makeZip } from '../../src/session/zip.ts';
import { decodeWav, encodeWav, readWavHeader } from '../../src/session/wav.ts';
import { MAX_LOOP_SECONDS, TRACK_COUNT } from '../../src/ui/state/looper-types.ts';
import { readFileSync } from 'node:fs';
import { TIME_SIGNATURES } from '../../src/platform/engine-wire.ts';
import { defaultFxStates } from '../../src/ui/state/fx-metadata.ts';
import { framesPerBar } from '../../src/ui/state/quantize.ts';

/** The validator as import.ts calls it, with the meters this build offers. */
const validateSession = (json) => validateWith(json, TIME_SIGNATURES);

let fails = 0,
  checks = 0;
function ok(name, cond, detail = '') {
  checks++;
  if (!cond) {
    fails++;
    console.log(`  FAIL  ${name}  ${detail}`);
  }
}
/** Assert the promise `fn()` rejects, optionally requiring `msgPart` in the error message. */
async function rejects(name, fn, msgPart = '') {
  checks++;
  try {
    await fn();
    fails++;
    console.log(`  FAIL  ${name}  (did not reject)`);
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    if (msgPart && !msg.includes(msgPart)) {
      fails++;
      console.log(`  FAIL  ${name}  (rejected, but "${msg}" lacks "${msgPart}")`);
    }
  }
}
/** A looper at `rate` that keeps what it is handed to load. */
function fakeSource(rate) {
  const loaded = [];
  return { loaded, sampleRate: () => rate, loadSession: async (payload) => void loaded.push(payload) };
}
/** `importSession` (`src/session/import.ts`) as it runs: the archive read by its real reading half at the
 * source's rate, the payload handed to the source's loadSession, the tones returned (here the `plugins`
 * list's; `unitTones` beside it on the result's `units`). */
async function importSession(bytes, source) {
  const { payload, tones, unitTones } = readSessionArchive(bytes, source.sampleRate(), TIME_SIGNATURES);
  await source.loadSession(payload);
  return Object.assign(tones, { units: unitTones });
}
/** Assert fn throws, optionally requiring `msgPart` in the error message. */
function throws(name, fn, msgPart = '') {
  checks++;
  try {
    fn();
    fails++;
    console.log(`  FAIL  ${name}  (did not throw)`);
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    if (msgPart && !msg.includes(msgPart)) {
      fails++;
      console.log(`  FAIL  ${name}  (threw, but "${msg}" lacks "${msgPart}")`);
    }
  }
}

const MASTER = 176400; // 2 bars @ 120bpm, 44.1k — an exact whole-bar integer frame count
const fx5 = () =>
  [
    { bypassed: true, params: { cutoff: 1200, q: 2 } },
    { bypassed: true, params: { semitones: 0 } },
    { bypassed: false, params: { rate: 1 } },
    { bypassed: true, params: { time: 1, feedback: 0.4, mix: 0.3 } },
    { bypassed: true, params: { amount: 0.3 } },
  ];
/** A fresh golden session (the exact shape export.ts writes) — mutate per case. */
const golden = () => ({
  app: 'BleepLoop',
  exported: '2026-07-10T12:00:00.000Z',
  bpm: 120,
  bars: 2,
  masterLengthFrames: MASTER,
  sampleRate: 44100,
  tracks: [
    { track: 1, file: 'lf-track1.wav', volume: 1, muted: false, reversed: true, frames: MASTER, fx: fx5() },
    { track: 3, file: 'lf-track3.wav', volume: 0.5, muted: true, reversed: false, frames: MASTER, fx: fx5() },
  ],
  master: { file: 'lf-master.wav', kind: 'wet-engine', level: 0.75 },
});

/** Rewrite the three grid fields + per-track frame declarations as one internally-consistent grid. */
function setGrid(session, { bpm = session.bpm, bars = session.bars, sampleRate = session.sampleRate } = {}) {
  session.bpm = bpm;
  session.bars = bars;
  session.sampleRate = sampleRate;
  session.masterLengthFrames = bars * framesPerBar(bpm, sampleRate);
  for (const track of session.tracks) track.frames = session.masterLengthFrames;
  return session;
}

// ---- A. golden session passes + round-trips every consumed field ----
{
  const out = validateSession(golden());
  ok('A.bpm round-trips', out.bpm === 120, String(out.bpm));
  ok('A.bars round-trips', out.bars === 2, String(out.bars));
  ok('A.masterLengthFrames round-trips', out.masterLengthFrames === MASTER, String(out.masterLengthFrames));
  ok('A.sampleRate round-trips', out.sampleRate === 44100, String(out.sampleRate));
  ok('A.two tracks', out.tracks.length === 2, String(out.tracks.length));
  ok('A.track numbers round-trip', out.tracks[0].track === 1 && out.tracks[1].track === 3);
  ok('A.files round-trip', out.tracks[0].file === 'lf-track1.wav' && out.tracks[1].file === 'lf-track3.wav');
  ok('A.volume round-trips (in range)', out.tracks[0].volume === 1 && out.tracks[1].volume === 0.5);
  ok('A.muted round-trips', out.tracks[0].muted === false && out.tracks[1].muted === true);
  ok('A.reversed round-trips', out.tracks[0].reversed === true && out.tracks[1].reversed === false);
  ok('A.frames round-trip', out.tracks.every((t) => t.frames === MASTER));
  ok('A.fx is 5 entries each', out.tracks.every((t) => t.fx.length === 5));
  ok('A.fx values round-trip', out.tracks[0].fx[0].params.cutoff === 1200 && out.tracks[0].fx[2].bypassed === false);
  // Normalization returns fresh objects — mutating the output must not touch the input (deep copy).
  const input = golden();
  const parsed = validateSession(input);
  parsed.tracks[0].fx[0].params.cutoff = 999;
  ok('A.fx params deep-copied', input.tracks[0].fx[0].params.cutoff === 1200);
  ok('A.export shape with master.level validates', out.tracks.length === 2);
}

// ---- A2. per-track playback state is preserved and legacy capture state normalizes safely ----
// Missing state is a pre-state archive and therefore PLAYING. OVERDUBBING archives contain only the
// last committed loop, so they resume as PLAYING rather than reviving an impossible capture state.
{
  const s = golden();
  s.tracks[0].state = 'PLAYING';
  s.tracks[1].state = 'STOPPED';
  const out = validateSession(s);
  ok('A2.PLAYING state round-trips', out.tracks[0].state === 'PLAYING', out.tracks[0].state);
  ok('A2.STOPPED state round-trips', out.tracks[1].state === 'STOPPED', out.tracks[1].state);
  ok('A2.missing legacy state defaults PLAYING', validateSession(golden()).tracks.every((track) => track.state === 'PLAYING'));
  const overdubbing = golden();
  overdubbing.tracks[0].state = 'OVERDUBBING';
  ok('A2.OVERDUBBING normalizes PLAYING', validateSession(overdubbing).tracks[0].state === 'PLAYING');
}
for (const state of ['RECORDING', 'EMPTY', 'paused', 1, null]) {
  throws(`A2.invalid state ${JSON.stringify(state)} rejects`, () => {
    const s = golden();
    s.tracks[0].state = state;
    validateSession(s);
  }, 'state must be PLAYING, OVERDUBBING or STOPPED');
}

// ---- A3. formatVersion gate: missing = legacy v1, 1..3 accepted, an integer > 3 rejected, garbage rejected ----
{
  const legacy = golden(); // no formatVersion/reversed — every pre-versioning export still imports as v1
  for (const track of legacy.tracks) delete track.reversed;
  const legacyOut = validateSession(legacy);
  ok('A3.missing formatVersion accepts (legacy v1)', legacyOut.tracks.length === 2, String(legacyOut.tracks.length));
  ok('A3.missing reversed defaults false', legacyOut.tracks.every((track) => track.reversed === false));
  ok('A3.formatVersion 1 accepts', validateSession({ ...golden(), formatVersion: 1 }).bpm === 120);
}
/** `golden()` as format v3 writes it: its meter named, its stems' two channels said. */
const goldenV3 = () => {
  const s = { ...golden(), formatVersion: 3, meter: { num: 4, den: 4, beats: 4 } };
  for (const t of s.tracks) t.channels = 2;
  return s;
};
ok('A3.formatVersion 3 accepts (it names its meter, its stems two channels)', validateSession(goldenV3()).bpm === 120);
throws('A3.formatVersion 4 rejects with the newer-version message',
  () => validateSession({ ...golden(), formatVersion: 4 }), 'This session was exported by a newer version of BleepLoop (format v4). Update BleepLoop to open it.');
throws('A3.formatVersion 99 rejects with newer-version message',
  () => validateSession({ ...golden(), formatVersion: 99 }), 'newer version of BleepLoop');
throws('A3.non-integer formatVersion rejected as invalid',
  () => validateSession({ ...golden(), formatVersion: 1.5 }), 'positive integer');
throws('A3.zero formatVersion rejected as invalid',
  () => validateSession({ ...golden(), formatVersion: 0 }), 'positive integer');
throws('A3.string formatVersion rejected as invalid',
  () => validateSession({ ...golden(), formatVersion: 'one' }), 'positive integer');

// ---- A4. the meter: v1 is 4/4, v2 names an offered meter in this build's beats, the bars count in it ----
const meterOf = (num, den) => TIME_SIGNATURES.find((m) => m.num === num && m.den === den);
/** `ok` on what `json` validates to, a refusal failing the check instead of the guard. */
function reads(name, json, cond) {
  let out;
  try {
    out = validateSession(json);
  } catch (e) {
    return ok(name, false, e instanceof Error ? e.message : String(e));
  }
  ok(name, cond(out), JSON.stringify([out.meter, out.bars, out.masterLengthFrames]));
}
/** A v2 session in `meter` (a wire `TimeSignature`), its grid `bars` of it at 120 BPM / 48 kHz. */
function inMeter(meter, bars = 3) {
  const s = golden();
  s.formatVersion = 2;
  s.meter = { ...meter };
  s.bpm = 120;
  s.bars = bars;
  s.sampleRate = 48000;
  s.masterLengthFrames = bars * framesPerBar(120, 48000, meter.beats);
  for (const track of s.tracks) track.frames = s.masterLengthFrames;
  return s;
}
reads('A4.v1 without a meter reads 4/4', golden(), (out) => out.meter === meterOf(4, 4));
reads('A4.v1 naming 4/4 reads 4/4', { ...golden(), formatVersion: 1, meter: { num: 4, den: 4, beats: 4 } }, (out) => out.meter === meterOf(4, 4));
for (const m of TIME_SIGNATURES) {
  reads(`A4.v2 ${m.num}/${m.den} reads its meter and 3 bars of it`, inMeter(m), (out) => out.meter === m && out.bars === 3);
}
// 2 bars of 3/4 at 120 / 48 kHz are 144000 frames: not 2 bars of 4/4 (192000), and 6/8's 2 bars at a dotted
// 120 are one 4/4 bar: the frames check reads the meter's bars.
reads('A4.the frames check counts the meter (3/4)', inMeter(meterOf(3, 4), 2), (out) => out.masterLengthFrames === 144000);
reads('A4.the frames check counts the meter (6/8)', inMeter(meterOf(6, 8), 2), (out) => out.masterLengthFrames === 96000);
throws('A4.v2 without a meter rejects', () => {
  const s = inMeter(meterOf(6, 8));
  delete s.meter;
  validateSession(s);
}, 'has none');
throws('A4.v1 carrying 3/4 rejects', () => validateSession({ ...inMeter(meterOf(3, 4)), formatVersion: 1 }), 'format v1 session is 4/4');
throws('A4.missing formatVersion carrying 6/8 rejects', () => {
  const s = inMeter(meterOf(6, 8));
  delete s.formatVersion;
  validateSession(s);
}, 'format v1 session is 4/4');
throws('A4.6/8 counted in another beat rejects, naming the reading', () => validateSession({ ...inMeter(meterOf(6, 8)), meter: { num: 6, den: 8, beats: 6 } }), 'counts 6/8 in 6 beats a bar');
throws('A4.a meter with no beats rejects', () => validateSession({ ...inMeter(meterOf(3, 4)), meter: { num: 3, den: 4 } }), 'counts 3/4 in undefined');
throws('A4.an unoffered meter rejects', () => validateSession({ ...inMeter(meterOf(4, 4)), meter: { num: 7, den: 8, beats: 7 } }), 'not a time signature this build offers');
throws('A4.a meter that is not an object rejects', () => validateSession({ ...inMeter(meterOf(4, 4)), meter: '6/8' }), 'meter must be an object');
throws('A4.v2 6/8 bars that are 4/4 bars reject', () => {
  const s = inMeter(meterOf(6, 8), 2);
  s.masterLengthFrames = 2 * framesPerBar(120, 48000);
  for (const track of s.tracks) track.frames = s.masterLengthFrames;
  validateSession(s);
}, 'grid expects 96000 frames');

// ---- A5. what export and recovery write reads back: every offered meter, odd bar counts ----
// `prepareStemArchive` is the session.json both write (recovery in its worker); `snapshotBars` their bars.
for (const meter of TIME_SIGNATURES) {
  for (const bars of [1, 3, 5]) {
    const rate = 48000;
    const bpm = 97;
    const frames = bars * framesPerBar(bpm, rate, meter.beats);
    const snap = { sampleRate: rate, masterLengthFrames: frames, bpm, meter, tracks: [
      { index: 0, pcm: [new Float32Array(frames), new Float32Array(frames)], volume: 1, muted: false, reversed: false, state: 'PLAYING', fx: defaultFxStates() },
    ] };
    const name = `A5.${meter.num}/${meter.den} x${bars}`;
    ok(`${name} snapshotBars counts the meter`, snapshotBars(snap) === bars, String(snapshotBars(snap)));
    const { session } = prepareStemArchive(snap, { bpm, bars: snapshotBars(snap) }, 'lf');
    ok(`${name} writes v3`, session.formatVersion === 3, String(session.formatVersion));
    ok(`${name} names the meter, 4/4 too`, JSON.stringify(session.meter) === JSON.stringify({ num: meter.num, den: meter.den, beats: meter.beats }), JSON.stringify(session.meter));
    ok(`${name} names its stems' two channels`, session.tracks.every((t) => t.channels === 2), JSON.stringify(session.tracks.map((t) => t.channels)));
    reads(`${name} reads back`, JSON.parse(JSON.stringify(session)), (out) => out.meter === meter && out.bars === bars && out.masterLengthFrames === frames);
  }
}

// ---- B. app tag gate ----
throws('B.wrong app tag', () => validateSession({ ...golden(), app: 'NotBleepLoop' }), 'app tag');
ok('B.the earlier app name still imports', validateSession({ ...golden(), app: 'LoopForge' }).tracks.length > 0);
throws('B.missing app tag', () => {
  const s = golden();
  delete s.app;
  validateSession(s);
}, 'app tag');
throws('B.not an object', () => validateSession('BleepLoop'), 'not a JSON object');
throws('B.null', () => validateSession(null), 'not a JSON object');

// ---- C. masterLengthFrames: missing / mis-typed / non-integer / non-positive ----
throws('C.missing masterLengthFrames', () => {
  const s = golden();
  delete s.masterLengthFrames;
  validateSession(s);
}, 'masterLengthFrames');
throws('C.string masterLengthFrames', () => validateSession({ ...golden(), masterLengthFrames: '176400' }), 'masterLengthFrames');
throws('C.float masterLengthFrames', () => validateSession({ ...golden(), masterLengthFrames: 176400.5 }), 'positive integer');
throws('C.zero masterLengthFrames', () => validateSession({ ...golden(), masterLengthFrames: 0 }), 'positive integer');
throws('C.negative masterLengthFrames', () => validateSession({ ...golden(), masterLengthFrames: -1 }), 'positive integer');
throws('C.missing bpm', () => {
  const s = golden();
  delete s.bpm;
  validateSession(s);
}, 'bpm');
throws('C.missing sampleRate', () => {
  const s = golden();
  delete s.sampleRate;
  validateSession(s);
}, 'sampleRate');
throws('C.missing bars', () => {
  const s = golden();
  delete s.bars;
  validateSession(s);
}, 'bars');
throws('C.zero bars', () => validateSession({ ...golden(), bars: 0 }), 'positive integer');
throws('C.float bars', () => validateSession({ ...golden(), bars: 1.5 }), 'positive integer');
throws('C.zero sampleRate', () => validateSession({ ...golden(), sampleRate: 0 }), 'positive integer');
throws('C.float sampleRate', () => validateSession({ ...golden(), sampleRate: 44100.5 }), 'positive integer');
throws('C.bpm contradicts bars/master frames', () => {
  const s = golden();
  s.bpm = 121;
  validateSession(s);
}, 'grid expects');
throws('C.bars contradict bpm/master frames', () => {
  const s = golden();
  s.bars = 3;
  validateSession(s);
}, 'grid expects');
throws('C.sampleRate contradicts bpm/master frames', () => {
  const s = golden();
  s.sampleRate = 48000;
  validateSession(s);
}, 'grid expects');

// ---- D. track list shape: empty / >5 / duplicate numbers / out-of-range numbers ----
throws('D.empty tracks', () => validateSession({ ...golden(), tracks: [] }), 'need 1..5');
throws('D.tracks not an array', () => validateSession({ ...golden(), tracks: 'nope' }), 'tracks');
throws('D.six tracks', () => {
  const s = golden();
  s.tracks = [1, 2, 3, 4, 5, 6].map((n) => ({ track: n, file: `t${n}.wav`, volume: 1, muted: false, frames: MASTER, fx: fx5() }));
  validateSession(s);
}, 'need 1..5');
throws('D.duplicate track numbers', () => {
  const s = golden();
  s.tracks[1].track = 1;
  validateSession(s);
}, 'duplicate track number');
throws('D.duplicate stem files', () => {
  const s = golden();
  s.tracks[1].file = s.tracks[0].file;
  validateSession(s);
}, 'multiple tracks reference');
throws('D.track 6', () => {
  const s = golden();
  s.tracks[1].track = 6;
  validateSession(s);
}, 'integer 1..5');
throws('D.track 0', () => {
  const s = golden();
  s.tracks[0].track = 0;
  validateSession(s);
}, 'integer 1..5');
throws('D.float track number', () => {
  const s = golden();
  s.tracks[0].track = 1.5;
  validateSession(s);
}, 'integer 1..5');

// ---- E. per-track frames must equal masterLengthFrames ----
throws('E.frames mismatch', () => {
  const s = golden();
  s.tracks[1].frames = MASTER - 1;
  validateSession(s);
}, 'masterLengthFrames');
throws('E.frames missing', () => {
  const s = golden();
  delete s.tracks[0].frames;
  validateSession(s);
}, 'frames');
throws('E.file missing', () => {
  const s = golden();
  delete s.tracks[0].file;
  validateSession(s);
}, 'file');

// ---- F. fx: exactly 5 entries of { bypassed: boolean, params: object } ----
throws('F.4-entry fx', () => {
  const s = golden();
  s.tracks[0].fx = fx5().slice(0, 4);
  validateSession(s);
}, 'exactly 5');
throws('F.6-entry fx', () => {
  const s = golden();
  s.tracks[0].fx = [...fx5(), { bypassed: true, params: {} }];
  validateSession(s);
}, 'exactly 5');
throws('F.fx missing', () => {
  const s = golden();
  delete s.tracks[0].fx;
  validateSession(s);
}, 'exactly 5');
throws('F.fx bypassed not boolean', () => {
  const s = golden();
  s.tracks[0].fx[2].bypassed = 'yes';
  validateSession(s);
}, 'bypassed');
throws('F.fx params not object', () => {
  const s = golden();
  s.tracks[0].fx[3].params = 42;
  validateSession(s);
}, 'params');
throws('F.fx params array', () => {
  const s = golden();
  s.tracks[0].fx[3].params = [1, 2];
  validateSession(s);
}, 'params');
// Param VALUES are validated too (review fix): a non-finite or non-number value would otherwise
// blow up inside loadSession's mutation loop and leave a half-loaded state.
throws('F.fx param value Infinity', () => {
  const s = golden();
  s.tracks[0].fx[0].params.cutoff = Infinity; // what JSON.parse gives for a hand-edited 1e999
  validateSession(s);
}, 'finite number');
throws('F.fx param value string', () => {
  const s = golden();
  s.tracks[0].fx[0].params.cutoff = 'hello';
  validateSession(s);
}, 'finite number');
throws('F.fx param value null', () => {
  const s = golden();
  s.tracks[0].fx[2].params.rate = null;
  validateSession(s);
}, 'finite number');
throws('F.fx missing exact param key', () => {
  const s = golden();
  delete s.tracks[0].fx[0].params.q;
  validateSession(s);
}, 'missing "q"');
throws('F.fx unknown param key', () => {
  const s = golden();
  s.tracks[0].fx[4].params.decay = 2.6;
  validateSession(s);
}, 'unknown key "decay"');

for (const [name, fxIndex, key, value, message] of [
  ['cutoff below range', 0, 'cutoff', -1, 'outside 120..14000'],
  ['q below range', 0, 'q', -50, 'outside 0.1..14'],
  ['pitch above range', 1, 'semitones', 13, 'outside -12..12'],
  ['pitch non-integer', 1, 'semitones', 0.5, 'must be an integer'],
  ['stutter choice non-integer', 2, 'rate', 1.5, 'must be an integer'],
  ['delay choice above range', 3, 'time', 4, 'outside 0..3'],
  ['delay feedback above range', 3, 'feedback', 0.96, 'outside 0..0.95'],
  ['delay mix below range', 3, 'mix', -0.01, 'outside 0..1'],
  ['reverb amount above range', 4, 'amount', 1.01, 'outside 0..1'],
]) {
  throws(`F.fx ${name}`, () => {
    const s = golden();
    s.tracks[0].fx[fxIndex].params[key] = value;
    validateSession(s);
  }, message);
}

// ---- F2. bpm range: mirror the clock's [40,300] integer contract (review fix) ----
// A clamped/rounded bpm would recover the WRONG bar count from the frame math with no error.
throws('F2.bpm 350 rejected', () => {
  const s = golden();
  s.bpm = 350;
  validateSession(s);
}, '40..300');
throws('F2.bpm 30 rejected', () => {
  const s = golden();
  s.bpm = 30;
  validateSession(s);
}, '40..300');
throws('F2.bpm non-integer rejected', () => {
  const s = golden();
  s.bpm = 120.5;
  validateSession(s);
}, '40..300');
{
  const s = setGrid(golden(), { bpm: 40 });
  ok('F2.bpm 40 (edge) passes', validateSession(s).bpm === 40);
  const s2 = setGrid(golden(), { bpm: 300 });
  ok('F2.bpm 300 (edge) passes', validateSession(s2).bpm === 300);
}

// ---- G. normalization: volume clamps; muted accepts boolean, legacy 0/1, missing only ----
{
  const s = golden();
  s.tracks[0].volume = 9;
  s.tracks[1].volume = -2;
  const out = validateSession(s);
  ok('G.volume 9 clamps to 1.5', out.tracks[0].volume === 1.5, String(out.tracks[0].volume));
  ok('G.volume -2 clamps to 0', out.tracks[1].volume === 0, String(out.tracks[1].volume));
}
throws('G.volume mis-typed still rejects', () => {
  const s = golden();
  s.tracks[0].volume = 'loud';
  validateSession(s);
}, 'volume');
{
  const s = golden();
  s.tracks[0].muted = 1;
  s.tracks[1].muted = 0;
  const out = validateSession(s);
  ok('G.muted 1 coerces to true', out.tracks[0].muted === true, String(out.tracks[0].muted));
  ok('G.muted 0 coerces to false', out.tracks[1].muted === false, String(out.tracks[1].muted));
  const s2 = golden();
  delete s2.tracks[0].muted;
  ok('G.muted missing coerces to false', validateSession(s2).tracks[0].muted === false);
}
throws('G.muted string false rejects', () => {
  const s = golden();
  s.tracks[0].muted = 'false';
  validateSession(s);
}, 'boolean or 0/1');
throws('G.muted numeric 2 rejects', () => {
  const s = golden();
  s.tracks[0].muted = 2;
  validateSession(s);
}, 'boolean or 0/1');
throws('G.reversed non-boolean rejects', () => {
  const s = golden();
  s.tracks[0].reversed = 1;
  validateSession(s);
}, 'reversed must be a boolean');

// ── H: the slot tones (`plugins`) ───────────────────────────────────────────────────────────────────
const amp = { slot: 'A', format: 'vst3', path: 'C:\\VST3\\Amp.vst3', id: 'abc', name: 'Amp', file: 'lf-tone-slot-a.bin' };
const withPlugins = (plugins) => ({ ...golden(), plugins });
const trackFiles = golden().tracks.map((t) => t.file);
ok('H.no plugins field: no tones (older exports, recoveries)', validateSessionPlugins(golden(), trackFiles).length === 0);
{
  const parsed = validateSessionPlugins(withPlugins([amp, { ...amp, slot: 'B', format: 'clap', file: 'lf-tone-slot-b.bin' }]), trackFiles);
  ok('H.two slots parse, A → 0 and B → 1', parsed.length === 2 && parsed[0].slot === 0 && parsed[1].slot === 1 && parsed[1].format === 'clap');
  ok('H.the identity and file come through', parsed[0].path === amp.path && parsed[0].id === 'abc' && parsed[0].name === 'Amp' && parsed[0].file === amp.file);
}
ok('H.validateSession ignores plugins (an older build imports the loops)', validateSession(withPlugins([amp])).tracks.length === 2);
throws('H.plugins not an array rejects', () => validateSessionPlugins(withPlugins({}), trackFiles), 'must be an array');
throws('H.a slot other than A/B rejects', () => validateSessionPlugins(withPlugins([{ ...amp, slot: 0 }]), trackFiles), '"A" or "B"');
throws('H.a slot listed twice rejects', () => validateSessionPlugins(withPlugins([amp, { ...amp, file: 'x.bin' }]), trackFiles), 'listed twice');
{
  const parsed = validateSessionPlugins(withPlugins([{ ...amp, format: 'vst2', path: 'C:\\VST2\\Amp.dll' }]), trackFiles);
  ok('H.a vst2 plugin parses', parsed.length === 1 && parsed[0].format === 'vst2' && parsed[0].path === 'C:\\VST2\\Amp.dll');
}
throws('H.an unknown format rejects', () => validateSessionPlugins(withPlugins([{ ...amp, format: 'au' }]), trackFiles), '"clap", "vst3" or "vst2"');
throws('H.vst2 spelled in capitals is not a format', () => validateSessionPlugins(withPlugins([{ ...amp, format: 'VST2' }]), trackFiles), '"clap", "vst3" or "vst2"');
throws('H.a missing file rejects', () => validateSessionPlugins(withPlugins([{ ...amp, file: undefined }]), trackFiles), 'file missing');
throws('H.an empty id rejects', () => validateSessionPlugins(withPlugins([{ ...amp, id: '' }]), trackFiles), 'id missing');
throws('H.a tone file that is a stem rejects', () => validateSessionPlugins(withPlugins([{ ...amp, file: 'lf-track1.wav' }]), trackFiles), 'already another entry');
throws('H.two slots sharing a tone file reject', () =>
  validateSessionPlugins(withPlugins([amp, { ...amp, slot: 'B' }]), trackFiles), 'already another entry');

// ── I: DUB FEEDBACK (engine mode's lane setting): missing = 1 (every earlier export), clamps to 0..1 ──
{
  const out = validateSession(golden());
  ok('I.missing dubFeedback reads as 1 (a plain sum)', out.tracks.every((t) => t.dubFeedback === 1));
  const s = golden();
  s.tracks[0].dubFeedback = 0.4;
  s.tracks[1].dubFeedback = 0;
  const kept = validateSession(s);
  ok('I.dubFeedback round-trips', kept.tracks[0].dubFeedback === 0.4 && kept.tracks[1].dubFeedback === 0);
  s.tracks[0].dubFeedback = 3;
  s.tracks[1].dubFeedback = -1;
  const clamped = validateSession(s);
  ok('I.dubFeedback clamps to 0..1', clamped.tracks[0].dubFeedback === 1 && clamped.tracks[1].dubFeedback === 0);
}
throws('I.dubFeedback mis-typed rejects', () => {
  const s = golden();
  s.tracks[0].dubFeedback = 'half';
  validateSession(s);
}, 'dubFeedback must be a number');

// ── J: pan (engine mode's lane setting, formatVersion 1 unchanged): missing = 0 (every export before it,
// the centre), clamps to -1..1, a non-number rejects ──
{
  const out = validateSession(golden());
  ok('J.missing pan reads as 0 (the centre: a legacy session imports centred)', out.tracks.every((t) => Object.is(t.pan, 0)), JSON.stringify(out.tracks.map((t) => t.pan)));
  const s = golden();
  s.tracks[0].pan = -0.3;
  s.tracks[1].pan = 1;
  const kept = validateSession(s);
  ok('J.pan round-trips', kept.tracks[0].pan === -0.3 && kept.tracks[1].pan === 1, JSON.stringify(kept.tracks.map((t) => t.pan)));
  s.tracks[0].pan = -4;
  s.tracks[1].pan = 2.5;
  const clamped = validateSession(s);
  ok('J.pan clamps to -1..1', clamped.tracks[0].pan === -1 && clamped.tracks[1].pan === 1, JSON.stringify(clamped.tracks.map((t) => t.pan)));
  s.tracks[0].pan = -0;
  ok('J.a pan of -0 reads as the centre, 0', Object.is(validateSession(s).tracks[0].pan, 0));
}
for (const [what, bad] of [['a string', '-0.3'], ['null', null], ['a boolean', true], ['an object', { pan: 0 }]]) {
  throws(`J.pan as ${what} rejects`, () => {
    const s = golden();
    s.tracks[1].pan = bad;
    validateSession(s);
  }, 'pan must be a number');
}

// ---- K. a stem's channels: v3 says two (absent or 1 refused), before v3 one (absent reads 1, 2 refused) ----
{
  const v3 = goldenV3;
  ok('K.v3 saying two channels reads two', validateSession(v3()).tracks.every((t) => t.channels === 2));
  throws('K.a v3 track without channels rejects', () => {
    const s = v3();
    delete s.tracks[1].channels;
    validateSession(s);
  }, 'track 3 channels must be 2 (a format v3 stem is stereo), got undefined');
  throws('K.a v3 track of one channel rejects', () => {
    const s = v3();
    s.tracks[0].channels = 1;
    validateSession(s);
  }, 'track 1 channels must be 2 (a format v3 stem is stereo), got 1');
  ok('K.v1 without channels reads one', validateSession(golden()).tracks.every((t) => t.channels === 1));
  const v1 = golden();
  v1.tracks[0].channels = 1;
  ok('K.v1 naming one channel reads one', validateSession(v1).tracks[0].channels === 1);
  for (const fv of [1, 2]) {
    throws(`K.a v${fv} stem of two channels rejects`, () => {
      const s = fv === 1 ? golden() : inMeter(meterOf(3, 4));
      s.tracks[0].channels = 2;
      validateSession(s);
    }, `a format v${fv} stem is mono`);
  }
  for (const bad of [0, 3, '2', null, 1.5]) {
    throws(`K.v3 channels ${JSON.stringify(bad)} rejects`, () => {
      const s = v3();
      s.tracks[1].channels = bad;
      validateSession(s);
    }, 'channels must be 2');
    throws(`K.v1 channels ${JSON.stringify(bad)} rejects`, () => {
      const s = golden();
      s.tracks[1].channels = bad;
      validateSession(s);
    }, 'channels must be 1');
  }
}

// ---- L. the largest legal archive (`docs/unit-contract.md` §8): five 60 s stereo stems at 48 kHz, the
// PCM16 master and a tone of the largest size per unit, written as export writes it, through the real
// importer (`importSession`) under its limits, every stem delivered bit for bit ----
const bytesOf = (a) => new Uint8Array(a.buffer, a.byteOffset, a.byteLength);
const sameBits = (a, b) => a.length === b.length && Buffer.compare(bytesOf(a), bytesOf(b)) === 0;
/** The size of the largest v3 archive (L's), for N. */
let largestV3 = 0;
{
  const api = readFileSync(new URL('../../src-tauri/crates/lf-engine/src/api.rs', import.meta.url), 'utf8');
  const engineUnits = Number(/pub const MAX_UNITS: usize = (\d+);/.exec(api)?.[1]);
  ok('L.MAX_UNITS is the engine\'s', engineUnits === MAX_UNITS, `${engineUnits} vs ${MAX_UNITS}`);
  const rate = 48000;
  const frames = MAX_LOOP_SECONDS * rate;
  const bpm = 120;
  const meter = meterOf(4, 4);
  const bars = frames / framesPerBar(bpm, rate, meter.beats);
  // Each side its own: track 1 `[x, -x]`, the rest unalike sides, every sample distinct from its neighbour.
  const side = (k, c) => {
    const out = new Float32Array(frames);
    const sign = k === 0 && c === 1 ? -1 : 1;
    const step = 0.001 + 0.0003 * (k === 0 ? 0 : c + 2 * k);
    for (let f = 0; f < frames; f++) out[f] = sign * 0.5 * Math.sin((f + 1) * step);
    return out;
  };
  const tracks = Array.from({ length: TRACK_COUNT }, (_, k) => ({
    index: k, pcm: [side(k, 0), side(k, 1)], volume: 1, muted: false, reversed: false, state: 'PLAYING', fx: defaultFxStates(),
  }));
  const snap = { sampleRate: rate, masterLengthFrames: frames, bpm, meter, tracks };
  const { entries, session } = prepareStemArchive(snap, { bpm, bars }, 'lf');
  entries.push({ name: 'lf-master.wav', data: encodeWav([tracks[1].pcm[0], tracks[1].pcm[1]], rate) });
  // Sixteen tones of the largest size, each its own bytes; slots A and B name two of them.
  const toneNames = Array.from({ length: 2 * MAX_UNITS }, (_, k) => `lf-unit-${k + 1}.tone`);
  const toneOf = (k) => new Uint8Array(MAX_TONE_BYTES).fill(k + 1);
  toneNames.forEach((name, k) => entries.push({ name, data: toneOf(k) }));
  const plugin = (slot, file) => ({ slot, format: 'vst3', path: `C:\\VST3\\${slot}.vst3`, id: slot, name: slot, file });
  const plugins = [plugin('A', toneNames[0]), plugin('B', toneNames[MAX_UNITS])];
  // The rig names every tone, one plugin unit each (unit k + 1); the mirror shares two of its entries.
  const rigUnits = (s) => Array.from({ length: MAX_UNITS }, (_, j) => {
    const k = s * MAX_UNITS + j;
    const { format, path, id, name } = plugin(s === 0 ? 'A' : 'B', '');
    return { id: k + 1, kind: 'plugin', bypass: false, state: toneNames[k], plugin: { format, path, id, name } };
  });
  const rig = { noteTarget: 'A', slots: [{ slot: 'A', input: null, volume: 1, units: rigUnits(0) }, { slot: 'B', input: null, volume: 1, units: rigUnits(1) }] };
  entries.push({ name: 'lf-session.json', data: new TextEncoder().encode(JSON.stringify({ ...session, master: { file: 'lf-master.wav', kind: 'wet-engine', level: 1 }, plugins, rig }, null, 2)) });
  const zip = makeZip(entries);
  largestV3 = zip.byteLength;
  const limit = maxImportArchiveBytes(rate);
  ok('L.the largest archive fits the import limit', zip.byteLength <= limit, `${zip.byteLength} > ${limit}`);
  ok('L.and the limit is that archive, not far more (within the zip overhead)', limit - zip.byteLength < 1 << 20, `${limit - zip.byteLength} bytes spare`);
  ok('L.it holds the most entries', entries.length === MAX_ARCHIVE_ENTRIES, `${entries.length} vs ${MAX_ARCHIVE_ENTRIES}`);
  const source = fakeSource(rate);
  let tones = [];
  try {
    tones = await importSession(zip, source);
  } catch (e) {
    ok('L.the importer takes the largest archive', false, e instanceof Error ? e.message : String(e));
  }
  const load = source.loaded[0];
  ok('L.the importer loads it once, the grid as written', source.loaded.length === 1 && load.masterLengthFrames === frames && load.bars === bars && load.bpm === bpm, JSON.stringify(load && [load.bpm, load.bars, load.masterLengthFrames]));
  ok('L.five tracks are delivered', load?.tracks.length === TRACK_COUNT, String(load?.tracks.length));
  for (const [k, want] of tracks.entries()) {
    const got = load?.tracks.find((t) => t.index === k);
    ok(`L.track ${k + 1} is delivered as two channels, each side bit for bit`, got?.pcm.length === 2 && sameBits(got.pcm[0], want.pcm[0]) && sameBits(got.pcm[1], want.pcm[1]));
  }
  ok('L.the slots\' tones come back, each its own bytes', tones.length === 2
    && tones[0].slot === 0 && sameBits(tones[0].bytes, toneOf(0)) && tones[1].slot === 1 && sameBits(tones[1].bytes, toneOf(MAX_UNITS)),
    JSON.stringify(tones.map((t) => [t.slot, t.bytes.byteLength, t.bytes[0]])));
  const units = tones.units ?? [];
  ok('L.the rig\'s sixteen unit tones come back by unit, in archive order, each its own bytes', units.length === 2 * MAX_UNITS
    && units.every((t, k) => t.unit === k + 1 && t.slot === (k < MAX_UNITS ? 0 : 1) && sameBits(t.bytes, toneOf(k))),
    JSON.stringify(units.map((t) => [t.slot, t.unit, t.bytes.byteLength, t.bytes[0]])));
  const back = parseZip(zip, MAX_ARCHIVE_ENTRIES);
  ok('L.every entry reads back', back.length === entries.length, String(back.length));
  const backTones = back.filter((e) => e.name.endsWith('.tone'));
  ok('L.all sixteen tones read back by name, each whole and its own bytes', backTones.length === toneNames.length
    && toneNames.every((name, k) => sameBits(backTones.find((e) => e.name === name)?.data ?? new Uint8Array(), toneOf(k))),
    backTones.map((e) => e.name).join());
  const small = Array.from({ length: MAX_ARCHIVE_ENTRIES + 1 }, (_, k) => ({ name: `lf-${k}.bin`, data: new Uint8Array(1) }));
  ok('L.as many small entries read', parseZip(makeZip(small.slice(1)), MAX_ARCHIVE_ENTRIES).length === MAX_ARCHIVE_ENTRIES);
  throws('L.one entry more is refused', () => parseZip(makeZip(small), MAX_ARCHIVE_ENTRIES), 'maximum is');
}

// ---- M. what the importer checks before it decodes: session.json's size, the 60 s grid, each stem's header
// (channels, Float32 in v3, rate, frames) before a sample is read; and every stem export writes is
// Float32, holding what PCM16 would lose ----
/** A small archive as export writes it: one bar at 120 BPM / 48 kHz, two stereo stems; `edit` changes its
 * session.json, `stems` replaces the stems' bytes, and `pad` pads session.json with whitespace to exactly
 * that many bytes (still valid JSON). */
function smallArchive({ edit = (s) => s, stems = null, pad = 0, rate = 48000, extra = [] } = {}) {
  const frames = framesPerBar(120, rate);
  const pcm = (k) => [Float32Array.from({ length: frames }, (_, f) => 0.25 * Math.sin((f + 1) * (0.01 + k * 0.003))),
    Float32Array.from({ length: frames }, (_, f) => -0.25 * Math.sin((f + 1) * (0.01 + k * 0.003)))];
  const tracks = [0, 1].map((k) => ({ index: k, pcm: pcm(k), volume: 1, muted: false, reversed: false, state: 'PLAYING', fx: defaultFxStates() }));
  const { entries, session } = prepareStemArchive({ sampleRate: rate, masterLengthFrames: frames, bpm: 120, meter: meterOf(4, 4), tracks }, { bpm: 120, bars: 1 }, 'lf');
  if (stems) entries.forEach((e, k) => (e.data = stems(k, tracks[k]) ?? e.data));
  entries.push(...extra);
  const json = JSON.stringify(edit(session));
  entries.push({ name: 'lf-session.json', data: new TextEncoder().encode(json + ' '.repeat(Math.max(0, pad - json.length))) });
  return { zip: makeZip(entries), tracks, frames };
}
{
  const plain = smallArchive();
  const source = fakeSource(48000);
  await importSession(plain.zip, source);
  ok('M.a small v3 archive imports, both sides of each stem', source.loaded[0]?.tracks.every((t, k) => t.pcm.length === 2
    && sameBits(t.pcm[0], plain.tracks[k].pcm[0]) && sameBits(t.pcm[1], plain.tracks[k].pcm[1])));

  // session.json past its limit (whitespace: it would parse) is refused before it is decoded.
  const bigSource = fakeSource(48000);
  await rejects('M.a session.json past its limit is refused before it is parsed',
    () => importSession(smallArchive({ pad: MAX_SESSION_JSON_BYTES + 1 }).zip, bigSource), 'the largest session.json is');
  ok('M.and nothing loads', bigSource.loaded.length === 0);
  const atLimit = fakeSource(48000);
  await importSession(smallArchive({ pad: MAX_SESSION_JSON_BYTES }).zip, atLimit);
  ok('M.a session.json of exactly the limit imports', atLimit.loaded.length === 1);

  // The 60 s grid: 30 bars of 4/4 at 120 BPM are 60 s, 31 are past it.
  const at = (bars) => setGrid({ ...golden(), sampleRate: 48000 }, { bars });
  reads('M.a grid of exactly 60 s reads', at(30), (out) => out.masterLengthFrames === 60 * 48000);
  throws('M.a grid past 60 s is refused', () => validateSession(at(31)), `a loop of ${31 * 96000} frames is longer than 60 s at 48000 Hz`);
  const long = fakeSource(48000);
  await rejects('M.the importer refuses a grid past 60 s before a stem or the engine sees it', () => importSession(smallArchive({ edit: (s) => {
    s.bars = 31;
    s.masterLengthFrames = 31 * 96000;
    for (const t of s.tracks) t.frames = s.masterLengthFrames;
    return s;
  } }).zip, long), 'longer than 60 s');
  ok('M.and nothing loads', long.loaded.length === 0);

  // A stem is checked by its header before a sample is read: each of these stems also holds a NaN, which
  // decoding would refuse first.
  const withNaN = (channels, frames, format) => {
    const pcm = Array.from({ length: channels }, () => new Float32Array(frames));
    const wav = encodeWav(pcm, 48000, format);
    if (format === 'float32') new DataView(wav.buffer).setFloat32(58, NaN, true);
    return wav;
  };
  const f = plain.frames;
  for (const [what, stem, msg] of [
    ['of one channel', withNaN(1, f, 'float32'), 'expected a stereo stem, got 1 channels'],
    ['a frame short', withNaN(2, f - 1, 'float32'), `${f - 1} frames, expected masterLengthFrames ${f}`],
    ['of PCM16', withNaN(2, f, 'pcm16'), 'a format v3 stem is Float32, and this one is PCM16'],
  ]) {
    await rejects(`M.a v3 stem ${what} is refused by its header, before its samples are decoded`,
      () => importSession(smallArchive({ stems: (k) => (k === 1 ? stem : null) }).zip, fakeSource(48000)), msg);
  }
  await rejects('M.a stem of the right shape holding a NaN is refused as it decodes',
    () => importSession(smallArchive({ stems: (k) => (k === 1 ? withNaN(2, f, 'float32') : null) }).zip, fakeSource(48000)), 'non-finite sample');
  // A format v1 archive keeps its mono PCM16 stem: it imports as one channel.
  const legacy = fakeSource(48000);
  await importSession(smallArchive({
    stems: (k, t) => encodeWav([t.pcm[0]], 48000),
    edit: (s) => {
      delete s.formatVersion;
      delete s.meter;
      for (const t of s.tracks) delete t.channels;
      return s;
    },
  }).zip, legacy);
  ok('M.a v1 archive\'s mono PCM16 stems import as one channel each', legacy.loaded[0]?.tracks.every((t) => t.pcm.length === 1 && t.pcm[0].length === f));

  // Every stem export and recovery write is Float32: what PCM16 would lose comes back exactly.
  const edges = Float32Array.of(1.5, -1.5, 1e-7, -0, 2 ** -149);
  const { entries } = prepareStemArchive({ sampleRate: 48000, masterLengthFrames: edges.length, bpm: 120, meter: meterOf(4, 4), tracks: [
    { index: 0, pcm: [edges, edges.map((x) => -x)], volume: 1, muted: false, reversed: false, state: 'PLAYING', fx: defaultFxStates() },
  ] }, { bpm: 120, bars: 1 }, 'lf');
  const head = readWavHeader(entries[0].data);
  const stem = decodeWav(entries[0].data).channels;
  ok('M.a stem is written as Float32', head.float && head.channels === 2, JSON.stringify(head));
  ok('M.and keeps 1.5, -1.5, 1e-7, -0 and the smallest subnormal on each side, bit for bit',
    sameBits(stem[0], edges) && sameBits(stem[1], edges.map((x) => -x)), JSON.stringify(Array.from(stem[0])));
}

// ---- N. the build before v3 (bbb2ea66) refuses an archive past its limit before it reads the version: a v3
// file under it gets the newer-version message (that build, run once by hand on a small v3 export, said
// so), a larger one a size refusal. Its limit at 48 kHz, five mono Float32 stems, the PCM16 master and two
// tones (its `maxImportArchiveBytes`): ----
{
  const PREVIOUS_LIMIT_48K = (5 * 4 + 2 * 2) * 60 * 48000 + 2 * MAX_TONE_BYTES + (1 << 20);
  ok('N.the previous limit at 48 kHz is 103,854,080 bytes', PREVIOUS_LIMIT_48K === 103_854_080, String(PREVIOUS_LIMIT_48K));
  ok('N.five full stereo stems and the master alone are 126,720,000 bytes of audio', (5 * 2 * 4 + 2 * 2) * 60 * 48000 === 126_720_000);
  ok('N.a small v3 export is under it (the previous build reads its version)', smallArchive().zip.byteLength < PREVIOUS_LIMIT_48K);
  ok('N.the largest v3 archive is past it (the previous build refuses its size)', largestV3 > PREVIOUS_LIMIT_48K, String(largestV3));
}

// ---- O. the v3 rig's tones (`docs/unit-contract.md` §8): per plugin unit with a `state`, its slot, unit id,
// plugin and bytes, in archive order (A's units in chain order, then B's); a unit of an unknown kind skipped
// and reported; a rig an export never writes refused, as the `plugins` list's checks are ----
{
  const AMP = { format: 'vst3', path: 'C:\\VST3\\Amp.vst3', id: 'amp', name: 'Amp' };
  const SYN = { format: 'clap', path: 'C:\\CLAP\\Syn.clap', id: 'syn', name: 'Syn' };
  const tone = (id) => ({ name: `lf-unit-${id}.tone`, data: new TextEncoder().encode(`tone of unit ${id}`) });
  const pluginUnit = (id, plugin, state = `lf-unit-${id}.tone`) => ({ id, kind: 'plugin', bypass: false, ...(state ? { state } : {}), plugin });
  /** A rig of two Amps in A after an OTT, a Syn in B with a tone and one without, as an export writes it. */
  const rigOf = () => ({ noteTarget: 'A', slots: [
    { slot: 'A', input: 0, volume: 1, units: [{ id: 3, kind: 'ott', bypass: false, params: { ottDepth: 0.5 } }, pluginUnit(7, AMP), pluginUnit(9, AMP)] },
    { slot: 'B', input: [2, 3], volume: 0.5, units: [pluginUnit(12, SYN), pluginUnit(13, SYN, null)] },
  ] });
  const tones = [tone(7), tone(9), tone(12)];
  /** `readSessionArchive` of a small archive whose session.json carries `rig` (edited by `edit`) and `extra` entries. */
  const readRig = (edit = (r) => r, extra = tones) => readSessionArchive(smallArchive({ extra, edit: (s) => ({ ...s, rig: edit(rigOf()) }) }).zip, 48000, TIME_SIGNATURES);
  const read = readRig();
  const got = read.unitTones.map((t) => [t.slot, t.unit, t.plugin.id, t.plugin.name, new TextDecoder().decode(t.bytes)]);
  ok('O.two instances of one plugin come back with their own ids and bytes, in archive order, then B\'s',
    JSON.stringify(got) === JSON.stringify([[0, 7, 'amp', 'Amp', 'tone of unit 7'], [0, 9, 'amp', 'Amp', 'tone of unit 9'], [1, 12, 'syn', 'Syn', 'tone of unit 12']]), JSON.stringify(got));
  ok('O.the plugin identity comes through whole', read.unitTones[0].plugin.format === 'vst3' && read.unitTones[0].plugin.path === AMP.path && read.unitTones[2].plugin.format === 'clap');
  ok('O.a plugin unit without state has no tone, a built-in none', !read.unitTones.some((t) => t.unit === 13 || t.unit === 3));
  ok('O.nothing skipped, no plugins list: no slot tones', read.skippedKinds.length === 0 && read.tones.length === 0);
  const v2 = readSessionArchive(smallArchive().zip, 48000, TIME_SIGNATURES);
  ok('O.no rig (v2, a recovery): no unit tones', v2.unitTones.length === 0 && v2.skippedKinds.length === 0);
  // The mirror names a unit's own entry (no bytes twice): both lists read it.
  const mirrored = readSessionArchive(smallArchive({ extra: tones, edit: (s) => ({ ...s, rig: rigOf(), plugins: [{ slot: 'A', ...AMP, file: 'lf-unit-7.tone' }] }) }).zip, 48000, TIME_SIGNATURES);
  ok('O.the plugins mirror shares a unit\'s entry', mirrored.tones.length === 1 && mirrored.unitTones.length === 3 && mirrored.tones[0].bytes === mirrored.unitTones[0].bytes);
  // A later kind: skipped and said once, the rest read.
  const later = readRig((r) => (r.slots[0].units.splice(1, 0, { id: 4, kind: 'chorus', bypass: false }, { id: 5, kind: 'chorus' }), r.slots[1].units.push({ id: 14, kind: 'tape' }), r));
  ok('O.a unit of an unknown kind is skipped, its kind reported once', JSON.stringify(later.skippedKinds) === '["chorus","tape"]', JSON.stringify(later.skippedKinds));
  ok('O.and the units around it still read', JSON.stringify(later.unitTones.map((t) => t.unit)) === '[7,9,12]');

  throws('O.a unit id used twice in one slot throws', () => readRig((r) => (r.slots[0].units[2].id = 7, r)), 'unit 7 is listed twice in rig');
  throws('O.a unit id used in both slots throws', () => readRig((r) => (r.slots[1].units[1].id = 3, r)), 'unit 3 is listed twice in rig');
  throws('O.a tone entry missing from the archive throws', () => readRig((r) => r, [tone(7), tone(12)]), '"lf-unit-9.tone" but the archive has no entry');
  throws('O.an oversize tone throws', () => readRig((r) => r, [tone(7), { name: 'lf-unit-9.tone', data: new Uint8Array(MAX_TONE_BYTES + 1) }, tone(12)]), 'the largest a tone can be is');
  ok('O.a tone of exactly the limit reads', readRig((r) => r, [tone(7), { name: 'lf-unit-9.tone', data: new Uint8Array(MAX_TONE_BYTES) }, tone(12)]).unitTones[1].bytes.byteLength === MAX_TONE_BYTES);
  throws('O.a state naming a stem throws', () => readRig((r) => (r.slots[0].units[1].state = 'lf-track1.wav', r)), 'already another entry');
  throws('O.a state naming session.json throws', () => readRig((r) => (r.slots[0].units[1].state = 'lf-session.json', r)), 'already another entry');
  throws('O.two units naming one state throw', () => readRig((r) => (r.slots[0].units[2].state = 'lf-unit-7.tone', r)), 'already another entry');

  const rig = (r) => ({ ...golden(), rig: r });
  const files = golden().tracks.map((t) => t.file);
  const rigThrows = (name, edit, msg) => throws(`O.${name}`, () => validateSessionRig(rig(edit(rigOf())), files), msg);
  ok('O.validateSession ignores the rig (an older build imports the loops)', validateSession(rig(rigOf())).tracks.length === 2);
  throws('O.a rig that is not an object throws', () => validateSessionRig(rig([]), files), 'rig is not an object');
  throws('O.a null rig throws', () => validateSessionRig(rig(null), files), 'rig is not an object');
  rigThrows('slots not an array throws', (r) => ({ ...r, slots: {} }), 'rig.slots must be an array');
  rigThrows('a slot that is not an object throws', (r) => (r.slots[0] = 'A', r), 'rig.slots[0] is not an object');
  rigThrows('a slot other than A/B throws', (r) => (r.slots[1].slot = 'C', r), '"A" or "B"');
  rigThrows('a slot listed twice throws', (r) => (r.slots[1].slot = 'A', r), 'listed twice in rig.slots');
  rigThrows('units not an array throws', (r) => (r.slots[0].units = null, r), 'units must be an array');
  rigThrows('a unit that is not an object throws', (r) => (r.slots[0].units[0] = 3, r), 'is not an object');
  for (const [what, id] of [['0', 0], ['negative', -1], ['past u32', 2 ** 32], ['fractional', 1.5], ['a string', '7'], ['missing', undefined]]) {
    rigThrows(`a unit id ${what} throws`, (r) => (r.slots[0].units[1].id = id, r), 'positive 32-bit integer');
  }
  ok('O.the largest u32 id reads', validateSessionRig(rig((() => { const r = rigOf(); r.slots[0].units[1].id = 0xffff_ffff; return r; })()), files).tones[0].unit === 0xffff_ffff);
  rigThrows('a unit kind missing throws', (r) => (delete r.slots[0].units[0].kind, r), 'kind missing');
  rigThrows('a plugin unit without plugin throws', (r) => (delete r.slots[0].units[1].plugin, r), 'plugin is not an object');
  rigThrows('a plugin format other than clap/vst3/vst2 throws', (r) => (r.slots[0].units[1].plugin = { ...AMP, format: 'au' }, r), '"clap", "vst3" or "vst2"');
  for (const key of ['path', 'id']) {
    rigThrows(`a plugin ${key} empty throws`, (r) => (r.slots[0].units[1].plugin = { ...AMP, [key]: '' }, r), `plugin.${key} missing`);
  }
  rigThrows('a plugin name that is not a string throws', (r) => (r.slots[0].units[1].plugin = { ...AMP, name: 7 }, r), 'plugin.name must be a string');
  rigThrows('a plugin without state that is malformed still throws', (r) => (r.slots[1].units[1].plugin = { ...SYN, id: 5 }, r), 'plugin.id missing');
  rigThrows('an empty state throws', (r) => (r.slots[0].units[1].state = '', r), 'state must be a non-empty string');
  rigThrows('a state that is not a string throws', (r) => (r.slots[0].units[1].state = 7, r), 'state must be a non-empty string');
}

// ---- P. the reader against what an export can write: a unit taken while it loads names no plugin yet
// (the name falls back to the path's file name); only a v3 file's rig is read; a slot holds at most
// MAX_UNITS units; with unit tones, each `plugins` mirror entry names a toned unit of its plugin in its slot ----
{
  const AMP = { format: 'vst3', path: 'C:\\VST3\\Amp.vst3', id: 'amp' };
  const SYN = { format: 'clap', path: '/usr/lib/clap/Syn.clap', id: 'syn' };
  /** A unit as the feed reports it (`UnitState`). */
  const live = (id, ref, name, extra = {}) => ({ id, kind: 'plugin', plugin: { ...ref }, source: false, name, latency: 0, state: 'seated', ...extra });
  const text = (s) => new TextEncoder().encode(s);
  /** The real writer's rig, entries and mirror for slots `a` and `b`, read back by the real reader. */
  const written = (a, b, tones) => prepareRigArchive('lf', [{ input: null, volume: 1, units: a }, { input: null, volume: 1, units: b }], tones);
  const readWritten = (out, edit = (s) => s) => readSessionArchive(smallArchive({ extra: out.entries, edit: (s) => edit({ ...s, rig: out.rig, ...(out.plugins.length ? { plugins: out.plugins } : {}) }) }).zip, 48000, TIME_SIGNATURES);

  // 1. A unit still loading carries the chain's empty name; the export writes it (without a tone).
  const loading = written([live(4, AMP, 'Amp'), live(5, AMP, '', { state: 'loading' })], [live(6, SYN, '', { state: 'loading' })], new Map([[4, text('amp 4')]]));
  ok('P.the writer writes a loading unit\'s empty name', loading.rig.slots[0].units[1].plugin.name === '' && loading.rig.slots[1].units[0].plugin.name === '', JSON.stringify(loading.rig.slots[0].units[1]));
  let back = null;
  try {
    back = readWritten(loading);
  } catch (e) {
    back = e instanceof Error ? e.message : String(e);
  }
  ok('P.the reader takes an export taken while a plugin loads', typeof back === 'object' && back.unitTones.length === 1 && back.unitTones[0].unit === 4 && back.payload.tracks.length === 2, typeof back === 'string' ? back : '');
  /** `validateSessionRig` of `rig`, a refusal read as no tones (its message in `error`). */
  const rigOf = (rig) => {
    try {
      return validateSessionRig({ rig });
    } catch (e) {
      return { tones: [], skipped: [], error: e instanceof Error ? e.message : String(e) };
    }
  };
  const nameless = (name) => rigOf({ slots: [{ slot: 'A', units: [{ id: 2, kind: 'plugin', bypass: false, state: 'lf-unit-2.tone', plugin: { ...SYN, ...(name === undefined ? {} : { name }) } }] }] });
  ok('P.a toned unit with an empty name reads, named by its file', nameless('').tones[0]?.name === 'Syn', JSON.stringify(nameless('')));
  ok('P.a missing name reads the same', nameless(undefined).tones[0]?.name === 'Syn');
  ok('P.a Windows path\'s file name too', rigOf({ slots: [{ slot: 'B', units: [{ id: 2, kind: 'plugin', state: 'x.tone', plugin: { ...AMP, name: '' } }] }] }).tones[0]?.name === 'Amp');
  ok('P.a name given is kept', nameless('Synth One').tones[0]?.name === 'Synth One');

  // 2. A v1/v2 file's `rig` is not read, whatever its shape.
  const v2 = (rig) => (s) => ({ ...s, formatVersion: 2, tracks: s.tracks.map((t) => ({ ...t, channels: 1 })), rig });
  const monoStems = (k, t) => encodeWav([t.pcm[0]], 48000);
  let v2null = null;
  try {
    v2null = readSessionArchive(smallArchive({ stems: monoStems, edit: v2(null) }).zip, 48000, TIME_SIGNATURES);
  } catch (e) {
    v2null = e instanceof Error ? e.message : String(e);
  }
  ok('P.a v2 file with rig: null imports as v2 did', typeof v2null === 'object' && v2null.unitTones.length === 0 && v2null.payload.tracks.length === 2, typeof v2null === 'string' ? v2null : '');
  const shaped = written([live(4, AMP, 'Amp')], [], new Map([[4, text('amp 4')]]));
  const v2rig = readSessionArchive(smallArchive({ stems: monoStems, extra: shaped.entries, edit: v2(shaped.rig) }).zip, 48000, TIME_SIGNATURES);
  ok('P.a v2 file with a well-shaped rig: no unit tones', v2rig.unitTones.length === 0 && v2rig.skippedKinds.length === 0 && v2rig.payload.tracks.length === 2);

  // 3. At most MAX_UNITS units in one slot.
  const many = (n) => ({ rig: { slots: [{ slot: 'A', units: Array.from({ length: n }, (_, j) => ({ id: j + 1, kind: 'ott', bypass: false })) }] } });
  throws(`P.${MAX_UNITS + 1} units in one slot throw`, () => validateSessionRig(many(MAX_UNITS + 1)), `more than ${MAX_UNITS} units`);
  let full = null;
  try {
    full = validateSessionRig(many(MAX_UNITS)).tones.length;
  } catch (e) {
    full = e instanceof Error ? e.message : String(e);
  }
  ok(`P.${MAX_UNITS} units in one slot read`, full === 0, String(full));

  // 4. With unit tones, the mirror agrees with the rig.
  const both = written([live(4, AMP, 'Amp')], [live(8, AMP, 'Amp')], new Map([[4, text('amp in A')], [8, text('amp in B')]]));
  const real = readWritten(both);
  ok('P.the real writer\'s mirror reads', real.tones.length === 2 && real.unitTones.length === 2 && new TextDecoder().decode(real.tones[0].bytes) === 'amp in A', JSON.stringify(both.plugins));
  throws('P.A\'s mirror entry naming B\'s unit of the same plugin throws', () => readWritten(both, (s) => ({ ...s, plugins: [{ ...s.plugins[0], file: 'lf-unit-8.tone' }, { ...s.plugins[1], file: 'lf-unit-4.tone' }] })), 'plugins[0]');
  throws('P.a mirror entry naming a unit of another plugin throws', () => readWritten(both, (s) => ({ ...s, plugins: [{ ...s.plugins[0], ...SYN }] })), 'plugins[0]');
  throws('P.a mirror entry naming an entry no unit holds throws', () => readWritten({ ...both, entries: [...both.entries, { name: 'lf-other.tone', data: text('x') }] }, (s) => ({ ...s, plugins: [{ ...s.plugins[0], file: 'lf-other.tone' }] })), 'plugins[0]');
}

console.log(`\n=== RESULT: ${checks - fails}/${checks} checks passed, ${fails} failed ===`);
if (fails) process.exit(1);
