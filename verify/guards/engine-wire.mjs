// verify/guards/engine-wire.mjs — the TS half of the engine wire's fixture check, and the session
// bytes' TS codec (`engine_snapshot`'s stems and an export's master: `src-tauri/src/engine_io/session.rs`
// owns the layout; its engine_io tests read the Rust half).
//
// `verify/fixtures/engine-wire.json` holds one example of every command (including the chain's unit
// commands), engine event and device event, plus device requests, statuses, feed frames (including
// per-slot `chains`), snapshot headers and load headers (each track's mix in
// session.json's track shape); `src-tauri/src/engine_io/wire.rs`'s cargo test parses each entry and writes it back
// unchanged. This guard runs the REAL TS decoders
// (`src/platform/engine-wire.ts`) over the same entries: every entry parses, every field the Rust side
// writes is one the TS side reads (a field TS would ignore fails here), every variant is covered, and a
// drifted name (snake_case, a wrong case, an unknown variant) is refused. It cannot see Tauri's IPC or
// serde itself; the cargo test holds the Rust half.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  SCOPE_SOURCES,
  TIME_SIGNATURES,
  decodeCommand,
  decodeDeviceEvent,
  decodeDeviceRequest,
  decodeDeviceStatus,
  decodeEvent,
  decodeFeedFrame,
  decodeLoadSession,
  decodeOpenError,
  decodeSnapshot,
  encodeSessionBytes,
  isUnitCommand,
  splitSessionBytes,
} from '../../src/platform/engine-wire.ts';
import { defaultLaneMix, fakeMixModel } from '../../src/platform/host.web.ts';
import { FX_META, FX_PARAM_DEFS, INPUT_SEND_PARAMS, defaultFxStates } from '../../src/params.ts';
import { validateFxStates } from '../../src/ui/state/fx-metadata.ts';

const fixture = JSON.parse(readFileSync(new URL('../fixtures/engine-wire.json', import.meta.url), 'utf8'));

let passed = 0;
let failed = 0;
function check(name, fn) {
  try {
    fn();
    passed++;
  } catch (err) {
    failed++;
    console.error(`FAIL ${name}: ${err.message}`);
  }
}

/** An externally tagged value's variant name and payload. */
const tag = (v) => (typeof v === 'string' ? [v, undefined] : Object.entries(v)[0]);

/** The keys of a JSON object, sorted. */
const keys = (o) => Object.keys(o).sort();

const COMMANDS = [
  'RecDub', 'PlayStop', 'Stop', 'Undo', 'Reverse', 'Copy', 'CopyWide', 'Trim', 'Clear', 'PlayAll', 'StopAll', 'ClearAll', 'Action',
  'ActionOn', 'SelectTrack', 'SetBpm', 'SetMeter', 'SetMetronome', 'SetClickVolume', 'SetMasterVolume', 'SetMasterMute',
  'SetLoopEndStop', 'SetFadeBars', 'SetFixedLength', 'SetFixedBars', 'SetRetake', 'SetAutoRecord', 'SetAutoSensitivity',
  'SetVolume', 'SetMute', 'SetDubFeedback', 'SetPan', 'SetFxParam', 'SetFxBypass', 'SelectInstrument', 'NoteOn', 'NoteOff', 'PitchBend', 'Modulation',
  'AllNotesOff', 'SetSlotLive', 'SetSlotGain', 'SetInstrumentGain', 'SetInputSend', 'SetInputSendParam', 'Press', 'SetScope',
  'SetTuner', 'SetUnitBypass', 'SetUnitParam', 'SetChain',
];
const ACTIONS = [
  'RecDub', 'PlayStop', 'Undo', 'Clear', 'NextTrack', 'PrevTrack', 'PlayAll', 'StopAll', 'Mute', 'Reverse', 'Copy', 'CopyWide',
  'Halve', 'Hold', 'Release', 'FadeAll', 'Tuner', 'Toggle', 'ToggleUnit',
];
const TOGGLES = [
  'Click', 'EndStop', 'Fixed', 'Retake', 'AutoRec', 'Send:echo', 'Send:reverb', 'Send:ring', 'Send:ott', 'Live:0', 'Live:1',
  'Units:ott', 'Units:echo', 'Units:reverb', 'Units:ring',
];
const REFUSALS = [
  'Stopping', 'PlayFirst', 'Reversed', 'OtherRecording', 'Empty', 'NoUndo', 'NoClear', 'ConfirmClear', 'Capturing', 'NoTrim',
  'NoMute', 'NoReverse', 'NoCopy', 'NoFreeLane', 'Fading', 'NoFade', 'FixedCapturing', 'FixedRetake', 'RetakeCapturing',
  'AutoRecCapturing', 'AutoRecLocked', 'TunerCapturing',
];
const EVENTS = ['Lane', 'Transport', 'Beat', 'Selected', 'Refused', 'TakeRejected', 'PassDropped', 'Copied', 'Cleared', 'Muted', 'Mix', 'Toggled', 'Tuner'];
const DEVICE_EVENTS = ['Lost', 'Recovered', 'Fallback', 'ShareLost', 'EngineFaulted', 'LoopsDropped'];

