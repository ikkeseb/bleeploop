// verify/guards/named-sounds.mjs — the REAL src/ui/state/sounds.ts under the verify hooks: a saved plugin
// sound picked while the launch's first plugin scan still runs. It waits for the scan and loads, and one
// picked so is refused when a take has begun meanwhile: a plugin never changes inside a recording. In fixed
// slots (Windows) and in chain mode (Linux), on the engine fake with a scripted plugin host and an in-memory
// IndexedDB. The picker, the stored bytes and UNDO: verify/probes/named-sounds.mjs.
// Run: node verify/guards/named-sounds.mjs

import assert from 'node:assert/strict';
import '../harness/hooks.ts';

const settings = new Map();
globalThis.localStorage = {
  getItem: (k) => settings.get(k) ?? null,
  setItem: (k, v) => void settings.set(k, String(v)),
  removeItem: (k) => void settings.delete(k),
};

/** As much of IndexedDB as `sound-store.ts` uses, over the stored `names` and `sounds`. */
const stored = { names: new Map(), sounds: new Map() };
globalThis.indexedDB = {
  open() {
    const transaction = () => {
      const tx = {
        objectStore: (name) => ({
          getAll: () => ({ result: [...stored[name].values()] }),
          get: (key) => ({ result: stored[name].get(key) }),
          put: (row) => (stored[name].set(row.id, row), { result: row.id }),
        }),
      };
      queueMicrotask(() => tx.oncomplete());
      return tx;
    };
    const open = { result: { transaction, close() {} } };
    queueMicrotask(() => open.onsuccess());
    return open;
  },
};

globalThis.__importMetaEnv = { DEV: true };
globalThis.__lfEngineFake = true;

const AMP = { format: 'vst3', path: 'C:\\Fake\\FakeAmp.vst3', id: 'fake.amp', name: 'Fake Amp', isEffect: true };
const { isEffect: _, ...plugin } = AMP;
// Fake Amp with state [0, 255, 31], as verify/probes/named-sounds.mjs has it.
const bytes = new Uint8Array(Buffer.from('QkxUTgEABAAAAHZzdDMUAAAAQzpcRmFrZVxGYWtlQW1wLnZzdDMIAAAAZmFrZS5hbXAIAAAARmFrZSBBbXADAAAAAP8fKHcVIYVRgjY=', 'base64'));
const SOUND = {
  fixed: { kind: 'fixed', level: 1, plugin, bytes },
  chain: { kind: 'chain', level: 1, units: [{ kind: 'plugin', source: false, bypass: false, name: AMP.name, plugin, tone: bytes }] },
};

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const lane = (i, state) => ({ Lane: { frame: 0, lane: i, info: {
  state, length: 0, armed: false, autoArmed: false, canUndo: false, canRedo: false, layers: 0, layerOut: false, endsStopped: false,
  canReverse: false, reversed: false, stopAt: null, fading: false, retakePass: 0, clearArmed: false, chained: false, next: false,
} } });

let generation = 0;
/** A fresh launch whose first scan runs until `endScan`, with a sound picked in slot A meanwhile. */
async function pickDuringScan(mode) {
  const g = `?g=${++generation}`;
  settings.clear();
  stored.names = new Map([['s', { id: 's', name: 'Lead', detail: AMP.name, used: 1 }]]);
  stored.sounds = new Map([['s', SOUND[mode]]]);
  globalThis.__lfChainFake = mode === 'chain';
  globalThis.__lfPluginLibrary = true;
  const { engineFake, pageEpoch, platform } = await import(`../../src/platform/index.ts${g}`);
  const { setNativeHostReady } = await import(`../../src/ui/state/instrument-slots.ts${g}`);
  const { startMidi } = await import(`../../src/ui/state/midi.ts${g}`);
  const { startEngineStore } = await import(`../../src/ui/state/engine-store.ts${g}`);
  const { scanForPlugins } = await import(`../../src/ui/state/instrument.ts${g}`);
  const sounds = await import(`../../src/ui/state/sounds.ts${g}`);
  const loads = [];
  let endScan;
  platform.pluginHost.scanPlugins = () => new Promise((resolve) => (endScan = () => resolve([AMP])));
  if (mode === 'fixed') {
    Object.assign(platform.pluginHost, {
      available: true,
      importTone: async () => ({ ...AMP, reloadToken: 1 }),
      loadPlugin: async (slot) => (loads.push(AMP.id), { slot, descriptor: AMP, tone: 'restored' }),
      forgetTone: async () => {},
      unloadPlugin: async () => {},
    });
    setNativeHostReady(true);
  } else {
    const recall = platform.chain.recall.bind(platform.chain);
    platform.chain.recall = (slot, units, ...rest) => {
      loads.push(...units.map((u) => u.spec.plugin.id));
      return recall(slot, units, ...rest);
    };
  }
  startEngineStore();
  startMidi();
  await pageEpoch();
  engineFake.emit({ seq: 1, reset: true, settings: [], events: [0, 1, 2, 3, 4].map((i) => lane(i, 'Empty')) });
  const scan = scanForPlugins();
  const picked = sounds.recallSound(0, 's');
  await pause(20);
  assert.equal(sounds.soundError(), null, 'the pick is not judged before the scan has ended');
  assert.deepEqual(loads, [], 'nothing loads before the scan has ended');
  return {
    sounds, loads, picked,
    record: () => engineFake.emit({ seq: 2, reset: false, events: [lane(0, 'Recording')] }),
    endScan: () => (endScan(), scan),
  };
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

for (const mode of ['fixed', 'chain']) {
  await check(`${mode}: a sound picked while the first scan runs waits and loads`, async () => {
    const { sounds, loads, picked, endScan } = await pickDuringScan(mode);
    await endScan();
    assert.equal(await picked, true, sounds.soundError());
    assert.deepEqual(loads, [AMP.id]);
  });

  await check(`${mode}: a take begun while the sound waited refuses it, and nothing loads`, async () => {
    const { sounds, loads, picked, record, endScan } = await pickDuringScan(mode);
    record();
    await endScan();
    assert.equal(await picked, false, 'the sound went in during the take');
    assert.equal(sounds.soundError(), 'Finish the take before changing sounds.');
    assert.deepEqual(loads, []);
  });
}

console.log(`=== RESULT: ${passed}/${passed + failed} checks passed, ${failed} failed ===`);
process.exit(failed === 0 ? 0 : 1);
