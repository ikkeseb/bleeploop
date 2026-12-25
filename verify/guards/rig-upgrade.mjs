// verify/guards/rig-upgrade.mjs — the rig record's upgrade (src/ui/state/rig-record.ts, unit contract §6) in
// plain Node: a v0.8.9 profile's upgrade into the record the page imports, case by case (a plugin slot found
// or missing from the scan, an effect or not, a stored level; the legacy crash marker; a SYNTH from
// `lf.slotSource`; unset sources, the guitar-first install's included; an Off slot's input level; each send
// on, off, at its defaults or not, bound to a pedal or not, no bindings report at all; the OTT, which v0.8.9
// never stored, only when on, changed or bound; the sends behind a slot that plays notes), ids from an injected mint;
// the text the import hands over; the fixture native shares (`verify/fixtures/rig-record.json`: a snapshot
// and the record its upgrade makes, ids minted from 1); the bindings decision (`legacyBound`) on the real
// Tauri platform's chain profiles under the module hooks: JACK's rig on, binding no send without asking for a
// report; Windows waiting for its report as before; and the JACK chain profile's real `bootEngine` up to its
// one `rig_import` (the legacy plugin's path scanned without a legacy slot host, its untouched level the
// effect default, the edited ECHO kept, the untouched RING MOD absent, no bindings wait). The record's rules
// from then on (its parse, the placement of `pending`, the units from a report) are native's:
// `src-tauri/crates/lf-rig`'s tests. What it cannot see: Windows' boot (its resolvers and the handover's
// order and answers there: verify/probes/rig-recall.mjs's H cases and verify/probes/legacy-storage.mjs),
// and native's side of any answer.
// Run: node verify/guards/rig-upgrade.mjs

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { boundKinds, defaultPluginLevel, serializeRig, storedSlotSource, synthParams as synthUnitParams, upgradeRig } from '../../src/ui/state/rig-record.ts';

let passed = 0;
let failed = 0;
function check(name, fn) {
  try {
    fn();
    passed++;
  } catch (e) {
    failed++;
    console.error(`FAIL: ${name}\n  ${e.message}`);
  }
}

// ── a v0.8.9 profile, as its resolvers read it ─────────────────────────────────────────────────────────

const AMP = { format: 'vst3', path: 'C:\\VST3\\Amp.vst3', id: 'amp.id', name: 'Amp' };
const KEYS = { lead: 'gainLead', bass: 'gainBass', pad: 'gainPad', piano: 'gainPiano', organ: 'gainOrgan', drum: 'gainDrum' };
const SYNTH_GAINS = { lead: 0.8, bass: 1.2, pad: 1, piano: 0.5, organ: 1, drum: 1.1 };
const synthParams = (instrument) => ({ instrument, ...Object.fromEntries(Object.entries(SYNTH_GAINS).map(([id, v]) => [KEYS[id], v])) });
// The sends' defaults as v0.8.9 resolves them (`git show v0.8.9:src/ui/state/engine-store.ts`
// INPUT_SEND_PARAMS; the echo's time is the lane delay's, `fx-metadata.ts` DELAY_PARAMS: index 1), what a
// v0.8.9 boot stored for an untouched send; the OTT's are the dev build's (v0.8.9 has none).
const DEFAULTS = {
  ott: { ottDepth: 0.5, ottTime: 0.5, ottUpward: 1, ottDownward: 1 },
  ring: { ringFreq: 440, ringLevel: 0.5 },
  echo: { echoTime: 1, echoFeedback: 0.4, echoLevel: 0.5 },
  reverb: { reverbLevel: 0.5 },
};
const send = (kind, on = false, params = {}) => ({ on, params: { ...DEFAULTS[kind], ...params }, defaults: { ...DEFAULTS[kind] } });
const quietSends = () => ({ ott: send('ott'), ring: send('ring'), echo: send('echo'), reverb: send('reverb') });
const slot = (over = {}) => ({ plugin: null, savedSource: null, defaultSynth: 'lead', inputGain: 1, ...over });
/** A snapshot: both slots on their defaults, every send off at its defaults, no pedal bound. */
function snap(over = {}) {
  return {
    slots: [slot(), slot({ defaultSynth: 'bass' })],
    guitarFirst: false,
    synthGains: SYNTH_GAINS,
    sends: quietSends(),
    bound: { ott: false, ring: false, echo: false, reverb: false },
    legacyMarker: false,
    ...over,
  };
}
/** An injected mint: 101, 102, … in call order. */
function counter(start = 101) {
  let n = start;
  return () => n++;
}
const kinds = (units) => (units ?? []).map((u) => u.kind);
/** Every id in the record, units and pending of both slots: none twice. */
function assertIdsUnique(r) {
  const ids = r.slots.flatMap((s) => [...s.units, ...(s.pending ?? [])].map((u) => u.id));
  assert.equal(new Set(ids).size, ids.length, `ids unique across both slots: ${JSON.stringify(ids)}`);
}