// ── Commands: the TS side sends these; each fixture example is one the TS types accept as is ────────
for (const c of fixture.commands) {
  check(`command ${JSON.stringify(c)}`, () => assert.deepEqual(decodeCommand(structuredClone(c)), c));
}
check('the fixture covers every command the TS side can send', () =>
  assert.deepEqual([...new Set(fixture.commands.map((c) => tag(c)[0]))].sort(), [...COMMANDS].sort()),
);
check('the fixture sends every note target', () => {
  const targets = fixture.commands.filter((c) => c.SelectInstrument !== undefined).map((c) => tag(c.SelectInstrument)[0]);
  assert.deepEqual([...new Set(targets)].sort(), ['Builtin', 'Off', 'Slot']);
});
check('the fixture sends every hands-free action', () => {
  const actions = fixture.commands.map((c) => c.Action ?? c.ActionOn?.[1]).filter((a) => a !== undefined).map((a) => tag(a)[0]);
  assert.deepEqual([...new Set(actions)].sort(), [...ACTIONS].sort());
});
check('the fixture toggles every toggled setting', () => {
  const toggles = fixture.commands
    .map((c) => c.Action ?? c.ActionOn?.[1])
    .filter((a) => a?.Toggle !== undefined)
    .map((a) => (typeof a.Toggle === 'string' ? a.Toggle : Object.entries(a.Toggle).map(([k, v]) => `${k}:${v}`)[0]));
  assert.deepEqual([...new Set(toggles)].sort(), [...TOGGLES].sort());
});
check('isUnitCommand is true for the fixture\'s unit commands and kind toggles only', () => {
  const unit = fixture.commands.filter((c) => isUnitCommand(c));
  assert.deepEqual(unit, [
    { Action: { Toggle: { Units: 'ott' } } },
    { Action: { Toggle: { Units: 'echo' } } },
    { ActionOn: [3, { Toggle: { Units: 'reverb' } }] },
    { Action: { Toggle: { Units: 'ring' } } },
    { SetUnitBypass: [7, true] },
    { SetUnitParam: [7, 'echoLevel', 0.5] },
    { Action: { ToggleUnit: 7 } },
    { ActionOn: [2, { ToggleUnit: 9 }] },
  ]);
});
check('a Toggle.Units naming no built-in effect kind is refused', () => {
  for (const kind of ['plugin', 'synth', 'Echo']) {
    assert.throws(() => decodeCommand({ Action: { Toggle: { Units: kind } } }), undefined, kind);
  }
});

// ── Events: every field the Rust side writes is read ────────────────────────────────────────────────
/** The decoded event back in the wire's shape, from the fields the decoder produced. */
function rewire(ev) {
  const { type, ...fields } = ev;
  return { [type]: fields };
}
for (const e of fixture.events) {
  check(`event ${tag(e)[0]} reads every field`, () => assert.deepEqual(rewire(decodeEvent(structuredClone(e))), e));
}
check('the fixture covers every event', () =>
  assert.deepEqual([...new Set(fixture.events.map((e) => tag(e)[0]))].sort(), [...EVENTS].sort()),
);
check('the fixture answers every refusal', () => {
  const reasons = fixture.events.map((e) => e.Refused?.reason).filter((r) => r !== undefined);
  assert.deepEqual([...new Set(reasons)].sort(), [...REFUSALS].sort());
});

// ── Device events, requests, statuses ────────────────────────────────────────────────────────────────
for (const d of fixture.deviceEvents) {
  check(`device event ${tag(d)[0]}`, () => {
    const decoded = decodeDeviceEvent(structuredClone(d));
    const [name, payload] = tag(d);
    assert.equal(decoded.type, name);
    if (name === 'Recovered' || name === 'Fallback') assert.deepEqual(decoded.status, payload);
    else if (payload !== undefined) assert.deepEqual(keys(decoded).filter((k) => k !== 'type'), keys(payload));
  });
}
check('the fixture covers every device event', () =>
  assert.deepEqual([...new Set(fixture.deviceEvents.map((d) => tag(d)[0]))].sort(), [...DEVICE_EVENTS].sort()),
);
// ── Open errors: a refusal reads as one, with every field; a failure is its text ───────────────────
for (const e of fixture.openErrors) {
  check(`open error ${JSON.stringify(e)}`, () => {
    const decoded = decodeOpenError(structuredClone(e));
    if (typeof e === 'string') return assert.deepEqual(decoded, { type: 'Failed', text: e });
    const [name, payload] = tag(e);
    assert.deepEqual(rewire(decoded), { [name]: payload });
  });
}
check('the fixture has a refusal and a failure', () =>
  assert.deepEqual([...new Set(fixture.openErrors.map((e) => (typeof e === 'string' ? 'Failed' : tag(e)[0])))].sort(), ['Failed', 'RateChange']),
);
check('a refusal with a drifted field is refused', () =>
  assert.throws(() => decodeOpenError({ RateChange: { device: 'x', from_rate: 44100, to: 48000 } })),
);

for (const r of fixture.deviceRequests) {
  check(`device request ${JSON.stringify(r)}`, () => assert.deepEqual(decodeDeviceRequest(structuredClone(r)), r));
}
check('a device request from before the rate pick asks for the device rate (null, as Rust reads it)', () => {
  const old = { backend: 'Wasapi', input: null, output: null, inputChannels: [null, 1], buffer: 256 };
  assert.deepEqual(decodeDeviceRequest(structuredClone(old)), { ...old, sampleRate: null });
});
check('a device request reads each slot pick in the engine shape: null, a channel, [left, right]', () => {
  const picks = { backend: 'Asio', input: null, output: null, inputChannels: [[2, 3], null], buffer: null, sampleRate: null };
  assert.deepEqual(decodeDeviceRequest(structuredClone(picks)), picks);
  assert.ok(fixture.deviceRequests.some((r) => r.inputChannels?.some(Array.isArray)), 'the fixture carries a pair');
});
for (const s of fixture.deviceStatuses) {
  check(`device status ${s.backend}`, () => assert.deepEqual(decodeDeviceStatus(structuredClone(s)), s));
}
check('the fixture status reads a pair on a slot', () => assert.ok(fixture.deviceStatuses.some((s) => s.inputChannels.some(Array.isArray))));
check('a status carries the pick each read answers, auto as null, apart from the read where it falls back', () => {
  assert.ok(fixture.deviceStatuses.some((s) => s.inputRequests.some((p, i) => JSON.stringify(p) !== JSON.stringify(s.inputChannels[i]))), 'a fallback');
  assert.ok(fixture.deviceEvents.some((e) => e.Recovered?.inputRequests.includes(null)), 'auto');
  const s = structuredClone(fixture.deviceStatuses[0]);
  delete s.inputRequests;
  assert.equal('inputRequests' in decodeDeviceStatus(s), false, 'a scripted frame may leave it out');
});
check('a meter peak per side; a scripted one number per slot reads on both sides', () => {
  assert.ok(fixture.feed.some((f) => f.meter?.peak.some(([l, r]) => l !== r)), 'the fixture carries two sides apart');
  const f = { ...structuredClone(fixture.feed[0]), meter: { peak: [0.5, [0.25, 0.125]], clip: [false, true] } };
  assert.deepEqual(decodeFeedFrame(f).meter, { peak: [[0.5, 0.5], [0.25, 0.125]], clip: [false, true], record: 0 });
});

