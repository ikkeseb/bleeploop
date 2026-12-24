/**
 * Engine mode's recovery keeps a jam the engine lost without the player clearing it, on the web engine
 * fake (`src/platform/host.web.ts`; `window.__lfEngineFakeRate` sets the rate its device runs at). The
 * probe scripts the lanes on the feed and the snapshot the engine answers, and reads the recovery's
 * IndexedDB archives (the latest, those kept at other rates, and a refused restore's predecessors):
 *
 * - reset: a reset frame that blanks every lane (a new engine: another rate, a fault) keeps the saved
 *   jam, through the close guard's flush and a CLEAR ALL on the empty lanes;
 * - fault: the first take after an engine fault preserves its predecessor unless the player cleared it;
 * - fault-unheard: a take in the new engine that a save reads before the fault's frame comes keeps it too;
 * - partial: a CLEAR of one lane, or a CLEAR ALL followed by a new jam, lets no empty snapshot delete
 *   the jam (a new engine's, read before its reset frame arrives); the CLEAR of the last loop does;
 * - launch: a launch whose device runs at another rate keeps the jam and says why (a note toast, no "Done"); a new jam there
 *   moves it aside instead of overwriting it, and a launch at its rate restores it;
 * - rates: three rates keep three jams, and a launch at each restores its own;
 * - sweep: clearing a new take before it saves after a native fallback restores the unplayed archive;
 * - startup-asio, startup-asio-kept: a native ASIO return publishes its rate first after a mismatched launch;
 * - clear-open, clear-asio: a storage error while clearing a jam still allows the requested device to open;
 * - rollback-save-retained: saving a closed engine's unchanged jam before reopening leaves one copy;
 * - offline: a clear whose device stopped before the recovery saw it deletes the engine's rate's jam,
 *   never the one kept at another rate;
 * - fallback: so does a clear whose frame already carries a fallback device at that other rate (the
 *   feed reads the status after the old engine's events);
 * - confirm: a device pick the engine refuses (the rate differs while it holds loops) asks the player;
 *   declined, the pick goes back and nothing switches; confirmed, the jam is saved first, the switch is
 *   forced, and the new engine's empty lanes keep the recovery;
 * - return: after a rate switch away and back, a new lane saves alongside the original audio;
 * - return-kept: a take at the other rate moves the original jam aside before the return;
 * - rollback, rollback-offline, rollback-retained: a failed forced switch restores the old jam on rollback
 *   or a later open, and leaves an intact running jam alone;
 * - return-refused, return-refused-switch, return-kept-refused, return-kept-clear: a refused load keeps
 *   both jams through a quit, switch, quiet-window save and relaunch, or a clear before the new take saves;
 * - lost-no-device, lost-after-clear: a fallback rebuild without a running device preserves a saved jam
 *   on return, including the player's clear if it came just before the rebuild;
 * - asio-feed-first: the native ASIO reopen reports the original rate before the UI open reads it;
 * - stacked-returns: two native-only round trips keep both earlier jams, newest first on clear;
 * - rollback-offline-retained: the device closed but reopening it finds the original engine intact;
 * - first-take: a first take that starts while the ask waits, and whose commit (the device's stop) has not
 *   reached the feed yet when the player confirms, is saved from the engine's snapshot before the forced open;
 * - failed: a switch whose recovery save fails reopens the device that runs, and so does a second one.
 * - held: a take committed while the startup restore waits on the engine is saved on the next quiet window;
 * - unchanged: a restored jam that did not move leaves the archive alone, and the next change saves.
 *
 * Cannot see the native engine or Tauri: the refusal, the rates and every lane are scripted (the Rust
 * side: `src-tauri/src/engine_io/tests.rs`). `--case=<name>[,<name>]` runs some.
 * Run: pnpm probe engine-recovery-keep
 */
import assert from 'node:assert/strict';
import { watchJamSaves } from '../harness/jam-saves.ts';
import { arg, probe } from '../harness/probe.ts';

const only = arg('case');
const bar = (rate) => 2 * rate; // one 4/4 bar at 120 BPM

const lane = (state, frames) => ({
  state,
  length: state === 'Empty' ? 0 : frames,
  armed: false,
  autoArmed: false,
  canUndo: false,
  canReverse: state === 'Playing' || state === 'Stopped',
  reversed: false,
  stopAt: null,
  fading: false,
  retakePass: 0,
});
const laneEvent = (i, info) => ({ Lane: { frame: 0, lane: i, info } });
const emptyLanes = (from = 0) => [0, 1, 2, 3, 4].slice(from).map((i) => laneEvent(i, lane('Empty', 0)));

/** Before the app loads: engine mode on the fake, at the rate the session says, and page helpers. */
const init = (p) =>
  p.addInitScript(() => {
    window.__lfEngineFake = true;
    // Pages of one context share it, so a relaunch meets the rate the page before set.
    window.__lfEngineFakeRate = Number(localStorage.getItem('probe.rate') ?? 48000);
    // Set by the page before: this launch's restore waits in the engine for `__releaseLoad()`.
    if (localStorage.getItem('probe.holdLoad')) window.__lfLoadHold = new Promise((resolve) => (window.__releaseLoad = resolve));
    // While a probe sets `__holdPolls`, no interval of the page runs, autosave's poll among them: the player
    // does something before the next poll, however slow the machine is.
    const every = window.setInterval.bind(window);
    window.setInterval = (run, ...rest) => every((...args) => window.__holdPolls || run(...args), ...rest);
    /** A Float32Array's identity: its length and an FNV-1a hash of its bits. */
    const sig = (pcm) => {
      const bits = new Uint32Array(pcm.buffer, pcm.byteOffset, pcm.length);
      let h = 2166136261;
      for (const x of bits) h = Math.imul(h ^ x, 16777619) >>> 0;
      return `${pcm.length}:${h.toString(16)}`;
    };
    window.__probe = {
      sig,
      /** `lanes` of a jam at `rate` (lane 0 playing, lane 1 stopped) as the engine would hold them: the
       * bytes of their snapshot (of the engine numbered `engine`), and each lane's signature. */
      async snapshot(rate, seed, lanes = [0, 1], engine = undefined) {
        const { encodeSessionBytes } = await import('/src/platform/engine-wire.ts');
        const frames = 2 * rate;
        const pcm = lanes.map((k) =>
          Float32Array.from({ length: frames }, (_, i) => 0.3 * Math.sin((2 * Math.PI * (220 + 110 * seed + 55 * k) * i) / rate)),
        );
        const tracks = lanes.map((k) => ({ index: k, frames, reversed: false, state: k === 0 ? 'Playing' : 'Stopped' }));
        return { bytes: encodeSessionBytes({ rate, engine, masterLengthFrames: frames, bpm: 120, tracks }, pcm).buffer, sigs: pcm.map(sig) };
      },
      /** The engine's snapshot answers `lanes` of the jam; their signatures. */
      async jam(rate, seed, lanes = [0, 1], engine = undefined) {
        const { bytes, sigs } = await window.__probe.snapshot(rate, seed, lanes, engine);
        window.__lf.native.snapshotBytes = bytes;
        return sigs;
      },
      /** A recovery slot as saved: its rate, time and each stem's signature (null when empty). */
      async slot(key) {
        const db = await new Promise((resolve, reject) => {
          const r = indexedDB.open('bleeploop');
          r.onsuccess = () => resolve(r.result);
          r.onerror = () => reject(r.error);
        });
        const record = await new Promise((resolve, reject) => {
          const r = db.transaction('recovery', 'readonly').objectStore('recovery').get(key);
          r.onsuccess = () => resolve(r.result);
          r.onerror = () => reject(r.error);
        });
        db.close();
        if (!record) return null;
        const { parseZip } = await import('/src/session/unzip.ts');
        const { decodeWav } = await import('/src/session/wav.ts');
        const entries = parseZip(new Uint8Array(record.bytes));
        const session = JSON.parse(new TextDecoder().decode(entries.find((e) => e.name.endsWith('-session.json')).data));
        const stems = session.tracks.map((t) => sig(decodeWav(entries.find((e) => e.name === t.file).data).channels[0]));
        return { rate: record.rate ?? null, sampleRate: session.sampleRate, savedAt: record.savedAt, stems };
      },
    };
  });

