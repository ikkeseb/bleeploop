// verify/guards/rig-recall.mjs — the REAL src/ui/state/rig-recall.ts under the verify hooks: which build
// recalls, and from which keys. The owner's build (no `VITE_LF_PROBE`) uses the `lf.` keys; the
// recall's own native probes (`recall-restart`, `tone-recall`, `rig-recall`) keys of their own, never the owner's nor
// each other's; every other DEV native probe neither restores nor stores, so a run killed with a
// plugin loaded never hands that plugin to its next run. Each case loads a fresh generation (`?g=N`) under its own env.
// The record, the marker and the skip rules across launches: verify/probes/rig-recall.mjs.

import assert from 'node:assert';
import '../harness/hooks.ts';
import { FX_PARAM_DEFS } from '../../src/ui/state/fx-metadata.ts';
import { chooseRigParamValue } from '../../src/debug/rig-param-value.ts';

const store = new Map();
globalThis.localStorage = {
  getItem: (k) => (store.has(k) ? store.get(k) : null),
  setItem: (k, v) => void store.set(k, String(v)),
  removeItem: (k) => void store.delete(k),
};
// The settle window is a plain timer: let it run out at once.
const realSetTimeout = globalThis.setTimeout;
globalThis.setTimeout = (fn, _ms, ...args) => realSetTimeout(fn, 0, ...args);

const FX = { id: 'probe.fx', name: 'Probe Amp', format: 'clap', path: 'C:\\probe\\amp.clap', isEffect: true };
const SYN = { id: 'probe.syn', name: 'Probe Synth', format: 'vst3', path: 'C:\\probe\\synth.vst3', isEffect: false };
const OLD = { id: 'probe.old', name: 'Probe Legacy', format: 'vst2', path: 'C:\\probe\\legacy.dll', isEffect: true };
const saved = (p) => p && { format: p.format, path: p.path, id: p.id, name: p.name };
const record = (a, b) => JSON.stringify([saved(a), saved(b)]);

let generation = 0;
/** A fresh launch of the module under `probe` (undefined = the owner's build), over `seed`. */
async function launch(probe, seed) {
  store.clear();
  for (const [k, v] of Object.entries(seed)) store.set(k, v);
  globalThis.__importMetaEnv = probe === undefined ? { DEV: true } : { DEV: true, VITE_LF_PROBE: probe };
  const m = await import(`../../src/ui/state/rig-recall.ts?g=${++generation}`);
  const loads = [];
  await m.recallRig([FX, SYN, OLD], async (slot, d) => void loads.push([slot, d.id]));
  return { m, loads };
}

let passed = 0;
let failed = 0;
async function check(name, fn) {
  try {
    await fn();
    passed++;
  } catch (e) {
    failed++;
    console.error(`FAIL: ${name}\n  ${e.message}`);
  }
}

await check('ECHO time can move twice on its actual division scale, including zero', () => {
  const def = FX_PARAM_DEFS.delay[0];
  assert.equal(chooseRigParamValue(def, 2), 0);
  assert.equal(chooseRigParamValue(def, 0), 2);
  assert.throws(() => chooseRigParamValue({ ...def, max: 1 }, 0), /no distinct value/);
});

await check("the owner's build restores from the lf. keys", async () => {
  const { m, loads } = await launch(undefined, { 'lf.rigRecall': record(FX, null), 'lf.probe.recall-restart.rigRecall': record(null, SYN) });
  assert.deepEqual(loads, [[0, 'probe.fx']]);
  assert.equal(store.has('lf.rigRecallInFlight'), false, 'the marker is gone after the settle window');
  assert.deepEqual(m.savedRigPaths(), [FX.path], "boot's scan of the rig's paths reads the owner's record");
  m.rememberSlotPlugin(1, SYN);
  assert.equal(JSON.parse(store.get('lf.rigRecall'))[1].id, 'probe.syn');
  assert.deepEqual(m.savedRigPaths(), [FX.path, SYN.path]);
  m.rememberSlotPlugin(1, FX);
  assert.deepEqual(m.savedRigPaths(), [FX.path], 'one bundle in both slots is scanned once');
  assert.equal(store.get('lf.probe.recall-restart.rigRecall'), record(null, SYN), "the probe's record is untouched");
});

await check('a saved vst2 plugin is restored, a saved format nobody knows is not', async () => {
  const { loads } = await launch(undefined, { 'lf.rigRecall': record(OLD, FX) });
  assert.deepEqual(loads, [[0, 'probe.old'], [1, 'probe.fx']]);
  const unknown = await launch(undefined, { 'lf.rigRecall': JSON.stringify([{ ...saved(OLD), format: 'au' }, saved(FX)]) });
  assert.deepEqual(unknown.loads, [[1, 'probe.fx']], 'the entry with an unknown format is dropped, the other stays');
});

for (const [probe, other] of [['recall-restart', 'tone-recall'], ['tone-recall', 'recall-restart'], ['rig-recall', 'tone-recall']]) {
  await check(`the ${probe} probe restores from its own keys, never the owner's`, async () => {
    const owner = record(SYN, null);
    const others = record(null, FX);
    const { m, loads } = await launch(probe, {
      'lf.rigRecall': owner,
      [`lf.probe.${probe}.rigRecall`]: record(FX, null),
      [`lf.probe.${other}.rigRecall`]: others,
    });
    assert.deepEqual(loads, [[0, 'probe.fx']]);
    assert.deepEqual(m.savedRigPaths(), [FX.path], "boot's scan of the rig's paths reads this probe's record");
    m.rememberSlotPlugin(1, SYN);
    m.forgetSlotPlugin(0);
    assert.deepEqual(JSON.parse(store.get(`lf.probe.${probe}.rigRecall`)).map((p) => p?.id ?? null), [null, 'probe.syn']);
    assert.equal(store.get('lf.rigRecall'), owner, "the owner's record is untouched");
    assert.equal(store.get(`lf.probe.${other}.rigRecall`), others, "the other probe's record is untouched");
  });
}

for (const probe of ['editor-smoke', 'restart-survey', 'swap-stress']) {
  await check(`${probe} neither restores nor stores`, async () => {
    const seed = {
      'lf.rigRecall': record(FX, SYN),
      [`lf.probe.${probe}.rigRecall`]: record(FX, SYN),
      [`lf.probe.${probe}.rigRecallInFlight`]: 'Probe Amp (clap)',
    };
    const { m, loads } = await launch(probe, seed);
    assert.deepEqual(loads, [], 'nothing restored');
    assert.deepEqual(m.savedRigPaths(), [], 'and no path to scan');
    assert.equal(m.rigRecallFinished(), true);
    assert.equal(m.recallInFlight(), false);
    m.rememberSlotPlugin(0, SYN);
    m.forgetSlotPlugin(1);
    assert.deepEqual(Object.fromEntries(store), seed, 'storage untouched');
  });
}

console.log(`=== RESULT: ${passed}/${passed + failed} checks passed, ${failed} failed ===`);
process.exit(failed === 0 ? 0 : 1);
