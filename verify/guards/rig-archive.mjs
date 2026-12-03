// verify/guards/rig-archive.mjs — deterministic guard for src/session/rig-archive.ts: what an export writes
// of the rig with the chain drawn (`docs/unit-contract.md` §8). Imports the REAL pure module (Node TS
// type-stripping) fed chains as the feed reports them, and asserts: each slot's units in chain order with
// its input pick, volume and the note target; bypass written always, a built-in's params carried, a plugin's
// identity and name; a unit on its way out and a failed add left out, a parked unit kept without a tone (its
// bytes ignored), a unit still loading or reloading written without one; two instances of one plugin in one
// slot with different tone bytes as two entries, each unit's `state` naming its own entry, the bytes intact;
// the `plugins` mirror naming per slot the first plugin unit in chain order that has a tone, its file that
// unit's entry (no bytes twice), absent when no unit has one; and the whole archive (`prepareStemArchive`'s
// stems, a master, the rig, session.json) read by today's import (`readSessionArchive`,
// `validateSessionPlugins`) without error, its tones the mirror's, and by the per-unit import (`unitTones`)
// as every unit's own, at a full 2×8 rig within `MAX_ARCHIVE_ENTRIES`. Cannot see the live takes (`slot-tones.ts` `takeChainRig`: `pnpm probe session-tones`).
// Run: node verify/guards/rig-archive.mjs
import { addRigToArchive, prepareRigArchive, unitToneEntry } from '../../src/session/rig-archive.ts';
import { prepareStemArchive, snapshotBars } from '../../src/session/stem-archive.ts';
import { MAX_ARCHIVE_ENTRIES, MAX_UNITS } from '../../src/session/archive-limits.ts';
import { readSessionArchive } from '../../src/session/archive-read.ts';
import { validateSessionPlugins } from '../../src/session/session-schema.ts';
import { parseZip } from '../../src/session/unzip.ts';
import { makeZip } from '../../src/session/zip.ts';
import { encodeWav } from '../../src/session/wav.ts';
import { TRACK_COUNT } from '../../src/ui/state/looper-types.ts';
import { TIME_SIGNATURES } from '../../src/platform/engine-wire.ts';
import { defaultFxStates } from '../../src/ui/state/fx-metadata.ts';
import { framesPerBar } from '../../src/ui/state/quantize.ts';

let fails = 0,
  checks = 0;
function ok(name, cond, detail = '') {
  checks++;
  if (!cond) {
    fails++;
    console.log(`  FAIL  ${name}  ${detail}`);
  }
}
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const bytesEqual = (a, b) => a.byteLength === b.byteLength && a.every((x, i) => x === b[i]);
const text = (s) => new TextEncoder().encode(s);

const AMP = { format: 'vst3', path: 'C:\\VST3\\Amp.vst3', id: 'amp' };
const SYN = { format: 'clap', path: 'C:\\CLAP\\Syn.clap', id: 'syn' };
/** A unit as the feed reports it (`UnitState`). */
const plugin = (id, ref, name, extra = {}) => ({ id, kind: 'plugin', plugin: { ...ref }, source: false, name, latency: 0, state: 'seated', ...extra });
const builtin = (id, kind, extra = {}) => ({ id, kind, source: kind === 'synth', name: kind.toUpperCase(), latency: 0, state: 'seated', ...extra });