// ── Feed frames: the whole frame is read, including the three states of `status` ──────────────────
for (const f of fixture.feed) {
  check(`feed frame ${f.seq}`, () => {
    const decoded = decodeFeedFrame(structuredClone(f));
    // `scope`, `tuner` and `catchUp` have decoded defaults; `status` mirrors its own absence.
    assert.deepEqual(keys(decoded), keys({ scope: null, tuner: null, catchUp: false, ...f }), 'the same top-level fields');
    assert.equal(decoded.seq, f.seq);
    assert.equal(decoded.reset, f.reset);
    assert.equal(decoded.catchUp, f.catchUp ?? false);
    assert.deepEqual(decoded.events.map(rewire), f.events);
    assert.equal(decoded.device.length, f.device.length);
    if ('status' in f) assert.deepEqual(decoded.status, f.status);
    if ('settings' in f) assert.deepEqual(decoded.settings, f.settings);
    if ('live' in f) assert.deepEqual(decoded.live, f.live);
    if ('chains' in f) assert.deepEqual(decoded.chains, f.chains);
    if ('unitMeters' in f) assert.deepEqual(decoded.unitMeters, f.unitMeters);
    assert.deepEqual(decoded.anchor, f.anchor);
    assert.deepEqual(decoded.meter, f.meter);
    assert.deepEqual(decoded.peaks, f.peaks);
    assert.deepEqual(decoded.scope, f.scope ?? null);
    assert.deepEqual(decoded.tuner, f.tuner ?? null);
  });
}
check('every reset frame carries chains, and non-reset frames both carry and omit it', () => {
  assert.ok(fixture.feed.filter((f) => f.reset).every((f) => 'chains' in f), 'every reset frame carries chains');
  assert.ok(fixture.feed.some((f) => !f.reset && 'chains' in f), 'a non-reset frame carries chains');
  assert.ok(fixture.feed.some((f) => !f.reset && !('chains' in f)), 'a non-reset frame omits chains');
  const chains = fixture.feed.flatMap((f) => f.chains ?? []);
  assert.ok(chains.some((c) => c.reseating) && chains.some((c) => !('reseating' in c)), 'reseating present and absent');
  const units = chains.flatMap((c) => c.units);
  for (const flag of ['parked', 'held', 'reloading', 'error']) {
    assert.ok(units.some((u) => flag in u) && units.some((u) => !(flag in u)), `${flag} present and absent`);
  }
  const waits = fixture.feed.flatMap((f) => f.chains ?? []).map((c) => c.restoring);
  assert.ok(waits.includes(true) && waits.includes(undefined), 'restoring present and absent');
});
check('the fixture has a frame carrying unit meters (an OTT\'s with bands, one without) and frames carrying none', () => {
  const meters = fixture.feed.flatMap((f) => f.unitMeters ?? []);
  assert.ok(meters.some((m) => m.bands !== undefined) && meters.some((m) => m.bands === undefined), 'bands present and absent');
  assert.ok(fixture.feed.some((f) => f.unitMeters === undefined), 'and a frame with the field absent');
  const f = { ...structuredClone(fixture.feed[1]), unitMeters: [{ unit: 3, out: [0.5, 0.5], bands: [] }] };
  assert.throws(() => decodeFeedFrame(f), undefined, 'an OTT meter carries three bands');
});
check('the fixture has a frame carrying scope columns and frames carrying none', () => {
  const carried = fixture.feed.filter((f) => f.scope !== undefined);
  assert.equal(carried.length, 1);
  const { min, max } = carried[0].scope;
  assert.equal(min.length, SCOPE_SOURCES, 'one array per source');
  assert.ok([...min, ...max].every((c) => c.length === min[0].length), 'every array holds the same columns');
  assert.ok(fixture.feed.some((f) => f.scope === undefined), 'and a frame with the field absent');
});
check('the fixture has a frame carrying a pitched tuner reading, one with no pitch, and frames carrying none', () => {
  const readings = fixture.feed.filter((f) => f.tuner !== undefined).map((f) => f.tuner);
  assert.ok(readings.some((t) => typeof t.hz === 'number' && t.hz > 0), 'a pitch');
  assert.ok(readings.some((t) => t.hz === null), 'no pitch: null, never 0');
  assert.ok(fixture.feed.some((f) => f.tuner === undefined), 'and a frame with the field absent');
  assert.ok(fixture.feed.every((f) => !f.reset || f.tuner === undefined), 'a reset frame never carries one');
});
check('a tuner reading above 0 dBFS decodes (the host only floors the level; an over-range input reads above 0)', () => {
  const f = decodeFeedFrame({ ...structuredClone(fixture.feed[1]), tuner: { hz: 110, level: 3.2 } });
  assert.deepEqual(f.tuner, { hz: 110, level: 3.2 });
});
check('the fixture has a reset frame that carries the tuner on', () =>
  assert.ok(fixture.feed.some((f) => f.reset && f.events.some((e) => e.Tuner?.on === true))),
);
check('the fixture has a reset frame with remembered settings', () =>
  assert.ok(fixture.feed.some((f) => f.reset && Array.isArray(f.settings) && f.settings.length > 0)),
);
check('the fixture has a device that opened without input', () => {
  const statuses = [
    ...fixture.deviceStatuses,
    ...fixture.feed.map((f) => f.status).filter(Boolean),
    ...fixture.deviceEvents.map((d) => d.Recovered ?? d.Fallback).filter(Boolean),
  ];
  assert.ok(statuses.some((s) => s.inputOpen === false));
});
check('the fixture has a status that is set, null and absent', () => {
  const statuses = fixture.feed.map((f) => ('status' in f ? (f.status === null ? 'null' : 'set') : 'absent'));
  assert.deepEqual([...new Set(statuses)].sort(), ['absent', 'null', 'set']);
});

