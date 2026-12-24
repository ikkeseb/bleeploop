// verify/guards/audio-settings.mjs — deterministic guard for src/ui/state/audio-settings.ts persistence validators.
//
// Imports the REAL source (Node TS type-stripping, `verify/harness/hooks.ts` for its one import, the
// guitar-first marker's leaf), NOT a port, so it cannot drift. Neither module touches `localStorage` at
// load, only at call-time, so a tiny in-memory localStorage shim installed before the first call is
// enough to exercise it. Run: node verify/guards/audio-settings.mjs
//
// Covers readAudioDeviceSettings's field-by-field validation + DEFAULTS fallback (missing key, corrupt
// JSON, out-of-range / wrong-typed bufferFrames, non-string device ids (Share output's and the ASIO
// driver pick included), non-boolean asioEnabled) and
// writeAudioDeviceSettings's partial-merge + best-effort (swallow-throw) contract. These validators run on
// every launch and are easy to silently break; they had zero coverage before this guard. Also the ASIO
// Buffer select's sizes (asioBlock, the mirror of Rust's `transition::asio_block`, and asioBufferChoice):
// a driver fixed at one size, a wide range, and a running block outside the options list. And engine
// mode's per-slot input channels: a saved pair is kept, and settings from before the per-slot pick (or a
// malformed pair) start both slots on the saved global channel. And the rate pick: only 44.1/48 kHz is
// kept (anything else, or settings from before it, is the device's own), and the Sample rate select
// (rateChoice): the picks the device runs, the saved one shown only where it runs and, while a device
// runs, only at the rate it runs at. And the guitar-first install's default picks: with nothing stored,
// slot A on input 1 (kept by the first unrelated write); an older install, or any stored settings, as before;
// and the default a reset of the picks goes to (defaultSlotInputChannels), whatever is stored. And JACK's
// default request (a low buffer) and an explicit Server default pick kept apart from the old default. And a
// lost JACK device, on a scripted clock and scripted lists: it comes back by itself on the endpoints that ran
// and nowhere else, however many opens fail first; a Retry that comes too early changes nothing, and only an
// endpoint the player picks moves him.

import assert from 'node:assert';
import { mock } from 'node:test';
import '../harness/hooks.ts';

// ---- in-memory localStorage shim (the source reads/writes localStorage only inside its functions) ----
const store = new Map();
let throwOnGet = false;
let throwOnSet = false;
globalThis.localStorage = {
  getItem(k) {
    if (throwOnGet) throw new Error('blocked');
    return store.has(k) ? store.get(k) : null;
  },
  setItem(k, v) {
    if (throwOnSet) throw new Error('quota exceeded');
    store.set(k, String(v));
  },
  removeItem(k) {
    store.delete(k);
  },
  clear() {
    store.clear();
  },
  get length() {
    return store.size;
  },
  key(i) {
    return [...store.keys()][i] ?? null;
  },
};

const { readAudioDeviceSettings, writeAudioDeviceSettings, defaultSlotInputChannels, BUFFER_FRAMES_OPTIONS, DEFAULT_BUFFER_FRAMES, asioBlock, asioBufferChoice, rateChoice } =
  await import('../../src/ui/state/audio-settings.ts');

const KEY = 'lf.audioDevices';
const DEFAULTS = {
  inputDeviceId: '',
  inputChannel: '',
  slotInputChannels: [null, null],
  outputDeviceId: '',
  bufferFrames: DEFAULT_BUFFER_FRAMES,
  sampleRate: null,
  asioEnabled: true,
  asioDriver: '',
  shareDeviceId: '',
};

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
// `returning`: another key of the app's stored first, as an install from before the guitar-first rule
// has, so an empty settings record reads today's defaults. Without it the store is a fresh install.
function reset({ returning = true } = {}) {
  store.clear();
  throwOnGet = false;
  throwOnSet = false;
  if (returning) store.set('lf.masterVolume', '0.8');
}
const GUITAR_FIRST = 'lf.guitarFirst';

// ---------------------------------------------------------------------------
// 1. Missing key / corrupt JSON -> full DEFAULTS (the two fall-through paths).
// ---------------------------------------------------------------------------
reset();
check('no stored key -> DEFAULTS', () => assert.deepStrictEqual(readAudioDeviceSettings(), DEFAULTS));
reset();
store.set(KEY, '{ not valid json');
check('corrupt JSON -> DEFAULTS (catch)', () => assert.deepStrictEqual(readAudioDeviceSettings(), DEFAULTS));
reset();
store.set(KEY, 'null');
check('stored literal null -> DEFAULTS', () => assert.deepStrictEqual(readAudioDeviceSettings(), DEFAULTS));

// ---------------------------------------------------------------------------
// 2. A fully-valid object round-trips untouched.
// ---------------------------------------------------------------------------
reset();
const full = {
  inputDeviceId: 'in-1',
  inputChannel: '2',
  slotInputChannels: [[0, 1], 3],
  outputDeviceId: 'out-9',
  bufferFrames: 128,
  sampleRate: 44100,
  asioEnabled: false,
  asioDriver: 'Yamaha Steinberg USB ASIO',
  shareDeviceId: 'share-3',
};
store.set(KEY, JSON.stringify(full));
check('valid full object preserved', () => assert.deepStrictEqual(readAudioDeviceSettings(), full));