// ── the upgrade ────────────────────────────────────────────────────────────────────────────────────────

check('a plugin slot found as an effect: a plugin unit with its name, volume 0.9; the other slot its default synth', () => {
  const r = upgradeRig(snap({ slots: [slot({ plugin: { ref: AMP, isEffect: true, stored: null } }), slot({ defaultSynth: 'bass' })] }), counter());
  assert.deepEqual(r.slots[0], { volume: 0.9, units: [{ id: 101, kind: 'plugin', plugin: AMP, bypass: false }] });
  assert.deepEqual(r.slots[1], { volume: 1, units: [{ id: 102, kind: 'synth', params: synthParams(1), bypass: false }] });
});

check('a plugin found as an instrument starts at 0.1; a stored level wins over either default', () => {
  const found = (isEffect, stored) => upgradeRig(snap({ slots: [slot({ plugin: { ref: AMP, isEffect, stored } }), slot()] }), counter()).slots[0].volume;
  assert.equal(found(false, null), 0.1);
  assert.equal(found(true, 0.4), 0.4);
  assert.equal(defaultPluginLevel(true), 0.9);
});

check('a plugin missing from the scan stays a plugin unit: its stored level, else 0.1 (decision f)', () => {
  const missing = (stored) => upgradeRig(snap({ slots: [slot({ plugin: { ref: AMP, isEffect: null, stored } }), slot()] }), counter()).slots[0];
  assert.deepEqual(kinds(missing(null).units), ['plugin']);
  assert.equal(missing(null).volume, 0.1);
  assert.equal(missing(0.7).volume, 0.7);
});

check('the legacy crash marker drops the legacy plugins: the slot gets its source (v0.8.9 would have forgotten)', () => {
  const r = upgradeRig(snap({ legacyMarker: true, slots: [slot({ plugin: { ref: AMP, isEffect: true, stored: null }, savedSource: 'off', inputGain: 0.6 }), slot()] }), counter());
  assert.deepEqual(r.slots[0], { volume: 0.6, units: [] });
});

check('a SYNTH from lf.slotSource: the instrument index in SYNTHS order and every instrument level, volume 1', () => {
  const r = upgradeRig(snap({ slots: [slot({ savedSource: 'pad' }), slot({ savedSource: 'drum', defaultSynth: 'bass' })] }), counter());
  assert.deepEqual(r.slots[0], { volume: 1, units: [{ id: 101, kind: 'synth', params: synthParams(2), bypass: false }] });
  assert.deepEqual(r.slots[1], { volume: 1, units: [{ id: 102, kind: 'synth', params: synthParams(5), bypass: false }] });
});

check('a SYNTH added later starts at the levels the upgrade gives one; a level never stored is unity', () => {
  assert.deepEqual(synthUnitParams(2, SYNTH_GAINS), synthParams(2));
  assert.equal(synthUnitParams(0, {}).gainDrum, 1);
});

check('unset sources: Lead in A, Bass in B; an unknown stored source reads the default too', () => {
  const r = upgradeRig(snap({ slots: [slot({ savedSource: 'theremin' }), slot({ defaultSynth: 'bass' })] }), counter());
  assert.deepEqual(r.slots.map((s) => s.units[0].params.instrument), [0, 1]);
  assert.equal(storedSlotSource('theremin', false), null);
});