// ── A drifted name is refused, not silently read ─────────────────────────────────────────────────────
const lane = fixture.events.find((e) => tag(e)[0] === 'Lane');
const refused = {
  'a snake_case field': () => {
    const e = structuredClone(lane);
    e.Lane.info.auto_armed = e.Lane.info.autoArmed;
    delete e.Lane.info.autoArmed;
    decodeEvent(e);
  },
  'a lane state in another case': () => {
    const e = structuredClone(lane);
    e.Lane.info.state = 'PLAYING';
    decodeEvent(e);
  },
  'an unknown event': () => decodeEvent({ Tempo: { frame: 0 } }),
  'a PascalCase FX param': () => decodeCommand({ SetFxParam: [0, 'Cutoff', 1] }),
  'an instrument by its Rust name': () => decodeCommand({ SelectInstrument: { Builtin: 'drums' } }),
  'an input send by its Rust name': () => decodeCommand({ SetInputSend: ['Echo', true] }),
  'a toggled send by its Rust name': () => decodeCommand({ Action: { Toggle: { Send: 'Echo' } } }),
  'an unknown toggle': () => decodeCommand({ Action: { Toggle: 'Metronome' } }),
  'the tuner as a toggle (it is its own action)': () => decodeCommand({ Action: { Toggle: 'Tuner' } }),
  'a toggled event for the tuner (it is its own event)': () => decodeEvent({ Toggled: { frame: 0, toggle: 'Tuner', on: true } }),
  'a tuner press with a payload': () => decodeCommand({ Action: { Tuner: true } }),
  'a tuner setter that is no bool': () => decodeCommand({ SetTuner: 1 }),
  'a tuner event without on': () => decodeEvent({ Tuner: { frame: 0 } }),
  'a tuner reading under its -120 dBFS floor': () => decodeFeedFrame({ ...structuredClone(fixture.feed[1]), tuner: { hz: 110, level: -121 } }),
  'a tuner reading of 0 Hz (no pitch is null)': () => decodeFeedFrame({ ...structuredClone(fixture.feed[1]), tuner: { hz: 0, level: -20 } }),
  'a tuner reading without its level': () => decodeFeedFrame({ ...structuredClone(fixture.feed[1]), tuner: { hz: 110 } }),
  'a tuner reading without its hz': () => decodeFeedFrame({ ...structuredClone(fixture.feed[1]), tuner: { level: -20 } }),
  'GO LIVE on a third slot': () => decodeCommand({ Action: { Toggle: { Live: 2 } } }),
  'a live flag on a third slot': () => decodeCommand({ SetSlotLive: [2, true] }),
  'a toggled event with an unknown toggle': () => decodeEvent({ Toggled: { frame: 0, toggle: 'Click ', on: true } }),
  'a snake_case input send param': () => decodeCommand({ SetInputSendParam: ['echo_level', 0.5] }),
  'a lane past the fifth': () => decodeCommand({ RecDub: 5 }),
  'a trim of no bars': () => decodeCommand({ Trim: [0, 0] }),
  'a trim of a fractional bar count': () => decodeCommand({ Trim: [0, 1.5] }),
  'a fade of a fractional bar count': () => decodeCommand({ SetFadeBars: 2.5 }),
  'a meter the engine does not offer': () => decodeCommand({ SetMeter: [7, 8] }),
  'a meter as an object': () => decodeCommand({ SetMeter: { num: 3, den: 4 } }),
  'a transport meter counted in other beats': () => {
    const e = structuredClone(fixture.events.find((x) => tag(x)[0] === 'Transport'));
    e.Transport.meter = { num: 6, den: 8, beats: 6 };
    decodeEvent(e);
  },
  'a transport meter the engine does not offer': () => {
    const e = structuredClone(fixture.events.find((x) => tag(x)[0] === 'Transport'));
    e.Transport.meter = { num: 7, den: 8, beats: 7 };
    decodeEvent(e);
  },
  'a transport meter without its beats': () => {
    const e = structuredClone(fixture.events.find((x) => tag(x)[0] === 'Transport'));
    e.Transport.meter = { num: 3, den: 4 };
    decodeEvent(e);
  },
  'a lane info without fading': () => {
    const e = structuredClone(lane);
    delete e.Lane.info.fading;
    decodeEvent(e);
  },
  'an unknown command': () => decodeCommand('Panic'),
  'an unknown note target': () => decodeCommand({ SelectInstrument: 'None' }),
  'an Off target with a payload': () => decodeCommand({ SelectInstrument: { Off: 0 } }),
  'an instrument level by the Rust name': () => decodeCommand({ SetInstrumentGain: ['Pad', 0.5] }),
  'a pan that is no number': () => decodeCommand({ SetPan: [0, '0.5'] }),
  'a pan past the fifth lane': () => decodeCommand({ SetPan: [5, 0] }),
  'a device request with a fractional rate': () =>
    decodeDeviceRequest({ backend: 'Asio', input: null, output: null, inputChannels: [0, 1], buffer: null, sampleRate: 44100.5 }),
  'a device request with a third slot': () =>
    decodeDeviceRequest({ backend: 'Asio', input: null, output: null, inputChannels: [0, 1, 2], buffer: null }),
  'a device request with a pair of one side': () =>
    decodeDeviceRequest({ backend: 'Asio', input: null, output: null, inputChannels: [[0], null], buffer: null }),
  'a device request with a pair of three sides': () =>
    decodeDeviceRequest({ backend: 'Asio', input: null, output: null, inputChannels: [[0, 1, 2], null], buffer: null }),
  'a device request with a negative channel': () =>
    decodeDeviceRequest({ backend: 'Asio', input: null, output: null, inputChannels: [-1, null], buffer: null }),
  'a device request without a pick per slot': () =>
    decodeDeviceRequest({ backend: 'Asio', input: null, output: null, inputChannel: 2, buffer: null }),
  'a status that reads auto (null)': () => {
    const s = structuredClone(fixture.deviceStatuses[0]);
    s.inputChannels = [null, 1];
    decodeDeviceStatus(s);
  },
  'a non-numeric record level': () => decodeFeedFrame({ ...structuredClone(fixture.feed[0]), meter: { peak: [0, 0], clip: [false, false], record: 'hot' } }),
  'a meter peak of three sides': () => decodeFeedFrame({ ...structuredClone(fixture.feed[0]), meter: { peak: [[0, 0, 0], 0], clip: [false, false] } }),
  'an unknown action': () => decodeCommand({ Action: 'Panic' }),
  'a HOLD without its control': () => decodeCommand({ Action: 'Hold' }),
  'a HOLD release past a u8 control': () => decodeCommand({ ActionOn: [0, { Release: 256 }] }),
  'a unit action with a payload': () => decodeCommand({ Action: { FadeAll: 1 } }),
  'a press with a payload': () => decodeCommand({ Press: 0 }),
  'a feed frame without its events': () => decodeFeedFrame({ seq: 0, reset: false }),
  "a third slot's live flag": () => decodeFeedFrame({ ...structuredClone(fixture.feed[0]), live: [true, false, true] }),
  'a live flag that is no bool': () => decodeFeedFrame({ ...structuredClone(fixture.feed[0]), live: [1, 0] }),
  'a status without inputOpen': () => {
    const s = structuredClone(fixture.deviceStatuses[0]);
    delete s.inputOpen;
    decodeDeviceStatus(s);
  },
  "a status with a third slot's request": () => {
    const s = structuredClone(fixture.deviceStatuses[0]);
    s.inputRequests = [0, 1, null];
    decodeDeviceStatus(s);
  },
  'a status whose request is a pair of three sides': () => {
    const s = structuredClone(fixture.deviceStatuses[0]);
    s.inputRequests = [[0, 1, 2], null];
    decodeDeviceStatus(s);
  },
  "a status with a third slot's channel": () => {
    const s = structuredClone(fixture.deviceStatuses[0]);
    s.inputChannels = [0, 1, 2];
    decodeDeviceStatus(s);
  },
  'a scope batch of six sources': () => {
    const f = structuredClone(fixture.feed.find((x) => x.scope));
    f.scope.min.pop();
    f.scope.max.pop();
    decodeFeedFrame(f);
  },
  'a scope batch whose arrays differ in length': () => {
    const f = structuredClone(fixture.feed.find((x) => x.scope));
    f.scope.max[3].pop();
    decodeFeedFrame(f);
  },
  'a scope batch without its gap': () => {
    const f = structuredClone(fixture.feed.find((x) => x.scope));
    delete f.scope.gap;
    decodeFeedFrame(f);
  },
  'a scope batch with a bin of no frames': () => {
    const f = structuredClone(fixture.feed.find((x) => x.scope));
    f.scope.bin = 0;
    decodeFeedFrame(f);
  },
  'an anchor without its grid': () => {
    const f = structuredClone(fixture.feed.find((x) => x.anchor));
    delete f.anchor.grid;
    decodeFeedFrame(f);
  },
};
for (const [name, fn] of Object.entries(refused)) check(`refuses ${name}`, () => assert.throws(fn));