// ---------------------------------------------------------------------------
// 3. bufferFrames: every option preserved; everything else -> DEFAULT_BUFFER_FRAMES.
// ---------------------------------------------------------------------------
for (const f of BUFFER_FRAMES_OPTIONS) {
  reset();
  store.set(KEY, JSON.stringify({ bufferFrames: f }));
  check(`bufferFrames ${f} preserved`, () => assert.strictEqual(readAudioDeviceSettings().bufferFrames, f));
}
for (const bad of [999, 0, -64, 100, 'abc', null, 1.5, NaN, [], {}]) {
  reset();
  store.set(KEY, JSON.stringify({ bufferFrames: bad }));
  check(`bufferFrames ${JSON.stringify(bad)} -> default ${DEFAULT_BUFFER_FRAMES}`, () =>
    assert.strictEqual(readAudioDeviceSettings().bufferFrames, DEFAULT_BUFFER_FRAMES));
}

// ---------------------------------------------------------------------------
// 4. Device ids: non-string -> ''.  asioEnabled: non-boolean -> true (default).
// ---------------------------------------------------------------------------
reset();
store.set(KEY, JSON.stringify({ inputDeviceId: 42, inputChannel: {}, outputDeviceId: true, shareDeviceId: 7, asioDriver: null }));
check('non-string device ids -> empty strings', () => {
  const s = readAudioDeviceSettings();
  assert.strictEqual(s.inputDeviceId, '');
  assert.strictEqual(s.inputChannel, '');
  assert.strictEqual(s.outputDeviceId, '');
  assert.strictEqual(s.shareDeviceId, '');
  assert.strictEqual(s.asioDriver, '', 'a non-string driver pick reads as automatic');
});
reset();
store.set(KEY, JSON.stringify({ asioEnabled: 'yes' }));
check('non-boolean asioEnabled -> true', () => assert.strictEqual(readAudioDeviceSettings().asioEnabled, true));

// ---------------------------------------------------------------------------
// 4b. Per-slot input channels: the migration from the one global channel, and their validation.
// ---------------------------------------------------------------------------
reset();
store.set(KEY, JSON.stringify({ inputChannel: '1' }));
check('no per-slot channels saved -> both slots start on the global channel', () =>
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [1, 1]));
for (const bad of [['1'], ['1', '2', '3'], ['x', '1'], ['-1', ''], ['1000', ''], 'ab', null, {}, [[0], 1], [[0, 1, 2], null], [-1, null], [1.5, null], [[0, '1'], null], [2 ** 32, null], [[0, 2 ** 32], null]]) {
  reset();
  store.set(KEY, JSON.stringify({ inputChannel: '2', slotInputChannels: bad }));
  check(`slotInputChannels ${JSON.stringify(bad)} -> the global channel for both`, () =>
    assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [2, 2]));
}
reset();
store.set(KEY, JSON.stringify({ inputChannel: 'junk' }));
check('a malformed global channel seeds auto', () => assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [null, null]));
reset();
store.set(KEY, JSON.stringify({ inputChannel: '1', slotInputChannels: ['', '5'] }));
check('a saved pick per slot from before the pair (strings) wins over the global channel, read as today', () =>
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [null, 5]));
reset();
store.set(KEY, JSON.stringify({ inputChannel: '1', slotInputChannels: [null, [2, 3]] }));
check('picks in the engine shape (null, a channel, [left, right]) read as stored', () =>
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [null, [2, 3]]));
reset();
store.set(KEY, JSON.stringify({ inputChannel: '1', slotInputChannels: [[0, 1000], 2 ** 32 - 1] }));
check("a numeric pick takes the wire's u32 range (the three-digit rule is the legacy strings')", () =>
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [[0, 1000], 2 ** 32 - 1]));
reset();
store.set(KEY, JSON.stringify({ slotInputChannels: ['1', ''] }));
writeAudioDeviceSettings({ slotInputChannels: [[0, 1], null] });
check('a write stores the engine shape over a pick from before the pair', () => {
  assert.deepStrictEqual(JSON.parse(store.get(KEY)).slotInputChannels, [[0, 1], null]);
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [[0, 1], null]);
});
reset();
store.set(KEY, JSON.stringify({ inputChannel: '1' }));
writeAudioDeviceSettings({ bufferFrames: 128 });
check('the first write keeps the migrated pair', () => {
  store.set(KEY, JSON.stringify({ ...JSON.parse(store.get(KEY)), inputChannel: '' }));
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [1, 1]);
});
reset();
check('the defaults hand out a fresh pair each read', () => {
  readAudioDeviceSettings().slotInputChannels[0] = 7;
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [null, null]);
});

// ---------------------------------------------------------------------------
// 5. writeAudioDeviceSettings: partial merge over the existing record, no clobber.
// ---------------------------------------------------------------------------
reset();
writeAudioDeviceSettings({ bufferFrames: 512 });
check('write partial merges over defaults', () => {
  const s = readAudioDeviceSettings();
  assert.strictEqual(s.bufferFrames, 512);
  assert.strictEqual(s.asioEnabled, true);
  assert.strictEqual(s.inputDeviceId, '');
});
writeAudioDeviceSettings({ inputDeviceId: 'mic' });
check('second write does not clobber prior field', () => {
  const s = readAudioDeviceSettings();
  assert.strictEqual(s.bufferFrames, 512);
  assert.strictEqual(s.inputDeviceId, 'mic');
});

