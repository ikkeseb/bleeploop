// verify/guards/rig-recall.mjs — the REAL src/ui/state/rig-recall.ts under the verify hooks: which saved
// plugins an older install's upgrade reads, and from which keys. The owner's build (no `VITE_LF_PROBE`) reads the
// `lf.` keys; the native probes that restart the app (`recall-restart`, `tone-recall`) keys of their own, never
// the owner's nor each other's; every other DEV native probe reads none. Each case loads a fresh generation
// (`?g=N`) under its own env. The handover to the native record: verify/probes/rig-recall.mjs.

import assert from 'node:assert';
import '../harness/hooks.ts';

const store = new Map();
globalThis.localStorage = { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => void store.set(k, v), removeItem: (k) => void store.delete(k) };

const FX = { format: 'clap', path: 'C:\\probe\\amp.clap', id: 'probe.fx', name: 'Probe Amp' };
const SYN = { format: 'vst3', path: 'C:\\probe\\synth.vst3', id: 'probe.syn', name: 'Probe Synth' };
const OLD = { format: 'vst2', path: 'C:\\probe\\legacy.dll', id: 'probe.old', name: 'Probe Legacy' };
const KEYS = { owner: 'lf.rigRecall', 'recall-restart': 'lf.probe.recall-restart.rigRecall', 'tone-recall': 'lf.probe.tone-recall.rigRecall', 'editor-smoke': 'lf.probe.editor-smoke.rigRecall' };

let generation = 0;
/** What a fresh launch under `probe` (undefined = the owner's build) reads of `seed`: the rig, and the bundles
 * boot scans for it. */
async function read(probe, seed) {
  store.clear();
  for (const [who, rig] of Object.entries(seed)) store.set(KEYS[who], JSON.stringify(rig));
  globalThis.__importMetaEnv = probe === undefined ? { DEV: true } : { DEV: true, VITE_LF_PROBE: probe };
  const m = await import(`../../src/ui/state/rig-recall.ts?g=${++generation}`);
  return { rig: m.savedRig(), paths: m.savedRigPaths() };
}

const each = { owner: [FX, null], 'recall-restart': [null, SYN], 'tone-recall': [SYN, SYN], 'editor-smoke': [FX, SYN] };
const cases = [
  ["the owner's build reads the lf. keys", undefined, each, [FX, null], [FX.path]],
  ['recall-restart reads its own', 'recall-restart', each, [null, SYN], [SYN.path]],
  ['tone-recall reads its own; one bundle in both slots is scanned once', 'tone-recall', each, [SYN, SYN], [SYN.path]],
  ['any other probe reads none', 'editor-smoke', each, [null, null], []],
  ['a saved vst2 plugin is read', undefined, { owner: [OLD, FX] }, [OLD, FX], [OLD.path, FX.path]],
  ['a saved format nobody knows is dropped, the other slot stays', undefined, { owner: [{ ...OLD, format: 'au' }, FX] }, [null, FX], [FX.path]],
];
let failed = 0;
for (const [name, probe, seed, rig, paths] of cases) {
  try {
    assert.deepEqual(await read(probe, seed), { rig, paths });
  } catch (e) {
    failed++;
    console.error(`FAIL: ${name}\n  ${e.message}`);
  }
}
console.log(`=== RESULT: ${cases.length - failed}/${cases.length} checks passed, ${failed} failed ===`);
process.exit(failed === 0 ? 0 : 1);