check('a guitar-first install: unset slots are Off, no unit, volume the input level', () => {
  const r = upgradeRig(snap({ guitarFirst: true, slots: [slot({ inputGain: 1.2 }), slot({ savedSource: 'organ' })] }), counter());
  assert.deepEqual(r.slots[0], { volume: 1.2, units: [] });
  assert.equal(r.slots[1].units[0].params.instrument, 4, 'a stored source still wins');
  assert.equal(storedSlotSource(null, true), 'unset');
});

check('an Off slot: no unit, volume lf.slotInputGain', () => {
  const r = upgradeRig(snap({ slots: [slot({ savedSource: 'off', inputGain: 1.3 }), slot({ savedSource: 'off', inputGain: 0 })] }), counter());
  assert.deepEqual(r.slots, [{ volume: 1.3, units: [] }, { volume: 0, units: [] }]);
});

check('every send off at its defaults and bound to no pedal: nothing pending', () => {
  const r = upgradeRig(snap({ slots: [slot({ savedSource: 'off' }), slot({ savedSource: 'off' })] }), counter());
  assert.equal('pending' in r.slots[0] || 'pending' in r.slots[1], false);
});

check('sends: on → on, off but changed → bypassed, off at defaults but bound → bypassed; RING, ECHO, REVERB order', () => {
  const sends = { ...quietSends(), echo: send('echo', true, { echoFeedback: 0.6 }), ring: send('ring', false, { ringFreq: 300 }), reverb: send('reverb') };
  const r = upgradeRig(snap({ sends, bound: { ott: false, ring: false, echo: false, reverb: true }, slots: [slot({ savedSource: 'off' }), slot({ plugin: { ref: AMP, isEffect: true, stored: null } })] }), counter());
  for (const s of r.slots) assert.deepEqual(kinds(s.pending), ['ring', 'echo', 'reverb']);
  const [ring, echo, reverb] = r.slots[0].pending;
  assert.deepEqual(echo, { id: 102, kind: 'echo', params: { echoTime: 1, echoFeedback: 0.6, echoLevel: 0.5 }, bypass: false });
  assert.deepEqual([ring.bypass, ring.params.ringFreq], [true, 300]);
  assert.equal(reverb.bypass, true);
  assertIdsUnique(r);
});

check('a v0.8.9 profile has no OTT keys: no OTT; one on, changed or bound comes first in pending', () => {
  // v0.8.9's defaults, an input-fed slot: only the ECHO that was on is pending, exactly
  const plain = upgradeRig(snap({ slots: [slot({ savedSource: 'off' }), slot({ savedSource: 'off' })], sends: { ...quietSends(), echo: send('echo', true) } }), counter());
  assert.deepEqual(plain.slots[0].pending, [{ id: 101, kind: 'echo', params: DEFAULTS.echo, bypass: false }]);
  assert.deepEqual(plain.slots[1].pending, [{ id: 102, kind: 'echo', params: DEFAULTS.echo, bypass: false }]);
  const on = upgradeRig(snap({ slots: [slot({ savedSource: 'off' }), slot({ savedSource: 'off' })], sends: { ...quietSends(), ott: send('ott', true), echo: send('echo', true) } }), counter());
  assert.deepEqual(kinds(on.slots[0].pending), ['ott', 'echo']);
  assert.equal(on.slots[0].pending[0].bypass, false);
  const changed = upgradeRig(snap({ slots: [slot({ savedSource: 'off' }), slot()], sends: { ...quietSends(), ott: send('ott', false, { ottDepth: 0.8 }) } }), counter());
  assert.deepEqual(changed.slots[0].pending.map((u) => [u.kind, u.bypass]), [['ott', true]]);
  const bound = upgradeRig(snap({ slots: [slot({ savedSource: 'off' }), slot()], bound: { ott: true, ring: false, echo: false, reverb: false } }), counter());
  assert.deepEqual(bound.slots[0].pending.map((u) => [u.kind, u.bypass]), [['ott', true]]);
});

