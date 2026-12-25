// verify/guards/legacy-profiles.mjs — the localStorage the released Windows builds wrote themselves
// (`verify/fixtures/legacy-profiles.json`), each opened by today's page: the real `bootEngine` on the real
// Tauri platform as the Windows chain profile, a fresh module graph per profile, up to its one `rig_import`.
// The record handed to native is compared with what that release SHOWED at its own next launch: per slot the
// source (a plugin's format, path and id; a synth), its level, the input sends in order with their values and
// on/off. The expectation is built here from `showed`, never from the upgrade's own code.
//
// The fixture: each tag's page served from its own checkout, driven by its own controls (the source picker, the
// slot fader, IN FX) on that release's engine fake with a scripted plugin host, then reloaded; `storage` is
// the whole localStorage after that second launch, `scan` the plugin list the host answered, `showed` the
// pickers and faders as read and the sends as the release told its engine. Two entries start on an earlier
// release's dump (an updated install). Plugin names and paths are made up.
//
// A known difference is listed (`DIFFERS`), held exact and printed, never folded into the expectation: where both
// slots play notes, ECHO, REVERB and RING MOD that were on come bypassed in slot A (they worked on the live
// input alone, so they were silent there). The sends' order is checked, not how they sound in series. A plugin slot is handed every send: native drops what an
// instrument does not take once it activates (`src-tauri/crates/lf-rig/src/place.rs`), which this cannot see,
// nor any sound, tone file or real plugin.
// Run: node verify/guards/legacy-profiles.mjs

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import '../harness/hooks.ts';

const profiles = JSON.parse(readFileSync(new URL('../fixtures/legacy-profiles.json', import.meta.url), 'utf8'));

/** The synth picker's order and each one's level param: what `instrument` in a SYNTH's params counts in. */
const SYNTHS = [['lead', 'gainLead'], ['bass', 'gainBass'], ['pad', 'gainPad'], ['piano', 'gainPiano'], ['organ', 'gainOrgan'], ['drum', 'gainDrum']];
/** The sends in the chain's order, with the defaults every release gave them. */
const SENDS = {
  ott: { ottDepth: 0.5, ottTime: 0.5, ottUpward: 1, ottDownward: 1 },
  ring: { ringFreq: 440, ringLevel: 0.5 },
  echo: { echoTime: 1, echoFeedback: 0.4, echoLevel: 0.5 },
  reverb: { reverbLevel: 0.5 },
};

/** What the record holds otherwise than the release showed, per profile. */
const DIFFERS = {
  'v0.1.1: two synths; echo and reverb on, changed': ['echo on, now bypassed', 'reverb on, now bypassed'],
  'v0.6.0: two synths; echo and ring on, reverb off, all changed': ['ring on, now bypassed', 'echo on, now bypassed'],
  'v0.9.0: two synths; OTT, echo, reverb and ring on, changed': ['ring on, now bypassed', 'echo on, now bypassed', 'reverb on, now bypassed'],
};

/** What the record must hold for what the release showed. */
function expected({ showed, scan }) {
  const isSynth = (source) => SYNTHS.some(([id]) => id === source);
  const playsNotes = ({ source }) => isSynth(source) || scan.find((d) => d.path === source.path && d.id === source.id)?.isEffect === false;
  const noInput = showed.slots.every(playsNotes);
  const moved = (kind) => Object.entries(SENDS[kind]).some(([k, v]) => showed.sends[kind].params[k] !== v);
  const kept = Object.keys(SENDS).filter((kind) => showed.sends[kind] && (showed.sends[kind].on || moved(kind)));
  return showed.slots.map(({ source, level }, n) => ({
    // a slot nobody chose a source for is Off, its fader not drawn: the input level stands at unity
    source: source === 'unset' ? 'off' : source,
    level: source === 'unset' ? 1 : level,
    sends: kept
      .filter((kind) => kind === 'ott' || (noInput ? n === 0 : !isSynth(source)))
      .map((kind) => ({ kind, on: showed.sends[kind].on, params: showed.sends[kind].params }))
      // two note sources: slot A's sends stand in the chain already, the OTT follows once native places it
      .sort((a, b) => (noInput ? Number(a.kind === 'ott') - Number(b.kind === 'ott') : 0)),
  }));
}

/** The same reading of the record. */
function held(record, storage) {
  return record.slots.map((slot) => {
    const [head, ...rest] = slot.units;
    const plugin = head?.kind === 'plugin' ? head.plugin : null;
    const synth = head?.kind === 'synth' ? SYNTHS[head.params.instrument] : null;
    if (head) assert.equal(head.bypass, false, 'the source is on');
    if (synth) {
      const stored = Object.fromEntries(SYNTHS.map(([id, gain]) => [gain, Number(storage[`lf.synthGain.${id}`] ?? 1)]));
      assert.deepEqual({ ...head.params, instrument: undefined }, { ...stored, instrument: undefined }, "every synth's level");
    }
    return {
      source: plugin ? { format: plugin.format, path: plugin.path, id: plugin.id } : synth ? synth[0] : 'off',
      level: synth ? slot.volume * head.params[synth[1]] : slot.volume,
      sends: [...(plugin || synth ? rest : slot.units), ...(slot.pending ?? [])].map(({ kind, bypass, params }) => ({ kind, on: !bypass, params })),
    };
  });
}