// ---- A. one rig: order, kept and left-out units, two instances of one plugin, the mirror ----
const base = 'lf';
const slotA = [
  plugin(9, AMP, 'Amp', { state: 'failed', parked: true, error: 'parked' }),
  plugin(10, AMP, 'Amp'),
  builtin(11, 'echo', { bypass: true, params: { echoTime: 1, echoFeedback: 0.4, echoLevel: 0.7 } }),
  plugin(12, AMP, 'Amp', { bypass: false }),
  builtin(13, 'ott', { params: { ottDepth: 0.5, ottTime: 0.5, ottUpward: 1, ottDownward: 1 } }),
  plugin(14, AMP, 'Amp', { state: 'leaving' }),
  plugin(15, SYN, 'Syn', { state: 'failed', error: 'no such file' }),
  plugin(16, AMP, 'Amp', { state: 'loading' }),
];
const slotB = [
  builtin(20, 'synth', { params: { instrument: 2 } }),
  plugin(21, SYN, 'Syn', { state: 'loading', reloading: true }),
  plugin(22, SYN, 'Syn'),
];
const TONES = new Map([
  [9, text('parked bytes')],
  [10, text('amp tone: crunch')],
  [12, text('amp tone: clean, another instance')],
  [16, text('loading bytes')],
  [21, text('reloading bytes')],
  [22, text('syn tone')],
]);
const out = prepareRigArchive(base, [{ input: [0, 1], volume: 0.9, units: slotA }, { input: null, volume: 1.2, units: slotB }], TONES, 1);
const [a, b] = out.rig.slots;
ok('A.the note target names its slot', out.rig.noteTarget === 'B', String(out.rig.noteTarget));
ok('A.each slot by its letter, input and volume', same([a.slot, a.input, a.volume, b.slot, b.input, b.volume], ['A', [0, 1], 0.9, 'B', null, 1.2]), JSON.stringify([a.input, b.input]));
ok('A.chain order kept; leaving and a failed add left out; parked and loading kept', same(a.units.map((u) => u.id), [9, 10, 11, 12, 13, 16]), JSON.stringify(a.units.map((u) => u.id)));
ok('A.slot B in its order', same(b.units.map((u) => u.id), [20, 21, 22]), JSON.stringify(b.units.map((u) => u.id)));
const unit = (id) => [...a.units, ...b.units].find((u) => u.id === id);
ok('A.bypass written always', [...a.units, ...b.units].every((u) => typeof u.bypass === 'boolean') && unit(11).bypass === true && unit(10).bypass === false && unit(13).bypass === false);
ok('A.a built-in carries its params', same(unit(11).params, { echoTime: 1, echoFeedback: 0.4, echoLevel: 0.7 }) && same(unit(20).params, { instrument: 2 }), JSON.stringify(unit(11)));
ok('A.a built-in carries no plugin and no state', !('plugin' in unit(11)) && !('state' in unit(11)));
ok('A.a plugin unit names its plugin with its name', same(unit(10).plugin, { ...AMP, name: 'Amp' }), JSON.stringify(unit(10).plugin));
ok('A.a plugin unit carries no lifecycle fields', [...a.units, ...b.units].every((u) => !('source' in u) && !('latency' in u) && !('error' in u) && !('parked' in u)));
ok('A.two instances of one plugin: each state names its own entry', unit(10).state === unitToneEntry(base, 10) && unit(12).state === unitToneEntry(base, 12) && unit(10).state !== unit(12).state, `${unit(10).state} / ${unit(12).state}`);
ok('A.the entry name is §8\'s', unitToneEntry(base, 10) === 'lf-unit-10.tone', unitToneEntry(base, 10));
const entry = (name) => out.entries.find((e) => e.name === name);
ok('A.each entry carries its own unit\'s bytes, intact', bytesEqual(entry(unit(10).state).data, TONES.get(10)) && bytesEqual(entry(unit(12).state).data, TONES.get(12)));
ok('A.parked, loading and reloading units carry no tone', !('state' in unit(9)) && !('state' in unit(16)) && !('state' in unit(21)));
ok('A.one entry per toned unit, no more', same(out.entries.map((e) => e.name).sort(), ['lf-unit-10.tone', 'lf-unit-12.tone', 'lf-unit-22.tone']), JSON.stringify(out.entries.map((e) => e.name)));
ok('A.the mirror: the first toned plugin unit per slot', same(out.plugins, [
  { slot: 'A', ...AMP, name: 'Amp', file: 'lf-unit-10.tone' },
  { slot: 'B', ...SYN, name: 'Syn', file: 'lf-unit-22.tone' },
]), JSON.stringify(out.plugins));
let mirrored = null;
try {
  mirrored = validateSessionPlugins({ plugins: out.plugins }).length;
} catch (e) {
  mirrored = e instanceof Error ? e.message : String(e);
}
ok('A.the mirror passes the import\'s plugin check', mirrored === 2, String(mirrored));

// §8's example unit, written as the contract shows it.
const example = prepareRigArchive('<base>', [
  { input: 0, volume: 0.9, units: [plugin(2841707, { format: 'vst3', path: '…', id: '…' }, '…'), builtin(771204, 'ott', { bypass: true, params: { ottDepth: 0.5, ottTime: 0.5, ottUpward: 1, ottDownward: 1 } })] },
  { input: null, volume: 1, units: [] },
], new Map([[2841707, text('x')]]), 0);
ok('A.§8\'s example, key for key', JSON.stringify(example.rig) === JSON.stringify({ noteTarget: 'A', slots: [
  { slot: 'A', input: 0, volume: 0.9, units: [
    { id: 2841707, kind: 'plugin', bypass: false, state: '<base>-unit-2841707.tone', plugin: { format: 'vst3', path: '…', id: '…', name: '…' } },
    { id: 771204, kind: 'ott', bypass: true, params: { ottDepth: 0.5, ottTime: 0.5, ottUpward: 1, ottDownward: 1 } }] },
  { slot: 'B', input: null, volume: 1, units: [] }] }), JSON.stringify(example.rig));