check('a slot that plays notes has its OTT placed behind the source; the input-fed slot every send pending', () => {
  const plugin = (isEffect) => slot({ plugin: { ref: AMP, isEffect, stored: null } });
  const sends = { ...quietSends(), ott: send('ott', true), echo: send('echo', true, { echoFeedback: 0.6 }) };
  for (const source of [slot({ savedSource: 'bass' }), plugin(false)]) {
    const r = upgradeRig(snap({ sends, slots: [slot({ savedSource: 'off' }), source] }), counter());
    assert.deepEqual(kinds(r.slots[0].pending), ['ott', 'echo']);
    assert.deepEqual(r.slots[1].units.slice(1), [{ id: 104, kind: 'ott', params: DEFAULTS.ott, bypass: false }]);
    assert.equal('pending' in r.slots[1], false, 'nothing left for native to place');
    assertIdsUnique(r);
  }
  // a plugin the scan did not find or could not classify: native places once it applied
  for (const isEffect of [undefined, null]) {
    const r = upgradeRig(snap({ sends, slots: [slot(), plugin(isEffect)] }), counter());
    assert.deepEqual(kinds(r.slots[1].units), ['plugin']);
    assert.deepEqual(kinds(r.slots[1].pending), ['ott', 'echo']);
  }
});

check('an off OTT with depth 0.8: bypassed with depth 0.8 behind a SYNTH as in an input-fed pending', () => {
  const sends = { ...quietSends(), ott: send('ott', false, { ottDepth: 0.8 }) };
  const r = upgradeRig(snap({ sends, slots: [slot({ savedSource: 'off' }), slot({ savedSource: 'bass' })] }), counter());
  const ott = { kind: 'ott', params: { ...DEFAULTS.ott, ottDepth: 0.8 }, bypass: true };
  assert.deepEqual(r.slots[0].pending, [{ id: 101, ...ott }]);
  assert.deepEqual(r.slots[1].units.slice(1), [{ id: 103, ...ott }]);
});

check('an OTT off at its defaults but bound to a pedal: two saved synths each keep one for the pedal, no other send', () => {
  const r = upgradeRig(snap({ bound: boundKinds(null) }), counter());
  for (const s of r.slots) {
    assert.deepEqual(s.units.map((u) => [u.kind, u.bypass]), [['synth', false], ['ott', true]]);
    assert.equal('pending' in s, false);
  }
});

check('no bindings report (null): every send counts as bound, all four migrate bypassed', () => {
  const r = upgradeRig(snap({ slots: [slot({ savedSource: 'off' }), slot({ savedSource: 'off' })], bound: boundKinds(null) }), counter());
  assert.deepEqual(r.slots[0].pending.map((u) => [u.kind, u.bypass]), [['ott', true], ['ring', true], ['echo', true], ['reverb', true]]);
});

check('notes in both slots: the changed RING, ECHO and REVERB keep their values behind slot A, bypassed; one at its defaults goes', () => {
  const plugin = (isEffect) => slot({ plugin: { ref: AMP, isEffect, stored: null } });
  const sends = { ...quietSends(), ott: send('ott', true), echo: send('echo', true, { echoFeedback: 0.6 }), ring: send('ring', true), reverb: send('reverb', false, { reverbLevel: 0.2 }) };
  const up = (...slots) => upgradeRig(snap({ sends, slots }), counter());
  for (const a of [slot(), plugin(false)]) {
    const r = up(a, slot({ defaultSynth: 'bass' }));
    assert.deepEqual(r.slots[0].units.slice(1), [
      { id: 102, kind: 'ott', params: DEFAULTS.ott, bypass: false },
      { id: 103, kind: 'echo', params: { ...DEFAULTS.echo, echoFeedback: 0.6 }, bypass: true },
      { id: 104, kind: 'reverb', params: { reverbLevel: 0.2 }, bypass: true },
    ]);
    assert.deepEqual(kinds(r.slots[1].units), ['synth', 'ott'], 'slot A alone keeps them; the OTT ran on both');
    assert.equal('pending' in r.slots[0] || 'pending' in r.slots[1], false, 'nothing placed twice');
    assertIdsUnique(r);
  }
  // an effect, an Off slot or a plugin the scan could not classify takes input: the sends stay native's to place
  for (const b of [plugin(true), plugin(null), slot({ savedSource: 'off' })]) {
    const r = up(slot(), b);
    assert.deepEqual(kinds(r.slots[0].units), ['synth', 'ott']);
    assert.deepEqual(kinds(r.slots[1].pending), ['ott', 'ring', 'echo', 'reverb']);
  }
});