// ---------------------------------------------------------------------------
// 6. Best-effort: a throwing localStorage must never escape.
// ---------------------------------------------------------------------------
reset();
throwOnSet = true;
check('write swallows a storage throw', () => assert.doesNotThrow(() => writeAudioDeviceSettings({ bufferFrames: 64 })));
reset();
throwOnGet = true;
check('read swallows a storage throw -> DEFAULTS', () => assert.deepStrictEqual(readAudioDeviceSettings(), DEFAULTS));
reset({ returning: false });
throwOnGet = true;
check('unreadable storage on a fresh install -> DEFAULTS', () => assert.deepStrictEqual(readAudioDeviceSettings(), DEFAULTS));

// ---------------------------------------------------------------------------
// 6b. The guitar-first install: slot A starts on input 1 until settings are stored.
// ---------------------------------------------------------------------------
reset({ returning: false });
check('fresh install (empty storage): slot A on input 1, slot B auto', () =>
  assert.deepStrictEqual(readAudioDeviceSettings(), { ...DEFAULTS, slotInputChannels: [0, null] }));
check('the fresh install is marked guitar-first by that read', () => assert.ok(store.has(GUITAR_FIRST)));
check('later reads agree through the marker', () =>
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [0, null]));
check('the guitar-first defaults hand out a fresh pair each read', () => {
  readAudioDeviceSettings().slotInputChannels[1] = 7;
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [0, null]);
});
reset();
check('an older install (another lf. key, no marker, no settings): both auto', () =>
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [null, null]));
check('an older install is never marked guitar-first', () => assert.ok(!store.has(GUITAR_FIRST)));
reset({ returning: false });
store.set(GUITAR_FIRST, '1');
store.set(KEY, JSON.stringify({ slotInputChannels: ['', ''] }));
check('a guitar-first install with stored picks reads them', () =>
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [null, null]));
reset({ returning: false });
store.set(GUITAR_FIRST, 'played');
store.set(KEY, JSON.stringify({ inputChannel: '1' }));
check('a guitar-first install with stored settings from before the per-slot pick: the global channel', () =>
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [1, 1]));
reset({ returning: false });
writeAudioDeviceSettings({ asioDriver: 'Audient USB Audio ASIO Driver' });
check('on a guitar-first install the first unrelated write stores slot A on input 1', () => {
  assert.deepStrictEqual(JSON.parse(store.get(KEY)).slotInputChannels, [0, null]);
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [0, null]);
});
reset({ returning: false });
store.set(KEY, '{ not valid json');
check('a fresh install with corrupt stored settings: DEFAULTS', () => assert.deepStrictEqual(readAudioDeviceSettings(), DEFAULTS));
// What a reset of the slots' picks goes to (an input device change, a pruned input device): the
// install's default, not both on Auto.
reset({ returning: false });
check('the default picks on a fresh install: slot A on input 1, slot B auto', () =>
  assert.deepStrictEqual(defaultSlotInputChannels(), [0, null]));
check('the default picks hand out a fresh pair each call', () => {
  defaultSlotInputChannels()[0] = 7;
  assert.deepStrictEqual(defaultSlotInputChannels(), [0, null]);
});
reset();
check('the default picks on an older install: both auto', () => assert.deepStrictEqual(defaultSlotInputChannels(), [null, null]));
reset({ returning: false });
store.set(GUITAR_FIRST, 'played');
store.set(KEY, JSON.stringify({ slotInputChannels: ['1', '1'] }));
check('the default picks on a guitar-first install with stored picks: still slot A on input 1, the read keeps the stored', () => {
  assert.deepStrictEqual(defaultSlotInputChannels(), [0, null]);
  assert.deepStrictEqual(readAudioDeviceSettings().slotInputChannels, [1, 1]);
});

// ---------------------------------------------------------------------------
// 7. The ASIO Buffer select: the size an open asks for, and what the select offers and shows.
// ---------------------------------------------------------------------------
// The same table as `an_asio_open_never_asks_for_a_buffer_outside_the_drivers_range` in
// src-tauri/src/engine_io/transition.rs: the TS copy must not drift from the one that decides.
for (const [[requested, min, max], want, why] of [
  [[64, 512, 512], 512, 'a driver fixed in its control panel takes its one size'],
  [[64, 128, 2048], 128, 'too small: the nearest power of two in range'],
  [[2048, 32, 1024], 1024, 'too large: the nearest power of two in range'],
  [[256, 32, 1024], 256, 'in range: the request'],
  [[64, 480, 480], 480, 'no power of two in range: the minimum'],
  [[1024, 100, 300], 256, 'the nearest power of two, not the bound'],
]) {
  check(`asioBlock(${requested}, ${min}..${max}) = ${want}: ${why}`, () => assert.strictEqual(asioBlock(requested, min, max), want));
}
check('single-size driver, nothing running: only that size, shown, fixed', () =>
  assert.deepStrictEqual(asioBufferChoice(64, { min: 512, max: 512 }, null), { options: [512], shown: 512, fixed: true }));