/** Open the app in a fresh profile; resolves once its device opened (at the session's rate). */
async function boot(browser, open, context = null) {
  const ctx = context ?? (await browser.newContext({ viewport: { width: 1600, height: 900 } }));
  const app = await open({ context: ctx, init });
  await app.page.waitForFunction(() => window.__lf.native.opened.length >= 1, undefined, { timeout: 10000 });
  return { ...app, context: ctx };
}

/** The player's CLEAR of a 44.1 kHz jam in the frame that also carries `status`, beside a 48 kHz jam kept
 * aside: the clear deletes only its own engine's jam. */
async function clearAsTheDeviceMoves(browser, open, status, how) {
    const first = await boot(browser, open);
    await emptyEngine(first.page, 48000);
    const jamA = await commitJam(first.page, 48000, 18);
    await saved(first.page, jamA, 'the 48 kHz jam');
    const second = await relaunch(browser, open, first, 44100);
    await emptyEngine(second.page, 44100);
    const jamB = await commitJam(second.page, 44100, 19);
    await saved(second.page, jamB, 'the 44.1 kHz jam');

    // The player clears the 44.1 kHz jam, and the device stops (or a fallback at 48 kHz opens) in the same
    // feed frame: the clear is still the 44.1 kHz engine's, so the 48 kHz jam kept aside stays.
    await second.page.evaluate(() => (window.__lf.native.snapshotBytes = null));
    await emit(second.page, {
      status,
      events: [
        ...[0, 1, 2, 3, 4].flatMap((i) => [{ Cleared: { frame: 0, lane: i } }, laneEvent(i, lane('Empty', 0))]),
        { Transport: { frame: 0, master: 0, bpm: 120, locked: false } },
      ],
    });
    await settle(second.page);
    const held = await keys(second.page, ['latest', 'kept-48000', 'kept-44100']);
    console.log(`after the clear ${how}`, JSON.stringify(held));
    assert.deepEqual(held, { latest: null, 'kept-48000': jamA, 'kept-44100': null }, 'the clear deleted the 44.1 kHz jam, not the 48 kHz one');
    await second.context.close();
  }

let seq = 0;
const emit = (page, frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], device: [], peaks: [], anchor: null, meter: null, ...frame });

/** The device a new engine runs on, at `rate` (a fallback after a loss). */
const fallback = (rate) => ({
  backend: 'Wasapi',
  sampleRate: rate,
  block: 480,
  inputName: 'Backup input',
  outputName: 'Backup output',
  alignFrames: 0,
  inputFrames: 0,
  inputOpen: true,
});

/** The engine's first frame: every lane EMPTY at `rate` (a new engine, or the one a launch meets); with
 * `status`, on that device. */