check("boundKinds reads the InFx actions of the first bindings report", () => {
  const b = (action) => ({ binding: { action } });
  assert.deepEqual(boundKinds([b('inFxEcho'), b('playAll'), b('inFxRing')]), { ott: false, ring: true, echo: true, reverb: false });
  assert.deepEqual(boundKinds([b('inFxReverb')]), { ott: false, ring: false, echo: false, reverb: true });
  assert.deepEqual(boundKinds([b('inFxOtt')]), { ott: true, ring: false, echo: false, reverb: false });
  assert.deepEqual(boundKinds([]), { ott: false, ring: false, echo: false, reverb: false });
});

check('ids come from the mint: slot 0 units, its pending, then slot 1', () => {
  const sends = { ...quietSends(), echo: send('echo', true) };
  const r = upgradeRig(snap({ sends, slots: [slot({ plugin: { ref: AMP, isEffect: true, stored: null } }), slot({ savedSource: 'off' })] }), counter(7));
  assert.deepEqual([r.slots[0].units[0].id, r.slots[0].pending[0].id, r.slots[1].pending[0].id], [7, 8, 9]);
  assertIdsUnique(r);
  const all = upgradeRig(snap({ bound: boundKinds(null), slots: [slot({ plugin: { ref: AMP, isEffect: true, stored: null } }), slot({ savedSource: 'pad' })] }), counter());
  assertIdsUnique(all);
});

// ── the shared fixture (D12: the native record is `lf.rig` v1 unchanged) ─────────────────────────────

check('the fixture: upgradeRig(input) is its record, and serializeRig writes that value (the Rust half: lf-rig tests/fixture.rs)', () => {
  const { input, record } = JSON.parse(readFileSync(new URL('../fixtures/rig-record.json', import.meta.url), 'utf8'));
  const upgraded = upgradeRig(input, counter(1));
  assert.deepEqual(upgraded, record);
  assert.deepEqual(JSON.parse(serializeRig(upgraded)), record);
});

// ── the text the import hands over ─────────────────────────────────────────────────────────────────────

check('the text: a plugin keeps its name inside plugin; an empty pending is not written', () => {
  const plug = { id: 9, kind: 'plugin', plugin: AMP, bypass: false };
  const r = { version: 1, slots: [{ volume: 0.9, units: [plug], pending: [{ id: 4, kind: 'ott', params: DEFAULTS.ott, bypass: true }] }, { volume: 1, units: [], pending: [] }] };
  const text = JSON.parse(serializeRig(r));
  assert.deepEqual(text, { version: 1, slots: [r.slots[0], { volume: 1, units: [] }] });
  assert.equal(text.slots[0].units[0].plugin.name, 'Amp');
});

// ── the boot's bindings decision per chain profile (seat decision on QUESTION 1) ─────────────────────
// The real Tauri platform under the module hooks: once as the JACK app (`__LF_JACK__`),
// once as Windows DEV with `lf.chainNative`. Its `chain.caps` is what
// boot hands `legacyBound`; `known` stands in for `midi.ts` `bindingsKnown`, whose report JACK never sends
// (`linux_audio/input.rs` sends only `held`). The JACK boot itself runs below.