check('single-size driver running: the same, whatever the saved pick', () =>
  assert.deepStrictEqual(asioBufferChoice(128, { min: 512, max: 512 }, 512), { options: [512], shown: 512, fixed: true }));
check('wide range: the options inside it, the running block shown', () =>
  assert.deepStrictEqual(asioBufferChoice(64, { min: 128, max: 2048 }, 256), { options: [128, 256, 512, 1024], shown: 256, fixed: false }));
check('wide range, nothing running: shows the size the open would take for the saved pick', () =>
  assert.deepStrictEqual(asioBufferChoice(64, { min: 128, max: 2048 }, null), { options: [128, 256, 512, 1024], shown: 128, fixed: false }));
check('a running block outside the options list joins it, in order, and shows', () =>
  assert.deepStrictEqual(asioBufferChoice(256, { min: 32, max: 1024 }, 96), { options: [64, 96, 128, 256, 512, 1024], shown: 96, fixed: false }));
check('a one-size driver at a size not in the list: that size alone', () =>
  assert.deepStrictEqual(asioBufferChoice(256, { min: 480, max: 480 }, null), { options: [480], shown: 480, fixed: true }));
check('no range known: every option, the running block shown', () =>
  assert.deepStrictEqual(asioBufferChoice(256, null, 128), { options: [...BUFFER_FRAMES_OPTIONS], shown: 128, fixed: false }));
check('the saved pick is an input only: the choice never writes it', () => {
  reset();
  writeAudioDeviceSettings({ bufferFrames: 64 });
  asioBufferChoice(readAudioDeviceSettings().bufferFrames, { min: 512, max: 512 }, 512);
  assert.strictEqual(readAudioDeviceSettings().bufferFrames, 64);
});

// ---------------------------------------------------------------------------
// 8. The rate pick and the Sample rate select.
// ---------------------------------------------------------------------------
for (const rate of [44100, 48000]) {
  reset();
  store.set(KEY, JSON.stringify({ sampleRate: rate }));
  check(`sampleRate ${rate} preserved`, () => assert.strictEqual(readAudioDeviceSettings().sampleRate, rate));
}
for (const bad of [96000, 44100.5, '48000', 0, -1, true, {}]) {
  reset();
  store.set(KEY, JSON.stringify({ sampleRate: bad }));
  check(`sampleRate ${JSON.stringify(bad)} -> the device's own (null)`, () => assert.strictEqual(readAudioDeviceSettings().sampleRate, null));
}
reset();
store.set(KEY, JSON.stringify({ bufferFrames: 128, asioEnabled: true }));
check('settings from before the rate pick: the device rate', () => assert.strictEqual(readAudioDeviceSettings().sampleRate, null));
check('a driver that runs both: Device and both, the saved pick shown', () =>
  assert.deepStrictEqual(rateChoice(48000, [44100, 48000], null), { options: [null, 44100, 48000], shown: 48000, fixed: false }));
check('a driver that runs only 44.1 kHz: no 48, a saved 48 shows the device rate', () =>
  assert.deepStrictEqual(rateChoice(48000, [44100], 44100), { options: [null, 44100], shown: null, fixed: false }));
check('a driver that runs neither (or WASAPI): the device rate alone, set elsewhere', () =>
  assert.deepStrictEqual(rateChoice(44100, [], 48000), { options: [null], shown: null, fixed: true }));
check('a driver that runs both but runs at its own: the device rate shown, the pick kept elsewhere', () =>
  assert.deepStrictEqual(rateChoice(44100, [44100, 48000], 48000), { options: [null, 44100, 48000], shown: null, fixed: false }));
check('a rate no player can pick is never offered', () =>
  assert.deepStrictEqual(rateChoice(null, [48000, 96000], null), { options: [null, 48000], shown: null, fixed: false }));

// A refused JACK pick never enters the reload record. A later gesture on another control
// starts with the last accepted settings even when it was made before the rejection arrived.
reset();
globalThis.__LF_JACK__ = true;
const { openEngineDevice } = await import('../../src/ui/state/engine-store.ts?g=1');
const { platform } = await import('../../src/platform/index.ts?g=1');
const settings = await import('../../src/ui/state/audio-settings.ts?g=1');
const status = { backend: 'Jack', sampleRate: 48000, block: 128, inputName: 'In', outputName: 'Out', alignFrames: 256, inputFrames: 128, inputOpen: true };
const requests = [];
const started = Promise.withResolvers();
const answer = Promise.withResolvers();
platform.engine.open = async (request) => {
  requests.push(request);
  if (request.buffer === 64) {
    started.resolve();
    await answer.promise;
  }
  return status;
};
await openEngineDevice({ outputDeviceId: 'Out', bufferFrames: 128 });
const refused = openEngineDevice({ bufferFrames: 64 });
await started.promise;
const next = openEngineDevice({ inputDeviceId: 'In' });
const reload = await import('../../src/ui/state/audio-settings.ts?g=2');
check('a reload during a JACK switch retains the accepted buffer', () =>
  assert.equal(reload.readAudioDeviceSettings().bufferFrames, 128));
