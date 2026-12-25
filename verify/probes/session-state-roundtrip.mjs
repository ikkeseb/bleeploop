/**
 * A lane's playback state round-trips through local recovery, on the web engine fake
 * (`src/platform/host.web.ts`, the `engine-seam` pattern: the probe scripts the feed and the snapshot
 * the engine would answer through `__lf.native`), with the real autosave, recovery archive and import
 * executing (`src/session/autosave.ts`, `import.ts`):
 *
 * - two failed IndexedDB transactions of the first autosave retry with no further edits, with spaced
 *   writes and one failure notice;
 * - a state-only change (a PLAYING lane the engine reports STOPPED, no PCM or mix edit) advances the
 *   recovery on the next normal autosave (no forced flush), where an unchanged jam saves nothing more;
 * - a third take retries after a failure even while the first lane’s volume keeps moving;
 * - on a full disk each newly committed layer that fails to save is told once, with the words to free some
 *   space; a fader moved meanwhile tells nothing; the first save that works again is one note;
 * - a reloaded page (a fresh engine) loads that jam back with all three lanes STOPPED, the lane that played
 *   when it was first saved included, in its meter and bars (the jam is three bars of 3/4, which 4/4
 *   would call 2.25 bars: a recovery that counted 4/4 bars would not save at all). The session worker read it
 *   once, asked before the device opened; a jam deleted after such a read does not come back.
 *
 * Cannot see the native engine (what a load or PLAY ALL does to the lanes: lf-engine `tests/session.rs`
 * and `tests/fade.rs`), Tauri IPC or the rig: the fake answers no command by itself.
 * Run: pnpm probe session-state-roundtrip
 */
import assert from 'node:assert/strict';
import { watchJamSaves } from '../harness/jam-saves.ts';
import { probe } from '../harness/probe.ts';

const RATE = 48000;
const THREE = { num: 3, den: 4, beats: 3 };
const FRAMES = 3 * Math.round(RATE * 0.6); // three bars of 3/4 at 300 BPM