await import('../harness/hooks.ts');
const { legacyBound } = await import('../../src/ui/state/rig-record.ts');
/** The IPC the platform sends, `[command, args]`, and what answers it: `answer(command, args)` per stage. */
let ipc = [];
let answer = (command) => (command === 'rig_open' ? { status: 'absent', volumes: null, notice: null } : undefined);
globalThis.window = {
  __TAURI_INTERNALS__: {
    transformCallback: () => 0,
    unregisterCallback: () => {},
    invoke(command, args) {
      ipc.push([command, args]);
      const a = answer(command, args);
      return a === undefined ? Promise.reject(new Error(`unexpected IPC ${command} ${JSON.stringify(args)}`)) : a instanceof Promise ? a : Promise.resolve(a);
    },
  },
};
globalThis.__importMetaEnv = { DEV: true };
globalThis.__LF_JACK__ = true;
const jack = (await import('../../src/platform/host.tauri.ts?g=1')).tauriPlatform;
delete globalThis.__LF_JACK__;
globalThis.localStorage = { getItem: (key) => (key === 'lf.chainNative' ? '1' : null) };
const windows = (await import('../../src/platform/host.tauri.ts?g=2')).tauriPlatform;
delete globalThis.localStorage;
// A bundled (release) page: DEV is false. JACK runs the chain in every build.
globalThis.__importMetaEnv = { DEV: false };
globalThis.__LF_JACK__ = true;
const jackRelease = (await import('../../src/platform/host.tauri.ts?g=11')).tauriPlatform;
delete globalThis.__LF_JACK__;
globalThis.localStorage = { getItem: (key) => (key === 'lf.chainNative' ? '1' : null) };
const windowsRelease = (await import('../../src/platform/host.tauri.ts?g=13')).tauriPlatform;
delete globalThis.localStorage;
globalThis.__importMetaEnv = { DEV: true };

/** `legacyBound` on `caps` with a `known` that never answers: what it resolved to within one macrotask
 * (`'waiting'` if it still waits) and how often it asked for the report. */
async function decide(caps) {
  let asked = 0;
  const known = () => {
    asked++;
    return new Promise(() => {});
  };
  const bound = await Promise.race([
    Promise.resolve().then(() => legacyBound(caps, known)),
    new Promise((resolve) => setTimeout(() => resolve('waiting'), 0)),
  ]);
  return { bound, asked };
}
/** A JACK v0.8.9 profile's sends: ECHO on with a changed feedback (a built-in JACK seats), RING MOD
 * untouched (off, at its defaults). */
const jackSends = () => ({ ...quietSends(), echo: send('echo', true, { echoFeedback: 0.6 }) });
const inputFed = () => [slot({ savedSource: 'off' }), slot({ savedSource: 'off' })];
const ECHO_CHANGED = { kind: 'echo', params: { echoTime: 1, echoFeedback: 0.6, echoLevel: 0.5 }, bypass: false };

async function asyncCheck(name, fn) {
  try {
    await fn();
    passed++;
  } catch (e) {
    failed++;
    console.error(`FAIL: ${name}\n  ${e.message}`);
  }
}

await asyncCheck('JACK chain profile: the native rig record is on, over rig_open', async () => {
  ipc = [];
  assert.equal(jack.chain.available, true, 'the JACK chain profile');
  assert.equal(jack.pluginHost.available, false, 'no legacy slot host on the JACK chain profile');
  assert.equal(jack.rig.available, true, 'the rig follows the chain on JACK');
  assert.deepEqual(await jack.rig.open(), { status: 'absent', volumes: null, notice: null });
  assert.deepEqual(ipc.map(([c]) => c), ['rig_open']);
});

await asyncCheck('JACK release page: the injected marker alone selects the chain', () => {
  assert.equal(jackRelease.chain.available, true, 'a bundled JACK page has no chain');
  assert.equal(jackRelease.rig.available, true, 'the rig follows the chain');
  assert.equal(jackRelease.pluginHost.available, false, 'legacy slots shown while native runs the chain');
});

await asyncCheck('release page control: Windows release stays legacy', () => {
  assert.equal(windowsRelease.chain.available, false, 'Windows release ignores lf.chainNative');
  assert.equal(windowsRelease.pluginHost.available, true);
});

// The plugin library (scan, folders, the Plugins page, the Rescan) is apart from the legacy slots: every Tauri
// profile has it, the JACK chain's release page included, whose slot host is off; the page's gate reads it.
await asyncCheck('the plugin library on every Tauri profile, and the Plugins page with it on the JACK chain', async () => {
  const profiles = { 'JACK chain DEV': jack, 'JACK chain release': jackRelease, 'Windows chain DEV': windows, 'Windows release': windowsRelease };
  for (const [name, p] of Object.entries(profiles)) assert.equal(p.pluginHost.library, true, `${name}: the plugin library`);
  const { pluginsPageShown } = await import('../../src/ui/state/plugin-folders.ts?g=14');
  assert.equal(pluginsPageShown(true, jackRelease.pluginHost), true, 'the JACK chain release page shows the Plugins page');
  assert.equal(pluginsPageShown(true, { library: false }), false, 'a JACK page without a library hides it');
  assert.equal(pluginsPageShown(false, { library: false }), true, 'the browser build keeps its page (no library: the lamp off)');
});