// The console.error is also the release log. Consume only the expected failed-open report.
const realError = console.error;
async function expectedOpenFailure(open) {
  try {
    console.error = () => {};
    return await open();
  } finally {
    console.error = realError;
  }
}
const result = await expectedOpenFailure(() => {
  answer.reject(new Error('JACK declined the test buffer'));
  return refused;
});
await next;
check('a refused JACK buffer leaves the accepted pick for the next queued route', () => {
  assert.equal(result, null);
  assert.equal(requests.at(-1).buffer, 128);
  assert.equal(requests.at(-1).input, 'In');
  assert.equal(requests.at(-1).output, 'Out');
  assert.equal(settings.readAudioDeviceSettings().inputDeviceId, 'In');
  assert.equal(reload.readAudioDeviceSettings().bufferFrames, 128);
});
const reloadedHost = (await import('../../src/platform/index.ts?g=2')).platform;
const devices = await import('../../src/ui/state/audio-devices.ts?g=2');
let asioQueries = 0;
reloadedHost.pluginHost.asioStatus = async () => { asioQueries++; };
await devices.initAudioDeviceSettings();
await devices.refreshAndPruneDevices(); // Both saved endpoints are now absent from the returned lists.
check('JACK skips ASIO and preserves missing endpoint picks', () => {
  assert.equal(asioQueries, 0);
  assert.equal(reload.readAudioDeviceSettings().inputDeviceId, 'In');
  assert.equal(reload.readAudioDeviceSettings().outputDeviceId, 'Out');
});
// JACK's default request is a low buffer (PipeWire releases it with the client); an explicit "Server
// default" pick is stored apart from the old default's null, and survives unrelated writes.
reset();
const jack = await import('../../src/ui/state/audio-settings.ts?g=3');
check('JACK: nothing stored -> the low default request', () =>
  assert.equal(jack.readAudioDeviceSettings().bufferFrames, jack.DEFAULT_JACK_BUFFER_FRAMES));
store.set(KEY, JSON.stringify({ bufferFrames: null }));
check('JACK: the old default (a stored null) -> the low default request', () =>
  assert.equal(jack.readAudioDeviceSettings().bufferFrames, jack.DEFAULT_JACK_BUFFER_FRAMES));
jack.writeAudioDeviceSettings({ bufferFrames: null });
check('JACK: an explicit Server default reads back as null', () => {
  assert.equal(JSON.parse(store.get(KEY)).bufferFrames, 0);
  assert.equal(jack.readAudioDeviceSettings().bufferFrames, null);
});
jack.writeAudioDeviceSettings({ inputDeviceId: 'In 1' });
check('JACK: an unrelated write keeps the explicit Server default', () =>
  assert.equal(jack.readAudioDeviceSettings().bufferFrames, null));
jack.writeAudioDeviceSettings({ bufferFrames: 512 });
check('JACK: a frame count replaces it', () => assert.equal(jack.readAudioDeviceSettings().bufferFrames, 512));
store.set(KEY, JSON.stringify({ bufferFrames: 0 }));
check('not JACK: a stored 0 is no pick (the default)', () =>
  assert.strictEqual(readAudioDeviceSettings().bufferFrames, DEFAULT_BUFFER_FRAMES));

// ---------------------------------------------------------------------------
// 9. A lost JACK device (engine-store.ts `awaitReturn`, Retry audio). Each case is a fresh page on EVO.
// ---------------------------------------------------------------------------
globalThis.document ??= { querySelector: () => null }; // the toasts' dismiss looks for its stack
const EVO = 'EVO4 0';
const HDMI = 'Monitor';
const settle = async () => { for (let i = 0; i < 5; i++) await new Promise((r) => setImmediate(r)); };
let generation = 10;
/** A page whose device `saved` names runs on EVO, unless `there` lists only others at launch; `lists` is what
 * JACK lists, `open` answers an open. */