// ---- B. no tones: the rig without states, no mirror ----
const bare = { entries: [], session: {} };
addRigToArchive(bare, base, { slots: [{ input: null, volume: 1, units: slotA }, { input: null, volume: 1, units: slotB }], tones: new Map() });
ok('B.no tone: no entries and no plugins list', bare.entries.length === 0 && !('plugins' in bare.session), JSON.stringify(Object.keys(bare.session)));
ok('B.the rig still written, no unit with a state', bare.session.rig?.slots.every((s) => s.units.every((u) => !('state' in u))) === true);
ok('B.no note target given, none written', !('noteTarget' in bare.session.rig));

// ---- C. a full 2×8 rig in a whole archive, read by today's import ----
const rate = 48000;
const bpm = 120;
const meter = TIME_SIGNATURES.find((m) => m.num === 4 && m.den === 4);
const frames = framesPerBar(bpm, rate, meter.beats);
const tracks = Array.from({ length: TRACK_COUNT }, (_, k) => ({
  index: k, pcm: [new Float32Array(frames).fill(0.1 * (k + 1)), new Float32Array(frames).fill(-0.1 * (k + 1))],
  volume: 1, muted: false, reversed: false, state: 'PLAYING', fx: defaultFxStates(),
}));
const snap = { sampleRate: rate, masterLengthFrames: frames, bpm, meter, tracks };
const archive = prepareStemArchive(snap, { bpm, bars: snapshotBars(snap) }, base);
archive.entries.push({ name: `${base}-master.wav`, data: encodeWav(tracks[0].pcm, rate) });
const full = (slot) => Array.from({ length: MAX_UNITS }, (_, k) => plugin(100 * (slot + 1) + k, slot === 0 ? AMP : SYN, slot === 0 ? 'Amp' : 'Syn'));
const fullTones = new Map([...full(0), ...full(1)].map((u) => [u.id, text(`tone of unit ${u.id}`)]));
addRigToArchive(archive, base, { slots: [{ input: 0, volume: 1, units: full(0) }, { input: [2, 3], volume: 0.5, units: full(1) }], tones: fullTones, noteTarget: 0 });
archive.entries.push({ name: `${base}-session.json`, data: text(JSON.stringify({ ...archive.session, master: { file: `${base}-master.wav`, kind: 'wet-engine', level: 1 } }, null, 2)) });
ok('C.a full rig is within the entry cap, exactly at it', archive.entries.length === MAX_ARCHIVE_ENTRIES, `${archive.entries.length} vs ${MAX_ARCHIVE_ENTRIES}`);
const zip = makeZip(archive.entries);
let parsed = [];
try {
  parsed = parseZip(zip, MAX_ARCHIVE_ENTRIES);
} catch (e) {
  ok('C.the zip parses under the import\'s entry cap', false, e instanceof Error ? e.message : String(e));
}
const names = parsed.map((e) => e.name);
ok('C.every unit\'s entry is in the zip, each its own bytes', [...fullTones].every(([id, bytes]) => {
  const e = parsed.find((p) => p.name === unitToneEntry(base, id));
  return e && bytesEqual(e.data, bytes);
}), JSON.stringify(names));
let read = null;
try {
  read = readSessionArchive(zip, rate, TIME_SIGNATURES);
} catch (e) {
  ok('C.today\'s import reads the archive', false, e instanceof Error ? e.message : String(e));
}
ok('C.its loops load', read?.payload.tracks.length === TRACK_COUNT, String(read?.payload.tracks.length));
ok('C.the per-unit import reads every unit\'s tone back under its id, in chain order', same(read?.unitTones.map((t) => [t.slot, t.unit, new TextDecoder().decode(t.bytes)]),
  [...full(0), ...full(1)].map((u) => [u.id < 200 ? 0 : 1, u.id, `tone of unit ${u.id}`])), JSON.stringify(read?.unitTones.map((t) => t.unit)));
ok('C.its tones are the mirror\'s: the first unit per slot', same(read?.tones.map((t) => [t.slot, t.plugin.id, new TextDecoder().decode(t.bytes)]), [[0, 'amp', 'tone of unit 100'], [1, 'syn', 'tone of unit 200']]), JSON.stringify(read?.tones.map((t) => [t.slot, t.plugin.id])));
const json = JSON.parse(new TextDecoder().decode(parsed.find((p) => p.name.endsWith('-session.json')).data));
ok('C.session.json carries the rig, sixteen units', json.rig?.slots.flatMap((s) => s.units).length === 2 * MAX_UNITS);
ok('C.session.json keeps format v3', json.formatVersion === 3, String(json.formatVersion));

console.log(`\n=== RESULT: ${checks - fails}/${checks} checks passed, ${fails} failed ===`);
process.exit(fails === 0 ? 0 : 1);