await asyncCheck('JACK chain profile: legacyBound binds no send and asks for no bindings report', async () => {
  const { bound, asked } = await decide(jack.chain.caps);
  assert.notEqual(bound, 'waiting', 'the JACK branch waits for a bindings report that never comes');
  assert.equal(asked, 0, 'the JACK branch asks for a bindings report');
  assert.deepEqual(bound, { ott: false, ring: false, echo: false, reverb: false });
});

await asyncCheck('Windows chain mode keeps its path: it waits for the report, and none counts every send as bound', async () => {
  assert.equal(windows.chain.available && windows.rig.available, true, 'Windows DEV with lf.chainNative');
  const { bound, asked } = await decide(windows.chain.caps);
  assert.equal([bound, asked].join(), 'waiting,1', 'Windows waits for its first bindings report');
  const timedOut = await legacyBound(windows.chain.caps, () => Promise.resolve(null));
  assert.deepEqual(timedOut, boundKinds(null));
  const r = upgradeRig(snap({ sends: jackSends(), bound: timedOut, slots: inputFed() }), counter());
  assert.deepEqual(r.slots[0].pending.map((u) => [u.kind, u.bypass]), [['ott', true], ['ring', true], ['echo', false], ['reverb', true]]);
  const reported = await legacyBound(windows.chain.caps, () => Promise.resolve([{ binding: { action: 'inFxRing' } }]));
  assert.deepEqual(reported, { ott: false, ring: true, echo: false, reverb: false });
});

// ── the JACK chain profile's boot, as it runs (review: the guard bypassed boot) ─────────────────────────
// The real `bootEngine` (`src/app/boot.ts`) on the real Tauri platform as the JACK chain profile, its whole
// module graph one fresh generation, over a v0.8.9 profile in storage read by the real resolvers
// (`instrument.ts`, `engine-store.ts`): slot A the legacy recall's CLAP effect at its untouched level (no
// `lf.pluginGain` key), slot B Off, ECHO on with a changed feedback, RING MOD untouched. The IPC stub
// answers what boot asks up to the import: the feed (never a frame), `rig_open` absent, `host_init`, the
// device lists, `engine_open` (a JACK device), `plugin_scan_paths` (the effect, a beat later: the full `plugin_scan` must wait for it) and `rig_import`. The
// bindings report is native MIDI's and JACK sends none, so a boot that asked for it would wait
// NATIVE_WAIT_MS (2 s) and get none, and every send would migrate: the import's time and its missing RING
// MOD are the witnesses that boot asked zero times. What it cannot see: native's side of each answer
// (`src-tauri/src/linux_audio/rig_tests.rs`), and the autosave's IndexedDB (absent in Node: its restore
// logs one line and boot goes on).