async function lostPage(saved = { inputDeviceId: EVO, outputDeviceId: EVO }, there = [EVO, HDMI]) {
  reset();
  store.set(KEY, JSON.stringify({ ...saved, slotInputChannels: [0, [2, 3]] }));
  const g = `?g=${generation++}`;
  const load = (path) => import(`../../src/${path}.ts${g}`);
  const host = (await load('platform/index')).platform;
  const engine = await load('ui/state/engine-store');
  const devices = await load('ui/state/audio-devices');
  const stored = await load('ui/state/audio-settings');
  const { toasts } = await load('notify');
  const { confirmSeam } = await load('ui/confirm/confirm-store');
  const p = {
    engine, devices, confirmSeam, requests: [], asked: 0,
    runs: null, // what the host says runs, asked when an open crossed a loss
    lists: there && { in: there, out: there }, // null: no server answers
    listing: async () => {},
    open: async (r) => {
      if (!p.lists) throw new Error('The JACK server is not running');
      if (r.input && !p.lists.in.includes(r.input)) throw new Error(`JACK capture endpoint "${r.input}" is unavailable`);
      return { ...status, inputName: r.input ?? EVO, outputName: r.output ?? EVO };
    },
    saved: () => stored.readAudioDeviceSettings(),
    /** How often he was told: toasts of one text merge into one with a count. */
    said: (text) => toasts().filter((t) => t.message.includes(text)).reduce((n, t) => n + t.count, 0),
    async lose() {
      p.lists = { in: [HDMI], out: [HDMI] };
      await p.lost();
    },
    /** The feed's word of a loss; `status` is absent when the feed never sent the device that died. */
    async lost(f = { status: null }) {
      feed({ ...f, device: [{ type: 'Lost', backend: 'Jack', reason: 'A selected JACK port was disconnected' }] });
      await settle();
    },
    feed: (f) => feed(f),
    back() { p.lists = { in: [EVO, HDMI], out: [EVO, HDMI] }; },
    async seconds(n) {
      for (let i = 0; i < n; i++) {
        mock.timers.tick(1000);
        await settle();
      }
    },
    /** Audio Settings' Retry audio. */
    async retry() {
      await devices.refreshAndPruneDevices();
      await engine.openEngineDevice();
    },
  };
  const asked = Promise.withResolvers();
  let boots = 2; // boot's own two lists answer only once the open was asked: it does not wait for them
  const list = async (side) => {
    if (boots-- > 0) await asked.promise;
    await p.listing();
    if (!p.lists) throw new Error('The JACK server is not running');
    return p.lists[side].map((id) => ({ id, name: id, channels: 4 }));
  };
  host.pluginHost.listInputDevices = () => list('in');
  host.pluginHost.listOutputDevices = () => list('out');
  host.engine.open = async (r) => {
    p.requests.push(r);
    asked.resolve();
    return p.open(r);
  };
  host.engine.status = async () => p.runs;
  let onFrame;
  host.engine.subscribe = (fn) => {
    onFrame = fn;
    return () => {};
  };
  const feed = (f) => onFrame({ seq: 0, reset: false, catchUp: false, events: [], device: [], anchor: null, meter: null, peaks: [], scope: null, tuner: null, ...f });
  engine.startEngineStore();
  const lists = devices.refreshAndPruneDevices();
  await engine.openEngineDevice();
  await lists;
  p.requests.length = 0;
  return p;
}
const PICKS = { inputDeviceId: EVO, outputDeviceId: EVO, slotInputChannels: [0, [2, 3]] };
const picksOf = ({ inputDeviceId, outputDeviceId, slotInputChannels }) => ({ inputDeviceId, outputDeviceId, slotInputChannels });
async function lossCase(name, saved, fn, there) {
  mock.timers.enable({ apis: ['setTimeout'] });
  console.error = () => {}; // the lost device and the scripted refusals, each a release-log line
  let failure = null;
  try {
    await fn(await lostPage(saved, there));
  } catch (e) {
    failure = e;
  } finally {
    console.error = realError;
    mock.timers.reset();
  }
  check(name, () => { if (failure) throw failure; });
}