const emptyEngine = (page, rate, status) =>
  emit(page, {
    reset: true,
    settings: [],
    events: [{ Transport: { frame: 0, master: 0, bpm: 120, locked: false } }, ...emptyLanes(), { Selected: { frame: 0, lane: 0 } }],
    anchor: { frame: 0, atMs: Date.now(), rate, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
    ...(status ? { status } : {}),
  });

/** The engine's CLEAR of `lanes`: Cleared before each lane's own event, then (all of them) the empty
 * transport. */
const clearLanes = (page, lanes = [0, 1, 2, 3, 4]) =>
  emit(page, {
    events: [
      ...lanes.flatMap((i) => [{ Cleared: { frame: 0, lane: i } }, laneEvent(i, lane('Empty', 0))]),
      ...(lanes.length === 5 ? [{ Transport: { frame: 0, master: 0, bpm: 120, locked: false } }] : []),
    ],
  });

/** Close `app`'s page and launch again in its profile on a device at `rate`. */
async function relaunch(browser, open, app, rate) {
  await app.page.evaluate((r) => localStorage.setItem('probe.rate', String(r)), rate);
  await app.page.close();
  const next = await boot(browser, open, app.context);
  await next.page.evaluate(() => window.__lf.autosave.ready());
  return next;
}

/** The session the fake engine was asked to load last: its signatures (none loaded: null). */
const loaded = (page) =>
  page.evaluate(async () => {
    const sessions = window.__lf.native.loadedSessions;
    if (sessions.length === 0) return null;
    const { decodeLoadSession } = await import('/src/platform/engine-wire.ts');
    const { header, pcm } = decodeLoadSession(sessions.at(-1).slice().buffer);
    // Each lane's left side (the scripted jams have their sides alike).
    return { master: header.masterLengthFrames, sigs: pcm.map(([left]) => window.__probe.sig(left)) };
  });

/** The stems each recovery key holds (keys it lacks: null). */
async function keys(page, names) {
  const out = {};
  for (const name of names) out[name] = (await slot(page, name))?.stems ?? null;
  return out;
}

/** A committed loop's waveform, as the feed draws it (its values follow `seed`). */
const wave = (i, seed) => ({ lane: i, start: 0, count: 4, min: [-0.1, -0.2, -0.1 * seed, -0.3], max: [0.1, 0.2, 0.1 * seed, 0.3] });

/** Two committed lanes at `rate` on the feed, with their waveforms, the snapshot to match; their
 * signatures. */
async function commitJam(page, rate, seed) {
  const sigs = await page.evaluate(([r, s]) => window.__probe.jam(r, s), [rate, seed]);
  await emit(page, {
    events: [
      { Transport: { frame: 0, master: bar(rate), bpm: 120, locked: true } },
      laneEvent(0, lane('Playing', bar(rate))),
      laneEvent(1, lane('Stopped', bar(rate))),
    ],
    peaks: [wave(0, seed), wave(1, seed)],
  });
  return sigs;
}

const slot = (page, key) => page.evaluate((k) => window.__probe.slot(k), key);

/** Wait until the `latest` slot holds `stems` (a save), at most 15 s. */
async function saved(page, stems, what) {
  for (let t0 = Date.now(); ; await page.waitForTimeout(250)) {
    const latest = await slot(page, 'latest').catch(() => null);
    if (latest && JSON.stringify(latest.stems) === JSON.stringify(stems)) return latest;
    assert.ok(Date.now() - t0 < 15000, `${what}: autosave saved the jam within 15 s (latest: ${JSON.stringify(latest)})`);
  }
}

/** Hold autosave's poll (`init`): what follows happens before it sees the change. */
const holdPolls = (page, hold) => page.evaluate((on) => (window.__holdPolls = on), hold);

/** Let autosave see the change, wait out its quiet window, then flush as the close guard does. */
async function settle(page) {
  await page.waitForTimeout(3200);
  await page.evaluate(() => window.__lf.autosave.flush());
}

/** Answer the app's rate ask (`src/ui/confirm/`) with `button` once it shows; resolves with its text. */
async function answerAsk(page, button) {
  const ask = page.getByRole('alertdialog', { name: 'Sample rate change', exact: true });
  await ask.waitFor({ timeout: 5000 });
  const body = await ask.locator('#lf-confirm-body').innerText();
  await ask.getByRole('button', { name: button, exact: true }).click();
  await ask.waitFor({ state: 'detached' });
  return body;
}

/** An Audio Settings reopen, including the rate refusal when the outgoing engine holds audio. */
async function switchRate(page, from, to, holdsLoops) {
  await page.evaluate(([from, to, holds]) => {
    window.__lfEngineFakeRate = to;
    window.__lf.native.refusal = holds ? { device: 'Probe Interface', from, to } : null;
  }, [from, to, holdsLoops]);
  const opening = page.evaluate(async (sampleRate) => {
    const { openEngineDevice } = await import('/src/ui/state/engine-store.ts');
    return (await openEngineDevice({ sampleRate }))?.sampleRate;
  }, to);
  if (holdsLoops) await answerAsk(page, 'Switch');
  assert.equal(await opening, to);
}

async function returnToRate({ browser, open }, recordAtOtherRate, refuseLoad = false) {
  const { page, context, consumeConsoleErrors } = await boot(browser, open);
  await emptyEngine(page, 48000);
  await page.evaluate(() => window.__lf.autosave.ready());
  const original = await commitJam(page, 48000, 24);
  await switchRate(page, 48000, 44100, true);
  assert.deepEqual((await slot(page, 'latest'))?.stems, original);
  await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
  await emptyEngine(page, 44100);
  // With a second jam the old lanes can still be on the feed when the return open answers.
  let otherJam = recordAtOtherRate ? await commitJam(page, 44100, 26) : null;
  if (refuseLoad === 'clear-other') {
    await page.evaluate(() => window.__lf.autosave.flush());
    await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
    await clearLanes(page);
    await page.evaluate(() => window.__lf.autosave.flush());
    assert.equal(await slot(page, 'latest'), null);
    assert.deepEqual((await slot(page, 'kept-48000'))?.stems, original);
    otherJam = null;
  }
  if (refuseLoad) {
    // The feed still shows the other jam when the open answers, so a poll from then on would save the take.
    if (refuseLoad === 'clear') await holdPolls(page, true);
    await page.evaluate((mode) => {
      const native = window.__lf.native;
      const open = native.open;
      native.open = async (...args) => {
        const status = await open.call(native, ...args);
        native.open = open;
        // A pedal take and a quit reach the new engine before the device open answers the UI.
        const take = await window.__probe.snapshot(48000, 25, [2]);
        native.snapshotBytes = take.bytes;
        window.__newStems = take.sigs;
        if (mode === 'quit') window.__quitDuringOpen = window.__lf.autosave.quitSave();
        return status;
      };
      const load = native.loadSession;
      native.loadSession = async () => {
        native.loadSession = load;
        throw new Error('The returning engine already holds a take');
      };
    }, refuseLoad);
  }
  await switchRate(page, 44100, 48000, otherJam !== null);
  await emptyEngine(page, 48000);

  if (refuseLoad) {
    const take = await page.evaluate(() => window.__newStems);
    await emit(page, { events: [laneEvent(2, lane('Playing', bar(48000)))], peaks: [wave(2, 25)] });
    assert.equal(consumeConsoleErrors('Jam recovery failed after a rate change').length, 1);
    let current = page;
    if (refuseLoad === 'switch') {
      // Before the quiet-window save, a confirmed switch must be able to save this new take too.
      await switchRate(page, 48000, 44100, true);
      assert.deepEqual((await slot(page, [48000, 1]))?.stems, original);
      assert.deepEqual((await slot(page, 'latest'))?.stems, take);
      await emptyEngine(page, 44100);
      await switchRate(page, 44100, 48000, false);
      assert.deepEqual((await loaded(page))?.sigs, take);
      await emit(page, { events: [laneEvent(2, lane('Playing', bar(48000)))] });
    } else if (refuseLoad === 'clear') {
      assert.deepEqual((await slot(page, 'kept-48000'))?.stems, original, 'the take is cleared before the first save');
    } else {
      if (refuseLoad === 'quit') await page.evaluate(() => window.__quitDuringOpen);
      await saved(page, take, 'the new recording even after the refused load');
      assert.deepEqual((await slot(page, [48000, 1]))?.stems, original, 'the original PCM survives separately');
      current = (await relaunch(browser, open, { page, context }, 48000)).page;
      assert.deepEqual((await loaded(current))?.sigs, take, 'the newest take is playable after a relaunch');
      await emit(current, { events: [laneEvent(2, lane('Playing', bar(48000)))] });
    }
    await current.evaluate(() => (window.__lf.native.snapshotBytes = null));
    await clearLanes(current);
    await holdPolls(current, false);
    await current.evaluate(() => window.__lf.autosave.flush());
    assert.deepEqual((await loaded(current))?.sigs, original, 'clearing the new take restores the original jam');
    await saveAnotherLane(current, original);
    assert.equal(await slot(current, [48000, 1]), null, 'the restored jam can be edited and saved normally');
    if (otherJam) assert.deepEqual((await slot(current, 'kept-44100'))?.stems, otherJam);
    await context.close();
    return;
  }

  await saveAnotherLane(page, original);
  if (otherJam) assert.deepEqual((await slot(page, 'kept-44100'))?.stems, otherJam);
  await context.close();
}

async function saveAnotherLane(page, original) {
  // The new take joins whatever PCM the app actually loaded into the returning engine.
  const newStem = await page.evaluate(async () => {
    const { splitSessionBytes, encodeSessionBytes } = await import('/src/platform/engine-wire.ts');
    const take = await window.__probe.snapshot(48000, 25, [2]);
    const { header, pcm } = splitSessionBytes(take.bytes);
    const loaded = window.__lf.native.loadedSessions.at(-1);
    if (loaded) {
      const held = splitSessionBytes(loaded.slice().buffer);
      header.tracks.unshift(...held.header.tracks);
      pcm.unshift(...held.pcm);
    }
    window.__lf.native.snapshotBytes = encodeSessionBytes(header, pcm).buffer;
    return take.sigs[0];
  });
  await emit(page, { events: [laneEvent(2, lane('Playing', bar(48000)))], peaks: [wave(2, 25)] });
  await page.evaluate(() => window.__lf.autosave.flush());
  assert.deepEqual((await slot(page, 'latest'))?.stems, [...original, newStem], 'the next save keeps both original stems and the new take');
}

async function failedRateSwitch({ browser, open }, outcome) {
  const { page, context, consumeConsoleErrors } = await boot(browser, open);
  await emptyEngine(page, 48000);
  await page.evaluate(() => window.__lf.autosave.ready());
  const original = await commitJam(page, 48000, 24);
  await page.evaluate((outcome) => {
    const native = window.__lf.native;
    const open = native.open;
    native.refusal = { device: 'Probe Interface', from: 48000, to: 44100 };
    native.open = async (request, force) => {
      if (!force) return open.call(native, request, force);
      native.open = open;
      // The candidate engine was built but its stream failed. Native reopened the old device
      // with a new empty engine at the original rate, while the requested open still rejects.
      window.__lfEngineFakeRate = 48000;
      native.refusal = null;
      if (!outcome.startsWith('offline')) await open.call(native, request, true);
      if (!outcome.endsWith('retained')) native.snapshotBytes = null;
      throw new Error('The candidate stream failed to start');
    };
  }, outcome);
  const opening = page.evaluate(async () => {
    const { openEngineDevice } = await import('/src/ui/state/engine-store.ts');
    return openEngineDevice({ sampleRate: 44100 });
  });
  await answerAsk(page, 'Switch');
  assert.equal(await opening, null);
  assert.deepEqual((await slot(page, 'latest'))?.stems, original);
  if (outcome.startsWith('offline')) {
    assert.equal(await page.evaluate(() => window.__lf.native.status()), null);
    if (outcome === 'offline-save-retained') {
      // The engine can still answer snapshots before its device reopens.
      await page.evaluate(() => window.__lf.autosave.flush());
      await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
      await clearLanes(page);
      await page.evaluate(() => window.__lf.autosave.flush());
      assert.equal(await slot(page, 'latest'), null, 'the cleared jam must not return as its own predecessor');
    }
    await switchRate(page, 48000, 48000, false);
  }
  if (outcome.endsWith('retained')) {
    assert.equal(await loaded(page), null, 'the original engine still holds its jam and needs no load');
    const edited = await commitJam(page, 48000, 28);
    await page.evaluate(() => window.__lf.autosave.flush());
    assert.deepEqual((await slot(page, 'latest'))?.stems, edited);
    assert.equal(await slot(page, [48000, 1]), null, 'a retained live jam saves normally');
  } else {
    await emptyEngine(page, 48000, fallback(48000));
    await saveAnotherLane(page, original);
  }
  assert.equal(consumeConsoleErrors('device open failed').length, 1);
  await context.close();
}

async function lostWithoutDevice({ browser, open }, cleared) {
  const { page, context, consumeConsoleErrors } = await boot(browser, open);
  await emptyEngine(page, 48000);
  const original = await commitJam(page, 48000, 24);
  await page.evaluate(() => window.__lf.autosave.flush());
  await page.evaluate(() => {
    window.__lf.native.snapshotBytes = null;
    return window.__lf.native.close();
  });
  if (cleared) await clearLanes(page);
  // The fallback built an engine but its stream never started. No status ever named 44.1 kHz.
  await emit(page, { reset: true, status: null, device: [
    { Lost: { backend: 'Asio', reason: 'The device disconnected' } },
    { LoopsDropped: { device: 'Probe Interface', from: 48000, to: 44100 } },
  ] });
  await switchRate(page, 48000, 48000, false);
  if (cleared) {
    assert.equal(await loaded(page), null);
    assert.equal(await slot(page, 'latest'), null, 'the pending clear still deletes the departed jam');
  }
  await saveAnotherLane(page, cleared ? [] : original);
  assert.equal(consumeConsoleErrors('device lost').length, 1);
  assert.equal(consumeConsoleErrors('left the engine').length, 1);
  await context.close();
}

async function openAsioOnAuto(page) {
  await page.evaluate(async () => {
    const { probeAsio } = await import('/src/ui/state/audio-devices.ts');
    const { openEngineDevice } = await import('/src/ui/state/engine-store.ts');
    window.__lf.platform.pluginHost.asioProbe = async () => ({ status: 'ready', detail: 'A' });
    await probeAsio(true);
    await openEngineDevice();
  });
  const initial = await page.evaluate(() => window.__lf.native.opened.at(-1));
  assert.equal(initial.backend, 'Asio');
  assert.equal(initial.sampleRate, null, 'the driver chooses the rate');
}

async function asioReturn(page, original, leaveFirst) {
  await page.evaluate(() => {
    const native = window.__lf.native;
    window.__lf.platform.pluginHost.asioSwitch = async (driver) => {
      window.__lfEngineFakeRate = driver === 'B' ? 44100 : 48000;
      if (driver === 'B') {
        native.refusal = { device: 'B', from: 48000, to: 44100 };
      } else {
        native.refusal = null;
        native.snapshotBytes = null;
        await native.open(native.opened.at(-1));
        await new Promise((resolve) => { window.__finishSwitch = resolve; });
      }
      return { status: 'ready', detail: driver };
    };
  });
  const pick = (driver) => page.evaluate(async (name) => {
    const { switchEngineAsioDriver } = await import('/src/ui/state/engine-store.ts');
    return (await switchEngineAsioDriver(name))?.sampleRate;
  }, driver);
  if (leaveFirst) {
    const away = pick('B');
    await answerAsk(page, 'Switch');
    assert.equal(await away, 44100);
    assert.deepEqual((await slot(page, 'latest'))?.stems, original);
    await emptyEngine(page, 44100);
  }
  const back = pick('A');
  await page.waitForFunction(() => typeof window.__finishSwitch === 'function');
  await emptyEngine(page, 48000, { ...fallback(48000), backend: 'Asio' });
  await page.evaluate(() => window.__finishSwitch());
  assert.equal(await back, 48000);
}

async function startupAsio({ browser, open }, fromKept) {
  const first = await boot(browser, open);
  await emptyEngine(first.page, 48000);
  const original = await commitJam(first.page, 48000, 24);
  await first.page.evaluate(() => window.__lf.autosave.flush());
  let app = await relaunch(browser, open, first, 44100);
  if (fromKept) {
    await emptyEngine(app.page, 44100);
    await commitJam(app.page, 44100, 26);
    await app.page.evaluate(() => window.__lf.autosave.flush());
    app = await relaunch(browser, open, app, 96000);
    assert.deepEqual((await slot(app.page, 'kept-48000'))?.stems, original);
  }
  await openAsioOnAuto(app.page);
  await asioReturn(app.page, original, false);
  await saveAnotherLane(app.page, original);
  await app.context.close();
}

async function failedClearOpen({ browser, open }, asio) {
  const { page, context, consumeConsoleErrors } = await boot(browser, open);
  await emptyEngine(page, 48000);
  const original = await commitJam(page, 48000, 24);
  await page.evaluate(() => window.__lf.autosave.flush());
  await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
  await holdPolls(page, true); // the open meets the clear first, and no poll retries it before the checks
  await clearLanes(page);
  const attempt = await page.evaluate(async (asio) => {
    const { native, platform } = window.__lf;
    const { openEngineDevice, switchEngineAsioDriver } = await import('/src/ui/state/engine-store.ts');
    const del = IDBObjectStore.prototype.delete;
    let deletions = 0;
    let switches = 0;
    platform.pluginHost.asioSwitch = async () => { switches++; return { status: 'ready', detail: '' }; };
    const before = native.opened.length;
    IDBObjectStore.prototype.delete = function (...args) {
      if (this.name === 'recovery') {
        deletions++;
        throw new Error('injected clear failure');
      }
      return del.apply(this, args);
    };
    try {
      const device = asio ? await switchEngineAsioDriver('B') : await openEngineDevice();
      return { opened: native.opened.length - before, switches, deletions, rate: device?.sampleRate };
    } finally { IDBObjectStore.prototype.delete = del; }
  }, asio);
  assert.ok(attempt.deletions > 0, 'the pending clear tried to delete the saved jam');
  assert.equal(attempt.opened, 1, 'the requested native device opens despite the failed clear');
  assert.equal(attempt.switches, Number(asio), 'the ASIO driver switch reaches the host');
  assert.equal(attempt.rate, 48000);
  assert.deepEqual((await slot(page, 'latest'))?.stems, original, 'a rejected delete left the archive intact');
  await page.locator('.toast__msg', { hasText: 'Could not clear the saved loops before opening the audio device.' }).waitFor();
  assert.ok(consumeConsoleErrors('injected clear failure').length > 0);
  await holdPolls(page, false);
  await page.evaluate(() => window.__lf.autosave.flush());
  assert.equal(await slot(page, 'latest'), null, 'the clear can retry once storage works');
  await context.close();
}

const cases = {
  'clear-open': (rig) => failedClearOpen(rig, false),
  'clear-asio': (rig) => failedClearOpen(rig, true),
  'startup-asio': (rig) => startupAsio(rig, false),
  'startup-asio-kept': (rig) => startupAsio(rig, true),
  'rollback-save-retained': (rig) => failedRateSwitch(rig, 'offline-save-retained'),
  'lost-no-device': (rig) => lostWithoutDevice(rig, false),
  'lost-after-clear': (rig) => lostWithoutDevice(rig, true),

  async fault({ browser, open }) {
    for (const cleared of [false, true]) {
      const { page, context, consumeConsoleErrors } = await boot(browser, open);
      await emptyEngine(page, 48000);
      const original = await commitJam(page, 48000, 24);
      await page.evaluate(() => window.__lf.autosave.flush());
      await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
      if (cleared) await clearLanes(page);
      await emit(page, { reset: true, status: fallback(48000), device: ['EngineFaulted'] });
      const next = await commitJam(page, 48000, 26);
      await page.evaluate(() => window.__lf.autosave.flush());
      const previous = await slot(page, [48000, 1]);
      console.log('after fault', { cleared, previous: previous?.stems });
      assert.deepEqual((await slot(page, 'latest'))?.stems, next);
      assert.deepEqual(previous?.stems ?? null, cleared ? null : original);
      assert.equal(consumeConsoleErrors('engine faulted').length, 1);
      await context.close();
    }
  },

  async 'fault-unheard'({ browser, open }) {
    for (const how of ['flush', 'quitSave', 'clearPress']) {
      const { page, context, consumeConsoleErrors } = await boot(browser, open);
      await emptyEngine(page, 48000);
      const original = await commitJam(page, 48000, 24);
      await page.evaluate(() => window.__lf.autosave.flush());
      await holdPolls(page, true);
      // The engine faulted, a new one was built, and a take closed in it, all before its reset frame came.
      const next = await page.evaluate(() => window.__probe.jam(48000, 26, [0, 1], 1));
      if (how !== 'clearPress') await page.evaluate((save) => window.__lf.autosave[save](), how);
      const unheard = { latest: (await slot(page, 'latest'))?.stems, kept: (await slot(page, [48000, 1]))?.stems };
      console.log('before the fault is heard', how, unheard);
      if (how !== 'quitSave') {
        // The frame that tells of it all; with `clearPress`, of a first CLEAR too, which saves at once.
        await emit(page, {
          reset: true,
          engine: 1,
          status: fallback(48000),
          device: ['EngineFaulted'],
          events: [
            { Transport: { frame: 0, master: bar(48000), bpm: 120, locked: true } },
            laneEvent(0, lane('Playing', bar(48000))),
            laneEvent(1, lane('Stopped', bar(48000))),
            ...(how === 'clearPress' ? [{ Refused: { frame: 0, lane: 0, reason: 'ConfirmClear' } }] : []),
          ],
          peaks: [wave(0, 26), wave(1, 26)],
        });
        await holdPolls(page, false);
        await saved(page, next, 'the new take');
        assert.equal(consumeConsoleErrors('engine faulted').length, 1);
      }
      assert.deepEqual((await slot(page, 'latest'))?.stems, next, `${how}: the new take is the latest`);
      assert.deepEqual((await slot(page, [48000, 1]))?.stems, original, `${how}: the faulted engine's jam is kept`);
      await context.close();
    }
  },

  async 'stacked-returns'({ browser, open }) {
    const { page, context, consumeConsoleErrors } = await boot(browser, open);
    await emptyEngine(page, 48000);
    const jams = [await commitJam(page, 48000, 24)];
    await page.evaluate(() => window.__lf.autosave.flush());
    for (const seed of [26, 27]) {
      // Both devices reopen entirely on the native side. The player records before selecting a device.
      await emit(page, { reset: true, status: fallback(44100), device: [
        { LoopsDropped: { device: 'Probe Interface', from: 48000, to: 44100 } },
      ] });
      await emptyEngine(page, 48000, fallback(48000));
      jams.push(await commitJam(page, 48000, seed));
      await page.evaluate(() => window.__lf.autosave.flush());
    }
    assert.deepEqual((await slot(page, 'latest'))?.stems, jams[2]);
    for (const depth of [2, 1]) {
      const previous = jams[depth - 1];
      assert.deepEqual((await slot(page, [48000, depth]))?.stems, previous);
      await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
      await clearLanes(page);
      await page.evaluate(() => window.__lf.autosave.flush());
      assert.deepEqual((await loaded(page))?.sigs, previous, 'a clear restores exactly one predecessor');
      assert.equal(await slot(page, [48000, depth]), null);
      await emit(page, { events: [laneEvent(0, lane('Playing', bar(48000))), laneEvent(1, lane('Stopped', bar(48000)))] });
    }
    assert.equal(consumeConsoleErrors('left the engine').length, 2);
    await context.close();
  },

  async 'asio-feed-first'({ browser, open }) {
    const { page, context } = await boot(browser, open);
    await openAsioOnAuto(page);
    await emptyEngine(page, 48000, { ...fallback(48000), backend: 'Asio' });
    const original = await commitJam(page, 48000, 24);
    await asioReturn(page, original, true);
    await saveAnotherLane(page, original);
    await context.close();
  },

  'rollback-offline-retained': (rig) => failedRateSwitch(rig, 'offline-retained'),
  rollback: (rig) => failedRateSwitch(rig, 'rebuilt'),
  'rollback-offline': (rig) => failedRateSwitch(rig, 'offline'),
  'rollback-retained': (rig) => failedRateSwitch(rig, 'retained'),

  async reset({ browser, open }) {
    const { page, context } = await boot(browser, open);
    await emptyEngine(page, 48000);
    const jam = await commitJam(page, 48000, 1);
    const before = await saved(page, jam, 'the jam');

    // A new engine (another rate, a fault): the reset frame blanks every lane.
    await emptyEngine(page, 48000);
    await settle(page);
    const afterReset = await slot(page, 'latest');
    console.log('after the reset', JSON.stringify(afterReset));
    assert.deepEqual(afterReset, before, 'a reset frame that blanks every lane keeps the recovery');

    // CLEAR ALL on the lanes the reset emptied: the engine reports Cleared on each, but none held a loop.
    await emit(page, { events: [0, 1, 2, 3, 4].flatMap((i) => [{ Cleared: { frame: 0, lane: i } }, laneEvent(i, lane('Empty', 0))]) });
    await settle(page);
    assert.deepEqual(await slot(page, 'latest'), before, 'a CLEAR ALL of lanes that held no loop keeps it too');
    await context.close();
  },

  async partial({ browser, open }) {
    const { page, context } = await boot(browser, open);
    await emptyEngine(page, 48000);
    const jam = await commitJam(page, 48000, 6);
    await saved(page, jam, 'the jam');

    // CLEAR on lane 1 alone: the engine's snapshot holds lane 2 now, and the recovery saves that.
    await page.evaluate(() => window.__probe.jam(48000, 6, [1]));
    await clearLanes(page, [0]);
    const kept = await saved(page, [jam[1]], 'the jam without lane 1');
    // A new engine (another rate, a fault) whose reset frame has not arrived: its snapshot is empty while
    // the lanes here still show lane 2's loop. The close guard's flush reads it.
    await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
    await page.evaluate(() => window.__lf.autosave.flush());
    const afterFlush = await slot(page, 'latest');
    console.log('partial CLEAR, then an empty snapshot:', JSON.stringify(afterFlush?.stems ?? null));
    assert.deepEqual(afterFlush, kept, "a partial CLEAR does not let a new engine's empty snapshot delete the jam");
    await emptyEngine(page, 48000);
    await settle(page);
    assert.deepEqual(await slot(page, 'latest'), kept, 'nor its reset frame');

    // CLEAR ALL, and a new jam commits before the recovery deleted the old one: the clear is spent on
    // nothing, and a new engine's empty snapshot keeps the new jam.
    const jamB = await commitJam(page, 48000, 7);
    await saved(page, jamB, 'the next jam');
    await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
    await clearLanes(page);
    await page.waitForTimeout(300);
    const jamC = await commitJam(page, 48000, 8);
    const savedC = await saved(page, jamC, 'the jam recorded after CLEAR ALL');
    await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
    await page.evaluate(() => window.__lf.autosave.flush());
    const afterRecommit = await slot(page, 'latest');
    console.log('CLEAR ALL, a new jam, then an empty snapshot:', JSON.stringify(afterRecommit?.stems ?? null));
    assert.deepEqual(afterRecommit, savedC, 'a commit after CLEAR ALL cancels its permission to delete');

    // The CLEAR of the last loop empties the looper: that deletes the recovery.
    await emptyEngine(page, 48000);
    const jamD = await commitJam(page, 48000, 9);
    await saved(page, jamD, 'a fourth jam');
    await page.evaluate(() => window.__probe.jam(48000, 9, [1]));
    await clearLanes(page, [0]);
    await saved(page, [jamD[1]], 'the fourth jam without lane 1');
    await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
    await clearLanes(page, [1]);
    await settle(page);
    assert.equal(await slot(page, 'latest'), null, 'the CLEAR of the last loop deletes the recovery');
    await context.close();
  },

  async launch({ browser, open }) {
    const first = await boot(browser, open);
    const { context } = first;
    await emptyEngine(first.page, 48000);
    const jamA = await commitJam(first.page, 48000, 3);
    await saved(first.page, jamA, 'the 48 kHz jam');
    await first.page.evaluate(() => localStorage.setItem('probe.rate', '44100'));
    await first.page.close();

    // A launch on a device at 44.1 kHz: the 48 kHz jam cannot load there. It stays, and a toast says why.
    const second = await boot(browser, open, context);
    await second.page.evaluate(() => window.__lf.autosave.ready());
    await second.page.getByText('Loops kept in recovery').waitFor({ timeout: 5000 });
    const detail = await second.page.locator('.toast', { hasText: 'Loops kept in recovery' }).locator('.toast__detail').innerText();
    assert.ok(detail.length <= 140 && !detail.endsWith('…'), `the whole instruction is visible: ${detail}`);
    assert.match(detail, /Audio Settings/);
    // Kept loops are a note to act on, not a finished action: no ✓ and no "Done" for a screen reader.
    const keptToast = await second.page.locator('.toast', { hasText: 'Loops kept in recovery' }).evaluate((el) => ({
      note: el.classList.contains('toast--note'), spoken: el.querySelector('.lf-visually-hidden')?.textContent }));
    assert.deepEqual(keptToast, { note: true, spoken: 'Note' }, 'the kept loops toast as a note');
    assert.equal(await second.page.evaluate(() => window.__lf.native.loadedSessions.length), 0, 'nothing loads at the wrong rate');
    assert.deepEqual((await slot(second.page, 'latest')).stems, jamA, 'the 48 kHz jam is still the latest');

    // A new jam at 44.1 kHz saves without overwriting it: the 48 kHz one moves aside.
    await emptyEngine(second.page, 44100);
    const jamB = await commitJam(second.page, 44100, 4);
    const latestB = await saved(second.page, jamB, 'the 44.1 kHz jam');
    const kept = await slot(second.page, 'kept-48000');
    console.log('latest', JSON.stringify(latestB), 'kept', JSON.stringify(kept));
    assert.equal(latestB.rate, 44100);
    assert.deepEqual([kept?.rate, kept?.sampleRate, kept?.stems], [48000, 48000, jamA], 'the 48 kHz jam is kept aside');
    await second.page.evaluate(() => localStorage.setItem('probe.rate', '48000'));
    await second.page.close();

    // Back on a 48 kHz device: the kept jam comes back, and the slots swap.
    const third = await boot(browser, open, context);
    await third.page.waitForFunction(() => window.__lf.native.loadedSessions.length === 1, undefined, { timeout: 15000 });
    const loaded = await third.page.evaluate(async () => {
      const { decodeLoadSession } = await import('/src/platform/engine-wire.ts');
      const { header, pcm } = decodeLoadSession(window.__lf.native.loadedSessions[0].slice().buffer);
      return { header, sigs: pcm.map(([left]) => window.__probe.sig(left)) };
    });
    console.log('restored', JSON.stringify(loaded.header));
    assert.equal(loaded.header.masterLengthFrames, bar(48000));
    assert.deepEqual(loaded.sigs, jamA, 'the 48 kHz jam is restored exactly');
    await saved(third.page, jamA, 'the slots swap');
    assert.deepEqual((await slot(third.page, 'kept-44100'))?.stems, jamB, 'the 44.1 kHz jam waits in its place');
    assert.equal(await slot(third.page, 'kept-48000'), null, 'the restored jam is the latest, not kept too');
    await context.close();
  },

  async rates({ browser, open }) {
    const first = await boot(browser, open);
    await emptyEngine(first.page, 48000);
    const jamA = await commitJam(first.page, 48000, 10);
    await saved(first.page, jamA, 'the 48 kHz jam');

    const second = await relaunch(browser, open, first, 44100);
    await emptyEngine(second.page, 44100);
    const jamB = await commitJam(second.page, 44100, 11);
    await saved(second.page, jamB, 'the 44.1 kHz jam');

    // A third rate: its jam must not push the first one out.
    const third = await relaunch(browser, open, second, 96000);
    await third.page.getByText('Loops kept in recovery').waitFor({ timeout: 5000 });
    await emptyEngine(third.page, 96000);
    const jamC = await commitJam(third.page, 96000, 12);
    await saved(third.page, jamC, 'the 96 kHz jam');

    // Back at 48 kHz, then at 44.1 kHz: each launch restores its own rate's jam.
    const fourth = await relaunch(browser, open, third, 48000);
    await fourth.page.waitForFunction(() => window.__lf.native.loadedSessions.length === 1, undefined, { timeout: 15000 }).catch(() => null);
    const at48 = await loaded(fourth.page);
    console.log('restored at 48 kHz', JSON.stringify(at48));
    assert.deepEqual(at48?.sigs, jamA, 'the 48 kHz jam survived two jams at other rates');
    await saved(fourth.page, jamA, 'the 48 kHz jam is the latest again');
    const fifth = await relaunch(browser, open, fourth, 44100);
    await fifth.page.waitForFunction(() => window.__lf.native.loadedSessions.length === 1, undefined, { timeout: 15000 }).catch(() => null);
    assert.deepEqual((await loaded(fifth.page))?.sigs, jamB, 'and the 44.1 kHz one');
    await saved(fifth.page, jamB, 'the 44.1 kHz jam is the latest');
    const held = await keys(fifth.page, ['kept-48000', 'kept-44100', 'kept-96000']);
    console.log('kept', JSON.stringify(held));
    assert.deepEqual(held, { 'kept-48000': jamA, 'kept-44100': null, 'kept-96000': jamC }, 'one jam per rate, the latest not kept twice');
    await fifth.context.close();
  },

  async sweep({ browser, open }) {
    const first = await boot(browser, open);
    await emptyEngine(first.page, 48000);
    const jamA = await commitJam(first.page, 48000, 13);
    await saved(first.page, jamA, 'the 48 kHz jam');
    const second = await relaunch(browser, open, first, 44100);
    await emptyEngine(second.page, 44100);
    const jamB = await commitJam(second.page, 44100, 14);
    await saved(second.page, jamB, 'the 44.1 kHz jam');

    // The engine is rebuilt at 48 kHz (a fallback device): the player records there and clears it all
    // before a save lands. Only the new take was played: its clear returns the older saved jam.
    await emptyEngine(second.page, 48000, fallback(48000));
    await commitJam(second.page, 48000, 15);
    await second.page.waitForTimeout(300);
    await second.page.evaluate(() => (window.__lf.native.snapshotBytes = null));
    await clearLanes(second.page);
    await settle(second.page);
    assert.deepEqual((await loaded(second.page))?.sigs, jamA, 'the unplayed 48 kHz archive returns on clear');
    const held = await keys(second.page, ['latest', 'kept-48000', 'kept-44100']);
    assert.deepEqual(held, { latest: jamA, 'kept-48000': null, 'kept-44100': jamB });
    const third = await relaunch(browser, open, second, 48000);
    assert.deepEqual((await loaded(third.page))?.sigs, jamA, 'the original also survives relaunch');
    await third.context.close();
  },

  offline: ({ browser, open }) => clearAsTheDeviceMoves(browser, open, null, 'with the device down'),
  fallback: ({ browser, open }) => clearAsTheDeviceMoves(browser, open, fallback(48000), 'with a 48 kHz fallback in its frame'),

  async confirm({ browser, open }) {
    const { page, context } = await boot(browser, open);
    await emptyEngine(page, 48000);
    const jam = await commitJam(page, 48000, 5);
    const before = await saved(page, jam, 'the jam');
    await page.evaluate(() => {
      window.__lf.native.refusal = { device: 'Probe Interface', from: 48000, to: 44100 };
      window.__lf.ui.openSettings();
    });
    const buffer = page.getByRole('combobox', { name: 'Buffer size in frames' });
    const was = await buffer.inputValue();
    const pick = was === '256' ? '512' : '256';
    const opens = () => page.evaluate(() => window.__lf.native.forced.slice());
    const opened = (await opens()).length;

    // Declined: nothing switches, and the pick goes back to the device that runs.
    await buffer.selectOption(pick);
    const asked = await answerAsk(page, 'Cancel');
    await page.waitForFunction((n) => window.__lf.native.forced.length === n + 1, opened, { timeout: 5000 });
    await page.waitForFunction((v) => document.querySelector('select[aria-label="Buffer size in frames"]').value === v, was, { timeout: 5000 });
    console.log('asked:', JSON.stringify(asked));
    assert.match(asked, /Probe Interface runs at 44\.1 kHz\. Your loops were recorded at 48 kHz/);
    assert.match(asked, /stay in recovery/);
    assert.deepEqual(await opens(), [...Array(opened).fill(false), false], 'declined: no forced open');
    assert.equal(await page.evaluate(() => JSON.parse(localStorage.getItem('lf.audioDevices')).bufferFrames), Number(was), 'the saved pick went back');

    // Confirmed: the jam goes to the recovery first, then the switch is forced.
    await page.evaluate(() => {
      window.__lfEngineFakeRate = 44100;
    });
    const acceptedAt = Date.now();
    await buffer.selectOption(pick);
    await answerAsk(page, 'Switch');
    await page.waitForFunction(() => window.__lf.native.forced.at(-1) === true, undefined, { timeout: 10000 });
    const flushed = await slot(page, 'latest');
    assert.ok(flushed.savedAt >= acceptedAt, 'the recovery was saved after the confirm, before the switch');
    assert.deepEqual(flushed.stems, before.stems);
    assert.deepEqual((await opens()).slice(opened), [false, false, true], 'declined once, then refused and forced');

    // The new engine at 44.1 kHz starts empty: the recovery keeps the 48 kHz jam.
    await page.evaluate(() => (window.__lf.native.refusal = null));
    await emptyEngine(page, 44100);
    await settle(page);
    assert.deepEqual((await slot(page, 'latest'))?.stems, before.stems, 'the switch kept the jam in recovery');
    await context.close();
  },

  return: (rig) => returnToRate(rig, false),
  'return-kept': (rig) => returnToRate(rig, true),
  'return-refused': (rig) => returnToRate(rig, false, 'quit'),
  'return-kept-refused': (rig) => returnToRate(rig, true, 'autosave'),
  'return-refused-switch': (rig) => returnToRate(rig, false, 'switch'),
  'return-kept-only': (rig) => returnToRate(rig, true, 'clear-other'),
  'return-kept-clear': (rig) => returnToRate(rig, true, 'clear'),

  async 'first-take'({ browser, open }) {
    const { page, context } = await boot(browser, open);
    await emptyEngine(page, 48000);
    await page.evaluate(() => window.__lf.autosave.ready());
    // The pick comes first: a take in flight disables it. While the ask waits, a pedal starts a first take
    // on lane 1: nothing is committed, the snapshot is empty.
    await page.evaluate(() => {
      window.__lf.native.refusal = { device: 'Probe Interface', from: 48000, to: 44100 };
      window.__lf.ui.openSettings();
    });
    const buffer = page.getByRole('combobox', { name: 'Buffer size in frames' });
    const pick = (await buffer.inputValue()) === '256' ? '512' : '256';
    await page.evaluate(() => (window.__lfEngineFakeRate = 44100));
    await buffer.selectOption(pick);
    await page.getByRole('alertdialog', { name: 'Sample rate change', exact: true }).waitFor({ timeout: 5000 });
    await emit(page, { events: [laneEvent(0, lane('Recording', 0))] });
    await page.waitForTimeout(600);
    assert.equal(await slot(page, 'latest'), null, 'a take in flight saves nothing');

    // The device's stop punches the take out and commits it, but its feed frame is withheld: the lane
    // here still reads RECORDING. What the recovery holds is read as the forced open is asked for.
    const take = await page.evaluate(async () => {
      const native = window.__lf.native;
      const { bytes, sigs } = await window.__probe.snapshot(48000, 16, [0]);
      const close = native.close;
      native.close = async () => {
        await close.call(native);
        native.snapshotBytes = bytes;
      };
      const openDevice = native.open;
      native.open = (request, force = false) => {
        if (force) window.__atForcedOpen = window.__probe.slot('latest');
        return openDevice.call(native, request, force);
      };
      return sigs;
    });
    await answerAsk(page, 'Switch');
    await page.waitForFunction(() => window.__lf.native.forced.at(-1) === true, undefined, { timeout: 10000 });
    const atForced = await page.evaluate(() => window.__atForcedOpen);
    console.log('the recovery as the switch was forced:', JSON.stringify(atForced));
    assert.deepEqual([atForced?.rate, atForced?.stems], [48000, take], 'the committed take was saved before the forced open');

    // The new engine at 44.1 kHz starts empty; the recovery keeps the take.
    await page.evaluate(() => (window.__lf.native.refusal = null));
    await emptyEngine(page, 44100);
    await settle(page);
    assert.deepEqual((await slot(page, 'latest'))?.stems, take, 'the switch kept the take in recovery');
    await context.close();
  },

  async failed({ browser, open }) {
    const { page, consumeConsoleErrors, context } = await boot(browser, open);
    await emptyEngine(page, 48000);
    const jam = await commitJam(page, 48000, 17);
    const before = await saved(page, jam, 'the jam');
    await page.evaluate(() => window.__lf.ui.openSettings());
    const buffer = page.getByRole('combobox', { name: 'Buffer size in frames' });
    const running = Number(await buffer.inputValue());
    // The picks name a device at 44.1 kHz for any other buffer: the engine refuses it while it holds the
    // loops (never the device that runs), and the recovery cannot save.
    await page.evaluate((keep) => {
      const native = window.__lf.native;
      const openDevice = native.open;
      native.open = (request, force = false) => {
        const rate = request.buffer === keep ? 48000 : 44100;
        window.__lfEngineFakeRate = rate;
        native.refusal = rate === 48000 ? null : { device: 'Probe Interface', from: 48000, to: rate };
        return openDevice.call(native, request, force);
      };
    }, running);
    const saves = await watchJamSaves(page);
    saves.fault = () => 'quota';
    const others = ['256', '512', '1024'].filter((v) => v !== String(running));
    /** What the fake runs, and what the store shows. */
    const device = () =>
      page.evaluate(async () => {
        const { engineDevice } = await import('/src/ui/state/engine-store.ts');
        const shown = engineDevice();
        const runs = await window.__lf.native.status();
        return { runs: runs && [runs.sampleRate, runs.block], shown: shown && [shown.sampleRate, shown.block] };
      });

    for (const pick of others) {
      const opens = await page.evaluate(() => window.__lf.native.opened.length);
      await buffer.selectOption(pick);
      await answerAsk(page, 'Switch');
      // Refused, then the reopen after the failed save.
      await page.waitForFunction((n) => window.__lf.native.opened.length >= n + 2, opens, { timeout: 10000 }).catch(() => null);
      await page.waitForTimeout(300);
      const last = await page.evaluate(() => ({ request: window.__lf.native.opened.at(-1), forced: window.__lf.native.forced.at(-1) }));
      const now = await device();
      console.log(`switch to ${pick}: reopened ${JSON.stringify(last)}, device ${JSON.stringify(now)}`);
      assert.deepEqual([last.request?.buffer, last.forced], [running, false], `switch to ${pick}: the device that ran reopens`);
      assert.deepEqual(now, { runs: [48000, running], shown: [48000, running] }, `switch to ${pick}: it runs, and the store shows it`);
      assert.equal(await page.evaluate(() => JSON.parse(localStorage.getItem('lf.audioDevices')).bufferFrames), running, 'its picks are back');
    }
    assert.deepEqual(await slot(page, 'latest'), before, 'the jam stays in recovery');
    const failures = consumeConsoleErrors('the recovery save before a rate change failed');
    console.log('failed saves logged', failures.length);
    assert.equal(failures.length, others.length, 'each failed save reaches the release log');
    assert.equal(saves.at.length, others.length, 'each was refused at its write');
    await context.close();
  },

  async held({ browser, open }) {
    const first = await boot(browser, open);
    await emptyEngine(first.page, 48000);
    await saved(first.page, await commitJam(first.page, 48000, 20), 'the jam');
    await first.page.evaluate(() => localStorage.setItem('probe.holdLoad', '1'));
    await first.page.close();

    // The next launch's restore reaches the engine and waits there; the player's take commits meanwhile.
    const { page, context } = await boot(browser, open, first.context);
    await page.waitForFunction(() => window.__lf.native.loadedSessions.length === 1, undefined, { timeout: 15000 });
    await emptyEngine(page, 48000);
    const take = await commitJam(page, 48000, 21);
    await page.evaluate(() => window.__releaseLoad());
    await page.evaluate(() => window.__lf.autosave.ready());
    const latest = await saved(page, take, 'the take committed while the restore waited');
    console.log('after the held restore', JSON.stringify(latest));
    await context.close();
  },

  async unchanged({ browser, open }) {
    const first = await boot(browser, open);
    await emptyEngine(first.page, 48000);
    const jam = await commitJam(first.page, 48000, 22);
    const before = await saved(first.page, jam, 'the jam');

    // The launch's restore answers before the feed shows the loops: the jam on the feed is the archive's.
    const second = await relaunch(browser, open, first, 48000);
    assert.equal(await second.page.evaluate(() => window.__lf.native.loadedSessions.length), 1, 'the jam was restored');
    await emptyEngine(second.page, 48000);
    await second.page.evaluate(() => (window.__lf.native.snapshots.length = 0));
    await commitJam(second.page, 48000, 22);
    // The quiet window's save, not a flush: that is a close's, and saves whatever it finds.
    await second.page.waitForFunction(() => window.__lf.native.snapshots.length >= 1, undefined, { timeout: 10000 });
    // That save's compare and any rewrite run on autosave's queue, so a restore queued behind them
    // answers when they have ended; it restores nothing into a looper that holds a loop.
    assert.equal(await second.page.evaluate(() => window.__lf.autosave.restoreLatest()), false, 'the queued restore loads nothing');
    const after = await slot(second.page, 'latest');
    console.log('after a restored launch', JSON.stringify(after));
    assert.deepEqual(after, before, 'a jam equal to the restored one does not rewrite the archive');

    // That check is spent: the next change saves as any other.
    const next = await commitJam(second.page, 48000, 23);
    await saved(second.page, next, 'the next take');
    await second.context.close();
  },
};

await probe(async (p) => {
  const names = only ? only.split(',') : Object.keys(cases);
  for (const name of names) {
    assert.ok(cases[name], `no case ${name}`);
    console.log(`── ${name}`);
    await cases[name](p);
  }
});