// ── The meter: one offered list, its beats the engine's (`Meter::OFFERED`, `beats_per_bar`) ─────────
check("the fixture's meters table is the TS offer, beats included (the cargo test holds it to the engine's)", () =>
  assert.deepEqual(fixture.meters, TIME_SIGNATURES.map((m) => [m.num, m.den, m.beats])),
);
check('every offered meter is a command and a transport the TS side reads', () => {
  for (const m of TIME_SIGNATURES) {
    assert.deepEqual(decodeCommand({ SetMeter: [m.num, m.den] }), { SetMeter: [m.num, m.den] });
    const e = structuredClone(fixture.events.find((x) => tag(x)[0] === 'Transport'));
    e.Transport.meter = { ...m };
    assert.deepEqual(decodeEvent(e).meter, m);
  }
});
check('a scripted transport from before meters reads as 4/4', () => {
  const e = structuredClone(fixture.events.find((x) => tag(x)[0] === 'Transport'));
  delete e.Transport.meter;
  assert.deepEqual(decodeEvent(e).meter, { num: 4, den: 4, beats: 4 });
});
check('the fixture has a 4/4 and a compound meter on the wire, and a load header with and without one', () => {
  const metered = [...fixture.events, ...fixture.feed.flatMap((f) => f.events)].filter((e) => e.Transport).map((e) => e.Transport.meter.den);
  assert.deepEqual([...new Set(metered)].sort(), [4, 8]);
  assert.ok(fixture.loadHeaders.some((h) => h.meter === undefined) && fixture.loadHeaders.some((h) => h.meter?.den === 8));
});