const AMP_JACK = { format: 'clap', path: '/usr/lib/clap/Amp.clap', id: 'amp.id', name: 'Amp' };
const NATIVE_WAIT_MS = 2000;
await asyncCheck('JACK boot: the scan of the legacy plugin (the full scan only after it), then one import: the effect at 0.9, the edited ECHO, no RING MOD, no bindings wait', async () => {
  const store = new Map(Object.entries({
    'lf.rigRecall': JSON.stringify([AMP_JACK, null]),
    'lf.slotSource.1': 'off',
    'lf.inputSend.echo': '1',
    'lf.inputSend.echoFeedback': '0.6',
  }));
  globalThis.localStorage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => void store.set(k, String(v)),
    removeItem: (k) => void store.delete(k),
  };
  const DEVICE = { backend: 'Jack', sampleRate: 48000, block: 128, inputName: 'system', outputName: 'system', alignFrames: 0, inputFrames: 0, inputOpen: true };
  let imported = null;
  const opened = Promise.withResolvers();
  const scans = [];
  ipc = [];
  answer = (command, args) => {
    switch (command) {
      case 'plugin:event|listen': return 1;
      case 'engine_feed': return new Promise(() => {});
      case 'rig_open': return { status: 'absent', volumes: null, notice: null };
      case 'host_init': return 7;
      case 'plugin_list_input_devices':
      case 'plugin_list_output_devices': return opened.promise.then(() => []); // the open does not wait for them
      case 'engine_open': opened.resolve(); return DEVICE;
      // Native runs one scan at a time (`host/scan.rs`'s lock): the targeted scan answers a beat later, and the
      // full scan must not be asked for before it did, or the import would wait behind the whole library.
      case 'plugin_scan_paths':
        scans.push('paths asked');
        return new Promise((resolve) => setTimeout(() => {
          scans.push('paths answered');
          resolve(args.paths.includes(AMP_JACK.path) ? [{ ...AMP_JACK, isEffect: true }] : []);
        }, 50));
      case 'plugin_scan':
        scans.push('full asked');
        return [{ ...AMP_JACK, isEffect: true }];
      case 'rig_import':
        imported = { text: JSON.parse(args.text), epoch: args.frontendEpoch, at: Date.now() };
        return { status: 'present', volumes: [0.9, 1], notice: null };
    }
    return undefined;
  };
  const errors = [];
  const consoleError = console.error;
  console.error = (...line) => void errors.push(line.map(String).join(' '));
  globalThis.isTauri = true;
  globalThis.__LF_JACK__ = true;
  let dispose = () => {};
  try {
    const { bootEngine } = await import('../../src/app/boot.ts?g=3');
    const { rigRecallDone } = await import('../../src/ui/state/rig-recall.ts?g=3');
    const began = Date.now();
    dispose = bootEngine();
    await Promise.race([rigRecallDone(), new Promise((resolve) => setTimeout(resolve, 3 * NATIVE_WAIT_MS))]);
    const boot = errors.filter((l) => l.startsWith('[app]') || l.startsWith('[rig-recall]'));
    assert.deepEqual(boot, [], 'boot and the handover log no failure');
    assert.ok(imported, `rig_import was sent (IPC: ${ipc.map(([c]) => c).join(', ')})`);
    assert.equal(imported.epoch, 7, "the import carries host_init's epoch");
    assert.ok(imported.at - began < NATIVE_WAIT_MS, `the import waited ${imported.at - began} ms: no bindings report is waited for on JACK`);
    const [a, b] = imported.text.slots;
    assert.deepEqual([a.units.map((u) => [u.kind, u.plugin]), a.volume], [[['plugin', AMP_JACK]], 0.9], "slot A: the legacy effect, its untouched level the effect default");
    assert.equal(a.volume, defaultPluginLevel(true));
    assert.deepEqual(ipc.filter(([c]) => c === 'plugin_scan_paths').map(([, a]) => a.paths), [[AMP_JACK.path]], "the legacy plugin's own path is scanned, once");
    assert.deepEqual([b.units, b.volume], [[], 1], 'slot B: Off, its input level');
    assert.deepEqual(ipc.filter(([c]) => c === 'plugin_scan').map(([, a]) => a), [{ force: false }], "the library's full scan runs once, with no legacy slot host");
    assert.deepEqual(scans, ['paths asked', 'paths answered', 'full asked'], "the full scan is asked for only once the legacy plugin's own scan answered");
    assert.deepEqual(errors.filter((l) => l.startsWith('[instrument]')), [], 'the full scan logs no failure');
    for (const s of [a, b]) {
      assert.deepEqual(s.pending.map(({ id: _id, ...u }) => u), [ECHO_CHANGED], 'the edited ECHO with its value, and no untouched RING MOD (nor any send bound)');
    }
  } finally {
    dispose();
    console.error = consoleError;
    delete globalThis.isTauri;
    delete globalThis.__LF_JACK__;
    delete globalThis.localStorage;
  }
});

console.log(`=== RESULT: ${passed}/${passed + failed} checks passed, ${failed} failed ===`);
process.exit(failed === 0 ? 0 : 1);