const lane = (state) => ({
  state,
  length: state === 'Empty' ? 0 : FRAMES,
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

await probe(async ({ browser, open }) => {
  const context = await browser.newContext();
  const init = (p) => p.addInitScript(() => void (window.__lfEngineFake = true));
  const { page, consumeConsoleErrors } = await open({ context, init });
  await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 10000 });
  await page.evaluate(async () => {
    await window.__lf.autosave.ready();
    await window.__lf.autosave.clearSaved();
  });
  let seq = 0;
  const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
  /** What the engine holds: the feed's lane states and the snapshot it answers (the PCM never changes). */
  const engineHolds = async (states) => {
    await page.evaluate(async ([states, frames]) => {
      const { encodeSessionBytes } = await import('/src/platform/engine-wire.ts');
      window.__lf.native.snapshotBytes = encodeSessionBytes(
        { rate: 48000, masterLengthFrames: frames, bpm: 300, meter: { num: 3, den: 4, beats: 3 },
          tracks: states.map((state, index) => ({ index, frames, reversed: false, state })) },
        states.map((_, index) => new Float32Array(frames).fill((index + 1) * 0.1)),
      ).buffer;
    }, [states, FRAMES]);
    await emit({ events: [{ Transport: { frame: 0, master: FRAMES, bpm: 300, meter: THREE, locked: true } }, ...states.map((s, i) => laneEvent(i, lane(s)))] });
  };
  await emit({
    reset: true,
    settings: [],
    events: [{ Transport: { frame: 0, master: 0, bpm: 300, locked: false } }, ...[0, 1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty'))), { Selected: { frame: 0, lane: 0 } }],
    anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
  });

  // Two lanes, loaded as an import loads them: lane 1 PLAYING, lane 2 STOPPED.
  await page.evaluate(async (frames) => {
    const { session } = await import('/src/ui/state/audio.ts');
    const { defaultFxStates } = await import('/src/ui/state/fx-metadata.ts');
    const { TIME_SIGNATURES } = await import('/src/platform/engine-wire.ts');
    const meter = TIME_SIGNATURES.find((m) => m.num === 3 && m.den === 4);
    await session.loadSession({ bpm: 300, meter, bars: 3, masterLengthFrames: frames, tracks: [0, 1].map((index) => ({
      index, pcm: [new Float32Array(frames).fill((index + 1) * 0.1)], volume: 1, muted: false, reversed: false,
      state: index === 0 ? 'PLAYING' : 'STOPPED', fx: defaultFxStates() })) });
  }, FRAMES);
  // Fail the first two writes at the storage boundary, after the real snapshot and encode.
  await page.evaluate(async () => {
    const { setAutoDismissMsForProbe } = await import('/src/notify.ts');
    setAutoDismissMsForProbe(15_000);
  });
  const saves = await watchJamSaves(page);
  saves.fault = (n) => (n <= 2 || n === 5 ? 'abort' : '');
  const savesPast = async (n, ms) => {
    for (const t0 = Date.now(); saves.at.length <= n; await page.waitForTimeout(50)) assert.ok(Date.now() - t0 < ms, `no save ${n + 1} within ${ms} ms`);
  };
  await engineHolds(['Playing', 'Stopped']);
  const savedAt = () => page.evaluate(() => new Promise((resolve, reject) => {
    const request = indexedDB.open('bleeploop', 1);
    request.onerror = () => reject(request.error);
    request.onsuccess = () => {
      const db = request.result;
      const tx = db.transaction('recovery', 'readonly');
      const get = tx.objectStore('recovery').get('latest');
      tx.oncomplete = () => { db.close(); resolve(get.result?.savedAt ?? 0); };
      tx.onabort = () => { db.close(); reject(tx.error); };
    };
  }));
  // Keep the jam untouched through both failures and let the normal poll save it.
  let firstSavedAt = 0;
  for (const t0 = Date.now(); firstSavedAt === 0 && Date.now() - t0 < 15_000; await page.waitForTimeout(100)) firstSavedAt = await savedAt();
  const writes = saves.at.slice();
  const notices = await page.evaluate(() => window.__lf.notify.toasts()
    .filter((t) => t.message === 'Could not save the loops for recovery. Export them to keep them.')
    .map((t) => t.count));
  console.log(JSON.stringify({ firstSavedAt, writes, notices }));
  assert.ok(firstSavedAt > 0, 'normal autosave retries an unchanged jam after storage failures');
  assert.equal(writes.length, 3, 'two failed writes and one successful retry');
  assert.ok(writes[1] - writes[0] >= 1500 && writes[2] - writes[1] >= 3500, 'retry delays grow between failures');
  assert.deepEqual(notices, [1], 'one notification for consecutive failures');
  assert.equal(consumeConsoleErrors('[autosave] Jam autosave failed').length, 1, 'the failure streak is logged once');
  await page.waitForTimeout(3500);
  assert.equal(await savedAt(), firstSavedAt, 'with nothing changed, no further save');

  // State is the only change. Normal autosave (not flush) must observe it.
  await engineHolds(['Stopped', 'Stopped']);
  const deadline = Date.now() + 7000;
  let stoppedSavedAt = firstSavedAt;
  while (stoppedSavedAt <= firstSavedAt && Date.now() < deadline) {
    await page.waitForTimeout(100);
    stoppedSavedAt = await savedAt();
  }
  const states = await page.evaluate(() => [window.__lf.looper.stateOf(0), window.__lf.looper.stateOf(1)]);
  console.log(JSON.stringify({ states, firstSavedAt, stoppedSavedAt }));
  assert.equal(stoppedSavedAt > firstSavedAt, true, 'a state-only change advances the next normal autosave');

  // The fifth write (a new take after the state-only save) fails. Keep moving a fader
  // faster than the quiet window until the retry commits, without forcing a flush.
  assert.equal(saves.at.length, 4);
  await engineHolds(['Stopped', 'Stopped', 'Stopped']);
  await savesPast(4, 5000);
  let takeSavedAt = stoppedSavedAt;
  const volumes = new Set();
  for (let i = 0; i < 40 && takeSavedAt === stoppedSavedAt; i++) {
    await page.evaluate((v) => window.__lf.looper.setVolume(0, v), 1 - (i + 1) / 50);
    await page.waitForTimeout(200);
    volumes.add(await page.evaluate(() => window.__lf.looper.trackVolume(0)));
    takeSavedAt = await savedAt();
  }
  const attempts = saves.at.slice(4);
  console.log(JSON.stringify({ takeSavedAt, attempts, distinctVolumes: volumes.size }));
  assert.ok(volumes.size >= 3, 'the mix moved during backoff');
  assert.ok(takeSavedAt > stoppedSavedAt, 'the take retries despite continuous mix edits');
  assert.equal(attempts.length, 2);
  assert.ok(attempts[1] - attempts[0] >= 1500, 'mix edits respect retry backoff');
  assert.equal(consumeConsoleErrors('[autosave] Jam autosave failed').length, 1);

  // A full disk: two layers commit, each refused; then only a fader moves, through at least one more retry.
  const layer = async () => {
    await emit({ events: [laneEvent(0, lane('Overdubbing'))] });
    await engineHolds(['Stopped', 'Stopped', 'Stopped']);
  };
  const told = () => page.evaluate(() => {
    const toasts = window.__lf.notify.toasts();
    const count = (words) => toasts.filter((t) => t.message.includes(words)).reduce((n, t) => n + t.count, 0);
    return { full: count('Free some space'), again: count('saved again') };
  });
  await page.evaluate(() => {
    for (const t of window.__lf.notify.toasts()) window.__lf.notify.dismissToast(t.id);
  });
  saves.fault = () => 'quota';
  const heard = [];
  for (const change of [layer, layer, () => page.evaluate(() => window.__lf.looper.setVolume(0, 0.33))]) {
    const before = saves.at.length;
    await change();
    await savesPast(before, 10_000);
    await page.waitForTimeout(200);
    heard.push(await told());
  }
  saves.fault = () => '';
  const fullSince = await savedAt();
  for (const t0 = Date.now(); (await savedAt()) === fullSince && Date.now() - t0 < 15_000;) await page.waitForTimeout(100);
  await page.waitForTimeout(700); // more than a poll
  heard.push(await told());
  console.log('full disk', JSON.stringify(heard));
  assert.deepEqual(heard.slice(0, 3).map((h) => h.full), [1, 2, 2], 'told once per new layer, never for a fader');
  assert.deepEqual(heard.map((h) => h.again), [0, 0, 0, 1], 'one note once saving works again');
  consumeConsoleErrors('[autosave] Jam autosave failed');

  // A fresh engine: the reloaded page restores the jam into it. The first ask for the latest jam notes how many devices had opened.
  await page.addInitScript(() => {
    window.__reads = 0;
    const get = IDBObjectStore.prototype.get;
    IDBObjectStore.prototype.get = function (key) {
      if (key === 'latest') window.__askedAt ??= window.__lf?.native.opened.length ?? 0;
      return get.call(this, key);
    };
    window.Worker = class extends window.Worker {
      postMessage(message, transfer) {
        if (message?.job === 'read') {
          window.__reads++;
          this.addEventListener('message', ({ data }) => window.__readAhead?.('read' in data));
        }
        super.postMessage(message, transfer);
      }
    };
  });
  await page.reload();
  await page.waitForFunction(() => '__lf' in window && window.__lf.native.loadedSessions.length === 1, undefined, { timeout: 15000 });
  const restored = await page.evaluate(async () => {
    const { splitSessionBytes } = await import('/src/platform/engine-wire.ts');
    return splitSessionBytes(window.__lf.native.loadedSessions[0].slice().buffer).header;
  });
  console.log('restored', JSON.stringify(restored));
  assert.deepEqual(restored.tracks.map((t) => [t.index, t.state]), [[0, 'Stopped'], [1, 'Stopped'], [2, 'Stopped']], 'the jam comes back with all three lanes STOPPED');
  assert.deepEqual([restored.meter, restored.bars], [THREE, 3], 'the jam comes back in its meter: three bars of 3/4');
  assert.deepEqual(await page.evaluate(() => [window.__askedAt, window.__reads]), [0, 1], 'one read, asked before the device opened, was the one restored');

  // A second copy of the recovery, as another boot: the jam goes after it was read ahead.
  const loads = await page.evaluate(async () => {
    const { session } = await import('/src/ui/state/audio.ts');
    const count = async (copy, between = async () => {}) => {
      const { autosave } = await import(`/src/session/autosave.ts?${copy}`);
      let loaded = 0;
      const read = new Promise((done) => { window.__readAhead = done; });
      autosave.readAhead();
      if (!(await read)) throw new Error('the jam was not read ahead');
      await between(autosave);
      autosave.start({ ...session, loadSession: async () => void loaded++ })();
      await autosave.ready();
      return loaded;
    };
    return [await count('kept'), await count('cleared', (autosave) => autosave.clearSaved())];
  });
  assert.deepEqual(loads, [1, 0], 'a jam read ahead is restored, and one deleted since is not');
  await context.close();
});