await lossCase('a lost JACK device comes back by itself, both sides listed twice, and says so', undefined, async (p) => {
  await p.lose();
  assert.equal(p.said('Reconnect it and BleepLoop picks it up'), 1);
  await p.seconds(3);
  p.lists = null; // the server restarts: no list can be read
  await p.seconds(3);
  p.lists = { in: [EVO, HDMI], out: [HDMI] }; // one side only
  await p.seconds(3);
  assert.equal(p.said('Could not list'), 0, 'a poll never toasts');
  p.back();
  await p.seconds(1);
  assert.equal(p.requests.length, 0, 'opened on one listing, or on another endpoint');
  await p.seconds(1);
  assert.deepEqual(p.requests.map((r) => [r.input, r.output, r.inputChannels]), [[EVO, EVO, [0, [2, 3]]]]);
  assert.equal(p.said('Audio device back'), 1);
  assert.deepEqual(picksOf(p.saved()), PICKS);
  await p.seconds(5);
  assert.equal(p.requests.length, 1, 'a running device ends the wait');
});
await lossCase('a second loss the feed reports without a status takes the device off the screen and is waited for', undefined, async (p) => {
  await p.lose();
  p.back();
  await p.seconds(2);
  await p.lost({}); // it died before the feed had sent it: null then, null now
  assert.equal(p.engine.engineDevice(), null);
  await p.seconds(2);
  assert.equal(p.requests.length, 2);
  assert.equal(p.said('Audio device back'), 2);
});
await lossCase('an open answered after its device was lost does not bring it back on the screen', undefined, async (p) => {
  await p.lose();
  p.back();
  const late = Promise.withResolvers();
  const runs = { ...status, inputName: EVO, outputName: EVO };
  p.open = async () => {
    await late.promise;
    return runs;
  };
  await p.seconds(2);
  p.feed({ status: runs });
  await p.lost();
  late.resolve();
  await settle();
  assert.equal(p.engine.engineDevice(), null);
  p.runs = runs;
  p.open = async () => {
    void p.lost(); // the word of the first one, late: the host says this one runs
    return runs;
  };
  await p.seconds(3);
  assert.equal(p.requests.length, 2);
  assert.deepEqual(p.engine.engineDevice(), runs);
});
await lossCase('a device that ran without an input does not come back by itself on a microphone', undefined, async (p) => {
  p.open = async (r) => ({ ...status, inputName: '', outputName: r.output, inputOpen: false });
  await p.engine.openEngineDevice({ bufferFrames: 256 });
  await p.lose();
  p.back();
  await p.seconds(5);
  assert.equal(p.requests.length, 1);
  assert.equal(p.said('BleepLoop picks it up'), 0, 'promised a return');
  await p.retry();
  assert.deepEqual([p.requests.length, p.requests[1].input], [2, EVO], 'Retry asks for the saved input, not any');
});
await lossCase('a buffer change while the device is gone moves nothing, and the wait takes it', undefined, async (p) => {
  await p.lose();
  await p.devices.refreshAndPruneDevices(); // Audio Settings opened
  await p.engine.openEngineDevice({ bufferFrames: 256 });
  assert.equal(p.requests.length, 0, 'opened a fallback');
  assert.deepEqual(picksOf(p.saved()), PICKS);
  p.back();
  await p.seconds(2);
  assert.deepEqual(p.requests.map((r) => [r.input, r.output, r.buffer]), [[EVO, EVO, 256]]);
});
await lossCase('a System default comes back on the device it ran on, and stays the saved pick', { inputDeviceId: '', outputDeviceId: '' }, async (p) => {
  await p.lose();
  await p.seconds(5);
  assert.equal(p.requests.length, 0);
  p.back();
  await p.seconds(2);
  assert.deepEqual(p.requests.map((r) => [r.input, r.output]), [[EVO, EVO]]);
  assert.equal(p.saved().outputDeviceId, '');
});
await lossCase('Retry audio before the device is back changes nothing and names it', undefined, async (p) => {
  await p.lose();
  await p.retry();
  assert.equal(p.requests.length, 0);
  assert.deepEqual(picksOf(p.saved()), PICKS);
  assert.equal(p.said(`${EVO} is not connected. Connect it and BleepLoop picks it up, or pick another device.`), 1);
  p.back();
  await p.retry();
  assert.deepEqual(p.requests.map((r) => [r.input, r.output]), [[EVO, EVO]]);
  assert.deepEqual(picksOf(p.saved()), PICKS);
});
await lossCase('an output picked while a poll still lists wins and stands, the input that is back kept', undefined, async (p) => {
  await p.lose();
  await p.devices.refreshAndPruneDevices(); // Audio Settings opened
  p.back();
  await p.seconds(1);
  const slow = Promise.withResolvers();
  p.listing = () => slow.promise;
  await p.seconds(1);
  p.lists = { in: [HDMI], out: [HDMI] };
  const pick = p.engine.openEngineDevice({ outputDeviceId: HDMI });
  p.back();
  slow.resolve();
  await pick;
  await p.seconds(5);
  assert.equal(p.requests.length, 1);
  assert.deepEqual([p.requests[0].input, p.requests[0].output], [EVO, HDMI]);
  assert.deepEqual(picksOf(p.saved()), { ...PICKS, outputDeviceId: HDMI });
});
await lossCase('an output picked while the input is gone too opens no microphone; two picks move him', undefined, async (p) => {
  await p.lose();
  await p.engine.openEngineDevice({ outputDeviceId: HDMI });
  assert.equal(p.requests.length, 0);
  assert.deepEqual(picksOf(p.saved()), { ...PICKS, outputDeviceId: HDMI });
  assert.equal(p.said('or pick another input.'), 1);
  await p.engine.openEngineDevice({ inputDeviceId: '' });
  assert.deepEqual(p.requests.map((r) => [r.input, r.output]), [[null, HDMI]]);
});
await lossCase('on System default a picked output is enough', { inputDeviceId: '', outputDeviceId: '' }, async (p) => {
  await p.lose();
  await p.engine.openEngineDevice({ outputDeviceId: HDMI });
  assert.deepEqual(p.requests.map((r) => [r.input, r.output]), [[null, HDMI]]);
});
await lossCase('a pick that does not open leaves the wait for the one that ran', undefined, async (p) => {
  await p.lose();
  const works = p.open;
  p.open = async () => { throw new Error('busy'); };
  await p.engine.openEngineDevice({ inputDeviceId: HDMI, outputDeviceId: HDMI });
  p.open = works;
  p.back();
  await p.seconds(2);
  assert.deepEqual(p.requests.map((r) => r.input), [HDMI, EVO]);
});
await lossCase('a picked device lost before its open is answered is the one waited for', undefined, async (p) => {
  await p.lose();
  const works = p.open;
  p.open = async (r) => {
    void p.lost({});
    return works(r);
  };
  await p.engine.openEngineDevice({ inputDeviceId: HDMI, outputDeviceId: HDMI });
  p.open = works;
  assert.equal(p.engine.engineDevice(), null);
  p.back();
  await p.seconds(3);
  assert.deepEqual(p.requests.map((r) => [r.input, r.output]), [[HDMI, HDMI], [HDMI, HDMI]]);
});
for (const [who, reopen] of [['the wait', (p) => p.seconds(2)], ['Retry audio', (p) => p.retry()]]) {
  await lossCase(`another sample rate, met by ${who}: a no is asked for once, ends the wait and keeps the picks`, undefined, async (p) => {
    p.confirmSeam.answer = () => { p.asked++; return false; };
    p.open = async () => { throw { RateChange: { device: 'JACK', from: 48000, to: 44100 } }; };
    await p.lose();
    await p.engine.setEngineSlotInputChannel(0, 1); // a channel picked while the device is away
    p.back();
    await reopen(p);
    await p.seconds(10);
    assert.deepEqual([p.asked, p.requests.length], [1, 1]);
    assert.deepEqual(picksOf(p.saved()), { ...PICKS, slotInputChannels: [1, [2, 3]] });
  });
}
await lossCase('another sample rate, a yes whose open then fails: asked once, told once, and Retry audio is left', undefined, async (p) => {
  p.confirmSeam.answer = () => { p.asked++; return true; };
  p.open = async () => {
    if (p.asked > 0) throw new Error('JACK declined the buffer');
    throw { RateChange: { device: 'JACK', from: 48000, to: 44100 } };
  };
  await p.lose();
  p.back();
  await p.seconds(4);
  assert.equal(p.said('Could not open'), 1);
  await p.seconds(20);
  assert.equal(p.asked, 1);
});
await lossCase('failed opens back off, are told once and do not end the wait', undefined, async (p) => {
  await p.lose();
  await p.engine.setEngineSlotInputChannel(0, 1);
  p.back();
  const works = p.open;
  p.open = async () => {
    void p.lost(); // a loss one of them reports is the same loss
    throw new Error('JACK did not start');
  };
  await p.seconds(5);
  assert.equal(p.requests.length, 3, 'at 2, 3 and 5 seconds');
  assert.deepEqual(['Could not open', 'does not open yet', 'The audio device is gone'].map(p.said), [0, 1, 1]);
  await p.seconds(3);
  assert.equal(p.requests.length, 3, 'the next one waits four');
  p.open = works;
  await p.seconds(1);
  assert.equal(p.requests.length, 4);
  assert.ok(p.engine.engineDevice());
  assert.deepEqual(p.requests[3].inputChannels, [1, [2, 3]]);
  assert.deepEqual(picksOf(p.saved()), { ...PICKS, slotInputChannels: [1, [2, 3]] });
  assert.equal(p.said('Audio device back'), 1);
});
await lossCase('the wait goes on after five minutes, but what never opened is tried again only on a replug', undefined, async (p) => {
  await p.lose();
  p.back();
  const works = p.open;
  p.open = async () => { throw new Error('busy'); };
  await p.seconds(330);
  const tried = p.requests.length;
  await p.seconds(200);
  assert.equal(p.requests.length, tried);
  p.lists = { in: [HDMI], out: [HDMI] };
  await p.seconds(10);
  p.open = works;
  p.back();
  await p.seconds(10);
  assert.equal(p.requests.length, tried + 1);
  assert.ok(p.engine.engineDevice());
});
await lossCase('a loss names the track whose recording it ended', undefined, async (p) => {
  const lane = (state) => ({ type: 'Lane', frame: 0, lane: 1, info: { state, length: 0, armed: false, autoArmed: false, stopAt: null, retakePass: 0 } });
  p.feed({ events: [lane('Recording')] });
  await p.lost({ status: null, events: [lane('Playing')] });
  assert.equal(p.said('Recording on track 2 ended there.'), 1);
});
await lossCase('a launch without the picked interface moves nowhere, says so and opens on it when it comes', undefined, async (p) => {
  assert.equal(p.engine.engineDevice(), null, 'opened another device');
  assert.deepEqual(picksOf(p.saved()), PICKS);
  assert.equal(p.said(`${EVO} is not connected. Connect it and BleepLoop picks it up`), 1);
  assert.equal(p.engine.engineOpenFailure(), `${EVO} is not connected.`);
  assert.equal(p.said('Could not open'), 0, 'the refused open is not told as well');
  await p.seconds(3);
  p.back();
  await p.seconds(2);
  assert.deepEqual(p.requests.map((r) => [r.input, r.output, r.inputChannels]), [[EVO, EVO, [0, [2, 3]]]]);
  assert.deepEqual(picksOf(p.saved()), PICKS);
}, [HDMI]);
await lossCase('a launch without it: a picked input stands, and opens with the output when that comes', undefined, async (p) => {
  await p.engine.openEngineDevice({ inputDeviceId: HDMI });
  assert.equal(p.requests.length, 0);
  p.back();
  await p.seconds(2);
  assert.deepEqual(p.requests.map((r) => [r.input, r.output]), [[HDMI, EVO]]);
  assert.deepEqual([p.saved().inputDeviceId, p.saved().outputDeviceId], [HDMI, EVO]);
}, [HDMI]);
await lossCase('a launch on System default before JACK is up opens once it lists an output', { inputDeviceId: '', outputDeviceId: '' }, async (p) => {
  await p.seconds(20);
  assert.equal(p.requests.length, 0, 'opened on no listing');
  assert.equal(p.said('is back'), 0);
  p.back();
  await p.seconds(2);
  assert.deepEqual(p.requests.map((r) => [r.input, r.output]), [[null, null]]);
}, null);
await lossCase('a launch on System default waits for nothing', { inputDeviceId: '', outputDeviceId: '' }, async (p) => {
  assert.ok(p.engine.engineDevice());
}, [HDMI]);
delete globalThis.__LF_JACK__;

console.log(`\n=== RESULT: ${passed}/${passed + failed} checks passed, ${failed} failed ===`);
process.exit(failed === 0 ? 0 : 1);