// ── Session bytes: a snapshot's stems, an export's master after them, or the render's error ──────────
/** Silent PCM for a header: each track's `channels` blocks (1 when it names none). */
const silentBlocks = (h) => h.tracks.flatMap((t) => Array.from({ length: t.channels ?? 1 }, () => new Float32Array(h.masterLengthFrames)));
// The fixture's snapshot headers: every field the Rust side writes is read, each track's mix included.
for (const entry of fixture.snapshotHeaders) {
  check(`snapshot header ${JSON.stringify(entry).slice(0, 60)}… reads every field`, () => {
    const frames = entry.masterLengthFrames;
    const stems = silentBlocks(entry);
    const master = entry.master ? { left: new Float32Array(frames), right: new Float32Array(frames) } : undefined;
    const { header } = decodeSnapshot(encodeSessionBytes(structuredClone(entry), stems, master).buffer);
    assert.deepEqual(header, entry);
    for (const t of header.tracks) validateFxStates(t.mix.fx, `track ${t.index}`);
  });
}
check('the fixture has a snapshot with its master and one with its error', () => {
  assert.ok(fixture.snapshotHeaders.some((h) => h.master) && fixture.snapshotHeaders.some((h) => h.masterError));
});
check("the engine's default mix (the fixture's, written by Rust) is the UI's and the browser fake's", () => {
  const written = fixture.snapshotHeaders[0].tracks[1].mix;
  assert.deepEqual(written.fx, defaultFxStates());
  assert.deepEqual({ ...written, volume: 1 }, defaultLaneMix());
});
// Rust keeps its own ranges, read here from its source: a range changed on one side alone fails.
{
  const rust = (file) => readFileSync(new URL(`../../src-tauri/crates/lf-engine/src/${file}`, import.meta.url), 'utf8');
  const [fx, ott, api] = ['dsp/fx/mod.rs', 'dsp/ott.rs', 'api.rs'].map(rust);
  const divisions = /const DIVISIONS: \[&str; (\d+)\]/.exec(fx)[1];
  /** A Rust number: a literal, the last division's index, or a constant of the effects. */
  const value = (text) => {
    if (text.includes('DIVISIONS.len() - 1')) return Number(divisions) - 1;
    const constant = /::([A-Z_]+)$/.exec(text)?.[1];
    return Number(constant ? new RegExp(`const ${constant}: f64 = ([\\d.]+);`).exec(fx + ott)[1] : text);
  };
  check("the lane effects' ranges, steps, defaults and integer rules are Rust's (`FX_PARAM_DEFS`)", () => {
    const written = [...fx.matchAll(/(integer: true[^}]*)?\bdef\("(\w+)", "[^"]+", ([^)]+)\)/g)].map(([, integer, key, numbers]) => [key, ...numbers.split(', ').map(value), integer !== undefined]);
    assert.deepEqual(FX_META.flatMap((m) => FX_PARAM_DEFS[m.kind]).map((d) => [d.key, d.min, d.max, d.step, d.default, d.integer === true]), written);
  });
  check("the input sends' ranges and defaults are Rust's (`InputSendParam::range`)", () => {
    const written = [...api.matchAll(/InputSendParam::(\w+) => \((.+), (.+), (.+)\),/g)].map(([, name, ...numbers]) => [name[0].toLowerCase() + name.slice(1), ...numbers.map(value)]);
    assert.deepEqual(INPUT_SEND_PARAMS.map((d) => [d.key, d.min, d.max, d.default]), written);
  });
}
// The fake's mix model: a reset frame starts it from the defaults, then the commands and events below.
{
  const frame = (events, extra = {}) => fakeMixModel.frame({ reset: false, events, ...extra });
  check("the browser fake's COPY gives the destination the source's mix as the COPY latched it", () => {
    frame([], { reset: true, settings: [] });
    fakeMixModel.command({ SetVolume: [0, 0.5] });
    fakeMixModel.command({ SetFxBypass: [0, 'delay', false] });
    fakeMixModel.command({ Copy: 0 });
    fakeMixModel.command({ SetVolume: [0, 0.2] });
    fakeMixModel.command({ SetFxBypass: [0, 'delay', true] });
    frame([{ type: 'Copied', frame: 0, from: 0, to: 1, feedback: 0.7 }]);
    const copied = fakeMixModel.lane(1);
    assert.equal(copied.volume, 0.5);
    assert.equal(copied.fx[3].bypassed, false);
    assert.equal(copied.dubFeedback, 0.7, "the DUB FEEDBACK the engine says it copied");
    assert.equal(fakeMixModel.lane(0).volume, 0.2, 'the source keeps its move');
  });
  check("the browser fake stores a mix value as the engine clamps and rounds it", () => {
    frame([], { reset: true, settings: [] });
    fakeMixModel.command({ SetVolume: [0, 4] });
    fakeMixModel.command({ SetDubFeedback: [0, -1] });
    fakeMixModel.command({ SetFxParam: [0, 'semitones', 0.5] });
    fakeMixModel.command({ SetFxParam: [0, 'time', 7] });
    fakeMixModel.command({ SetFxParam: [0, 'feedback', 1] });
    const m = fakeMixModel.lane(0);
    assert.deepEqual([m.volume, m.dubFeedback, m.fx[1].params.semitones, m.fx[3].params.time, m.fx[3].params.feedback], [1.5, 0, 1, 3, 0.95]);
    validateFxStates(m.fx, 'the clamped mix');
  });  check("the browser fake's pan: clamped, a value that is no number centred, the centre left out as the engine writes it", () => {
    frame([], { reset: true, settings: [] });
    const pans = [];
    for (const v of [0.25, 3, -7, Number.NaN, -0.5, 0, -0]) {
      fakeMixModel.command({ SetPan: [0, v] });
      pans.push(fakeMixModel.lane(0).pan);
    }
    assert.deepEqual(pans, [0.25, 1, -1, undefined, -0.5, undefined, undefined]);
    assert.ok(!('pan' in fakeMixModel.lane(0)), 'a centred lane carries no pan field');
  });
  check("the browser fake's COPY carries the pan, its CLEAR and a reset frame centre it, and a load seeds it", () => {
    frame([], { reset: true, settings: [] });
    fakeMixModel.command({ SetPan: [0, -0.75] });
    fakeMixModel.command({ Copy: 0 });
    frame([{ type: 'Copied', frame: 0, from: 0, to: 1, feedback: 1 }]);
    assert.equal(fakeMixModel.lane(1).pan, -0.75, 'the copy');
    frame([{ type: 'Cleared', frame: 0, lane: 0 }]);
    assert.equal(fakeMixModel.lane(0).pan, undefined, 'the clear');
    frame([], { reset: true, settings: [{ SetPan: [2, 0.4] }] });
    assert.deepEqual([fakeMixModel.lane(1).pan, fakeMixModel.lane(2).pan], [undefined, 0.4], "a reset frame's settings");
    const panned = structuredClone(fixture.loadHeaders.find((h) => h.tracks.some((t) => t.mix.pan === 0.5)));
    const at = panned.tracks.find((t) => t.mix.pan === 0.5).index;
    fakeMixModel.command({ SetPan: [at, -1] });
    fakeMixModel.load(panned);
    assert.equal(fakeMixModel.lane(at).pan, 0.5, "a load's pan");
    fakeMixModel.command({ SetPan: [at, -1] });
    const legacy = structuredClone(panned);
    for (const t of legacy.tracks) delete t.mix.pan;
    fakeMixModel.load(legacy);
    assert.equal(fakeMixModel.lane(at).pan, undefined, 'a load without a pan centres the lane');
  });
}
{
  const mixed = fixture.snapshotHeaders[0];
  const track = (edit) => {
    const h = structuredClone(mixed);
    // Without its master: the bytes are whole, so only the edited mix can make the decode throw.
    delete h.master;
    edit(h.tracks[0]);
    return () => decodeSnapshot(encodeSessionBytes(h, silentBlocks(h)).buffer);
  };
  check('the unedited mix decodes (so each refusal below is its edit)', () => track(() => {})());
  const refusedMix = {
    'a track without its mix': track((t) => delete t.mix),
    'a mix with an unknown field': track((t) => (t.mix.width = 0)),
    'a mix whose pan is no number': track((t) => (t.mix.pan = '-1')),
    'a mix whose pan is null': track((t) => (t.mix.pan = null)),
    'a mix of four effects': track((t) => t.mix.fx.pop()),
    'an effect missing a param': track((t) => delete t.mix.fx[3].params.mix),
    'an effect with another kind\'s param': track((t) => (t.mix.fx[0].params = { cutoff: 800, amount: 1 })),
    'a param that is no number': track((t) => (t.mix.fx[1].params.semitones = '-5')),
    'a mute that is no boolean': track((t) => (t.mix.muted = 1)),
  };
  for (const [name, fn] of Object.entries(refusedMix)) check(`refuses ${name}`, () => assert.throws(fn));
}
// The fixture's load headers (the UI writes them, the Rust host reads them): every field is read, each
// track's mix included, and the fake's load sets each loaded lane's mix over what was sent before.
for (const entry of fixture.loadHeaders) {
  check(`load header ${JSON.stringify(entry).slice(0, 60)}… reads every field`, () => {
    const { header } = decodeLoadSession(encodeSessionBytes(structuredClone(entry), silentBlocks(entry)).buffer);
    assert.deepEqual(header, entry);
    for (const t of header.tracks) validateFxStates(t.mix.fx, `track ${t.index}`);
  });
}
check('a mix carries its pan off the centre and leaves it out at the centre, as the engine writes it', () => {
  const pans = (mixes) => mixes.map((m) => m.pan);
  const snapshot = fixture.snapshotHeaders[0];
  const frames = snapshot.masterLengthFrames;
  const master = { left: new Float32Array(frames), right: new Float32Array(frames) };
  const { header } = decodeSnapshot(encodeSessionBytes(structuredClone(snapshot), silentBlocks(snapshot), master).buffer);
  assert.deepEqual(pans(header.tracks.map((t) => t.mix)), [-1, undefined]);
  const mixEvent = decodeEvent(structuredClone(fixture.events.find((e) => tag(e)[0] === 'Mix')));
  assert.equal(mixEvent.mix.pan, 0.25);
});
check('a load header from before pan (no pan in its mixes) reads as centred lanes', () => {
  const legacy = fixture.loadHeaders[0];
  assert.ok(legacy.tracks.every((t) => !('pan' in t.mix)), 'the fixture keeps a load header without pan');
  const { header } = decodeLoadSession(encodeSessionBytes(structuredClone(legacy), silentBlocks(legacy)).buffer);
  assert.ok(header.tracks.every((t) => (t.mix.pan ?? 0) === 0));
  assert.ok(fixture.loadHeaders.some((h) => h.tracks.some((t) => t.mix.pan === 0.5)), 'and one with a pan');
});
check('a reset frame that replays a pan reads it', () => {
  const reset = fixture.feed.find((f) => f.reset);
  assert.ok(decodeFeedFrame(structuredClone(reset)).settings.some((c) => c.SetPan !== undefined));
});
check("the browser fake's load sets each loaded lane's mix, clamped as the engine's", () => {
  fakeMixModel.frame({ reset: true, settings: [], events: [] });
  fakeMixModel.command({ SetVolume: [0, 0.9] });
  fakeMixModel.command({ SetFxBypass: [0, 'delay', false] });
  const header = structuredClone(fixture.loadHeaders[0]);
  header.tracks[0].mix.volume = 4;
  fakeMixModel.load(header);
  assert.deepEqual(fakeMixModel.lane(0), { ...fixture.loadHeaders[0].tracks[0].mix, volume: 1.5 });
  assert.deepEqual(fakeMixModel.lane(2), fixture.loadHeaders[0].tracks[1].mix);
});
{
  const loaded = fixture.loadHeaders[0];
  const track = (edit) => {
    const h = structuredClone(loaded);
    edit(h.tracks[0], h);
    return () => decodeLoadSession(encodeSessionBytes(h, silentBlocks(h)).buffer);
  };
  const refusedLoad = {
    'a load track without its mix': track((t) => delete t.mix),
    'a load mix of four effects': track((t) => t.mix.fx.pop()),
    'a load mix with an unknown field': track((t) => (t.mix.width = 0)),
    'a load mix whose pan is no number': track((t) => (t.mix.pan = '0.5')),
    'a load track that overdubs': track((t) => (t.state = 'Overdubbing')),
    'a load track with an unknown field': track((t) => (t.gain = 1)),
    'a load track that names no channels': track((t) => delete t.channels),
    'a load track of three channels': track((t) => (t.channels = 3)),
    'a load track whose channels are a string': track((t) => (t.channels = '2')),
    'a load track listed twice': track((t, h) => h.tracks.push(structuredClone(t))),
    'a load header with an unknown field': track((_, h) => (h.rate = 48000)),
    'a load header with a meter the engine does not offer': track((_, h) => (h.meter = { num: 7, den: 8, beats: 7 })),
    'a load header whose meter counts other beats': track((_, h) => (h.meter = { num: 12, den: 8, beats: 12 })),
  };
  for (const [name, fn] of Object.entries(refusedLoad)) check(`refuses ${name}`, () => assert.throws(fn));
}
{
  const mix = defaultLaneMix();
  const header = (extra = {}) => ({
    rate: 48000,
    masterLengthFrames: 4,
    bpm: 120,
    tracks: [
      { index: 0, frames: 4, reversed: false, state: 'Playing', mix },
      { index: 3, frames: 4, reversed: true, state: 'Stopped', mix },
    ],
    ...extra,
  });
  const stems = [Float32Array.from([0.1, 0.2, 0.3, 0.4]), Float32Array.from([-1, 0, 1, 2])];
  const master = { left: Float32Array.from([1, 2, 3, 4]), right: Float32Array.from([5, 6, 7, 8]) };
  const bytes = (h, m) => encodeSessionBytes(h, stems, m).buffer;
  check('a snapshot without a master decodes to its stems', () => {
    const s = decodeSnapshot(bytes(header()));
    // A scripted track that names no channels is one: its block on both sides, the right a copy.
    assert.deepEqual(s.pcm.map((sides) => sides.map((b) => Array.from(b))), stems.map((b) => [Array.from(b), Array.from(b)]));
    assert.ok(s.pcm.every(([l, r]) => l !== r), 'two arrays, not one twice');
    assert.equal(s.master, null);
    assert.deepEqual(Object.keys(s.header).sort(), ['bpm', 'engine', 'masterLengthFrames', 'meter', 'rate', 'tracks']);
    assert.deepEqual(s.header.meter, { num: 4, den: 4, beats: 4 }, 'a scripted header without a meter reads as 4/4');
  });
  check("an export's snapshot carries its master after the stems, left then right", () => {
    const raw = bytes(header({ master: { frames: 4 } }), master);
    const s = decodeSnapshot(raw);
    assert.deepEqual(s.pcm.map((sides) => sides.map((b) => Array.from(b))), stems.map((b) => [Array.from(b), Array.from(b)]));
    assert.deepEqual([Array.from(s.master.left), Array.from(s.master.right)], [[1, 2, 3, 4], [5, 6, 7, 8]]);
    assert.deepEqual(s.header.master, { frames: 4 });
    const tail = new Float32Array(raw.slice(raw.byteLength - 32));
    assert.deepEqual(Array.from(tail), [1, 2, 3, 4, 5, 6, 7, 8], 'the master is the last 2 × frames samples');
    assert.equal(splitSessionBytes(raw).master.left.length, 4);
  });
  check("a failed render's snapshot carries its error and the stems alone", () => {
    const s = decodeSnapshot(bytes(header({ masterError: 'export render: no' })));
    assert.equal(s.master, null);
    assert.equal(s.header.masterError, 'export render: no');
    assert.equal(s.pcm.length, 2);
  });
  const refusedSession = {
    'a master the bytes do not hold': () => {
      const raw = bytes(header({ master: { frames: 4 } }), master);
      decodeSnapshot(raw.slice(0, raw.byteLength - 4));
    },
    'master PCM the header does not name': () => {
      const raw = new Uint8Array(bytes(header({ master: { frames: 4 } }), master));
      const json = new TextEncoder().encode(JSON.stringify(header()));
      const out = new Uint8Array(4 + json.length + (raw.byteLength - 4 - new DataView(raw.buffer).getUint32(0, true)));
      new DataView(out.buffer).setUint32(0, json.length, true);
      out.set(json, 4);
      out.set(raw.subarray(raw.byteLength - (out.length - 4 - json.length)), 4 + json.length);
      decodeSnapshot(out.buffer);
    },
    'a master that is not one loop long': () => decodeSnapshot(encodeSessionBytes(header({ master: { frames: 3 } }), stems, { left: new Float32Array(3), right: new Float32Array(3) }).buffer),
    'a master and its error at once': () => decodeSnapshot(bytes(header({ master: { frames: 4 }, masterError: 'x' }), master)),
    'a non-string master error': () => decodeSnapshot(bytes(header({ masterError: 7 }))),
    'a snapshot meter counted in other beats': () => decodeSnapshot(bytes(header({ meter: { num: 6, den: 8, beats: 6 } }))),
    'an encode with master PCM and no master in the header': () => encodeSessionBytes(header(), stems, master),
  };
  for (const [name, fn] of Object.entries(refusedSession)) check(`refuses ${name}`, () => assert.throws(fn));

  // Format v3 (`docs/unit-contract.md` §8): each track's two sides planar, left then right, `[x, -x]` kept.
  const stereo = (extra = {}) => ({ ...header(extra), tracks: header().tracks.map((t) => ({ ...t, channels: 2 })) });
  const x = Float32Array.from([0.25, -0.5, 1.5, -0]);
  const sides = [x, x.map((v) => -v), Float32Array.from([1, 2, 3, 4]), Float32Array.from([-1e-7, 0, 7, 0.5])];
  check('a two-channel snapshot decodes each side as written, [x, -x] kept, bit for bit', () => {
    const s = decodeSnapshot(encodeSessionBytes(stereo(), sides).buffer);
    assert.deepEqual(s.header.tracks.map((t) => t.channels), [2, 2]);
    const bits = (a) => Array.from(new Uint32Array(a.buffer, a.byteOffset, a.length));
    assert.deepEqual(s.pcm.flat().map(bits), sides.map(bits));
  });
  check("a two-channel snapshot's master follows its four blocks", () => {
    const s = decodeSnapshot(encodeSessionBytes(stereo({ master: { frames: 4 } }), sides, master).buffer);
    assert.deepEqual([Array.from(s.master.left), Array.from(s.master.right)], [[1, 2, 3, 4], [5, 6, 7, 8]]);
  });
  check('a load splits its blocks by each track\'s channels (two, then one)', () => {
    const load = { bpm: 120, bars: 1, masterLengthFrames: 4, tracks: [
      { index: 0, frames: 4, channels: 2, reversed: false, state: 'Playing', mix },
      { index: 1, frames: 4, channels: 1, reversed: false, state: 'Stopped', mix },
    ] };
    const { pcm } = decodeLoadSession(encodeSessionBytes(load, sides.slice(0, 3)).buffer);
    assert.deepEqual(pcm.map((t) => t.map((b) => Array.from(b))), [[Array.from(sides[0]), Array.from(sides[1])], [Array.from(sides[2])]]);
  });
  const refusedStereo = {
    'an encode with fewer blocks than the channels': () => encodeSessionBytes(stereo(), sides.slice(0, 3)),
    'a snapshot track of three channels': () => decodeSnapshot(encodeSessionBytes({ ...header(), tracks: [{ ...header().tracks[0], channels: 3 }] }, [x]).buffer),
    'a snapshot track of no channels': () => {
      const h = header();
      h.tracks = [{ ...h.tracks[0], channels: 0 }];
      // Packed by hand: the encoder itself would refuse the count.
      const json = new TextEncoder().encode(JSON.stringify(h));
      const out = new Uint8Array(4 + json.length);
      new DataView(out.buffer).setUint32(0, json.length, true);
      out.set(json, 4);
      decodeSnapshot(out.buffer);
    },
  };
  for (const [name, fn] of Object.entries(refusedStereo)) check(`refuses ${name}`, () => assert.throws(fn));
}

console.log(`=== RESULT: ${passed}/${passed + failed} checks passed, ${failed} failed ===`);
process.exit(failed === 0 ? 0 : 1);