/** One launch of today's Windows chain page over `storage`: the text of its one import, parsed. */
async function open({ storage, scan }, generation) {
  const store = new Map(Object.entries({ ...storage, 'lf.chainNative': '1' }));
  globalThis.localStorage = {
    get length() { return store.size; },
    key: (i) => [...store.keys()][i] ?? null,
    getItem: (k) => store.get(k) ?? null,
    setItem: (k, v) => void store.set(k, String(v)),
    removeItem: (k) => void store.delete(k),
  };
  const callbacks = [];
  const device = { backend: 'Wasapi', sampleRate: 48000, block: 128, inputName: 'In', outputName: 'Out', alignFrames: 0, inputFrames: 0, inputOpen: true };
  const imports = [];
  /** Native MIDI's first report: no learned pedal. */
  const subscribeMidi = ({ channel }) => {
    queueMicrotask(() => callbacks[channel.id]({ index: 0, message: { bindings: { revision: 1, bindings: [] } } }));
    return 1;
  };
  const answers = {
    'plugin:event|listen': () => 1,
    rig_open: () => ({ status: 'absent', volumes: null, notice: null }),
    host_init: () => 7,
    midi_subscribe: subscribeMidi,
    midi_subscribe_chain: subscribeMidi,
    engine_open: () => device,
    engine_status: () => device,
    engine_feed: () => new Promise(() => {}),
    engine_feed_ack: () => false,
    plugin_list_input_devices: () => [],
    plugin_list_output_devices: () => [],
    plugin_scan_paths: ({ paths }) => scan.filter((d) => paths.includes(d.path)),
    plugin_scan: () => scan,
    rig_import: ({ text }) => {
      imports.push(JSON.parse(text));
      return { status: 'present', volumes: imports[0].slots.map((s) => s.volume), notice: null };
    },
  };
  globalThis.window = { __TAURI_INTERNALS__: {
    transformCallback: (cb) => callbacks.push(cb) - 1,
    unregisterCallback: () => {},
    invoke: async (command, args) => {
      if (!(command in answers)) throw new Error(`no answer for ${command}`);
      return answers[command](args);
    },
  } };
  globalThis.__importMetaEnv = { DEV: true };
  globalThis.isTauri = true;
  const errors = [];
  const consoleError = console.error;
  console.error = (...line) => void errors.push(line.map(String).join(' '));
  let stop = () => {};
  let dispose = () => {};
  try {
    const { startMidi } = await import(`../../src/ui/state/midi.ts?g=${generation}`);
    const { bootEngine } = await import(`../../src/app/boot.ts?g=${generation}`);
    const { rigRecallDone } = await import(`../../src/ui/state/rig-recall.ts?g=${generation}`);
    stop = startMidi();
    dispose = bootEngine();
    await Promise.race([rigRecallDone(), new Promise((resolve) => setTimeout(resolve, 6000))]);
    assert.deepEqual(errors.filter((l) => /^\[(app|rig-recall|midi|host\.tauri)\]/.test(l)), [], 'the launch logs no failure');
    assert.equal(imports.length, 1, `one import: ${errors.join('\n')}`);
    return imports[0];
  } finally {
    stop();
    dispose();
    console.error = consoleError;
  }
}

let failed = 0;
for (const [i, profile] of profiles.entries()) {
  const name = `${profile.release}: ${profile.name}`;
  try {
    const [now, then] = [held(await open(profile, 100 + i), profile.storage), expected(profile)];
    const differs = [];
    for (const [n, slot] of then.entries()) {
      for (const [at, send] of slot.sends.entries()) {
        const got = now[n].sends[at];
        if (!(name in DIFFERS) || got?.kind !== send.kind || got.on === send.on) continue;
        differs.push(`${send.kind} ${send.on ? 'on, now bypassed' : 'off, now on'}`);
        got.on = send.on;
      }
    }
    assert.deepEqual(now, then);
    assert.deepEqual(differs, DIFFERS[name] ?? [], 'the known differences');
    console.log(`${differs.length ? 'differs  ' : 'same rig '} ${name}${differs.length ? ` (${differs.join('; ')})` : ''}`);
  } catch (e) {
    failed++;
    console.error(`FAIL: ${name}\n  ${e.message}`);
  }
}
console.log(`=== RESULT: ${profiles.length - failed}/${profiles.length} checks passed, ${failed} failed ===`);
process.exit(failed === 0 ? 0 : 1);
