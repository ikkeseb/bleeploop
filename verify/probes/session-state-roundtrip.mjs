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
 *   would call 2.25 bars: a recovery that counted 4/4 bars would not save at all).
 *
 * Cannot see the native engine (what a load or PLAY ALL does to the lanes: lf-engine `tests/session.rs`
 * and `tests/fade.rs`), Tauri IPC or the rig: the fake answers no command by itself.
 * Run: pnpm probe session-state-roundtrip
 */
import assert from 'node:assert/strict';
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
    const writes = window.__recoveryWrites = [];
    const put = IDBObjectStore.prototype.put;
    IDBObjectStore.prototype.put = function (record, ...keys) {
      if (window.__diskFull && this.name === 'recovery') {
        window.__refusedWrites = (window.__refusedWrites ?? 0) + 1;
        throw new DOMException('Injected storage quota failure', 'QuotaExceededError');
      }
      const request = put.call(this, record, ...keys);
      if (this.name === 'recovery' && this.transaction.db.name === 'bleeploop' && record?.key === 'latest') {
        if (writes.push(performance.now()) <= 2 || writes.length === 5) {
          request.addEventListener('success', () => this.transaction.abort(), { once: true });
        }
      }
      return request;
    };
  });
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
  const { writes, notices } = await page.evaluate(() => ({
    writes: window.__recoveryWrites,
    notices: window.__lf.notify.toasts()
      .filter((t) => t.message === 'Could not save the loops for recovery. Export them to keep them.')
      .map((t) => t.count),
  }));
  console.log(JSON.stringify({ firstSavedAt, writes, notices }));
  assert.ok(firstSavedAt > 0, 'normal autosave retries an unchanged jam after storage failures');
  assert.equal(writes.length, 3, 'two failed writes and one successful retry');
  assert.ok(writes[1] - writes[0] >= 1500 && writes[2] - writes[1] >= 3500, 'retry delays grow between failures');
  assert.deepEqual(notices, [1], 'one notification for consecutive failures');
  assert.equal(consumeConsoleErrors('[autosave] Jam autosave failed').length, 1, 'the failure streak is logged once');
  await page.waitForTimeout(3500);
  assert.equal(await savedAt(), firstSavedAt, 'with nothing changed, no further save');

  // State is the only change. Normal autosave (not flush) must observe it through the fingerprint.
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
  assert.equal(await page.evaluate(() => window.__recoveryWrites.length), 4);
  await engineHolds(['Stopped', 'Stopped', 'Stopped']);
  await page.waitForFunction(() => window.__recoveryWrites.length === 5, undefined, { timeout: 5000 });
  let takeSavedAt = stoppedSavedAt;
  const volumes = new Set();
  for (let i = 0; i < 40 && takeSavedAt === stoppedSavedAt; i++) {
    await page.evaluate((v) => window.__lf.looper.setVolume(0, v), 1 - (i + 1) / 50);
    await page.waitForTimeout(200);
    volumes.add(await page.evaluate(() => window.__lf.looper.trackVolume(0)));
    takeSavedAt = await savedAt();
  }
  const attempts = await page.evaluate(() => window.__recoveryWrites.slice(4));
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
  const refused = () => page.evaluate(() => window.__refusedWrites ?? 0);
  const refusedPast = (n) => page.waitForFunction((n) => (window.__refusedWrites ?? 0) > n, n, { timeout: 10_000 });
  const told = () => page.evaluate(() => {
    const toasts = window.__lf.notify.toasts();
    const count = (words) => toasts.filter((t) => t.message.includes(words)).reduce((n, t) => n + t.count, 0);
    return { full: count('Free some space'), again: count('saved again') };
  });
  await page.evaluate(() => {
    for (const t of window.__lf.notify.toasts()) window.__lf.notify.dismissToast(t.id);
    window.__diskFull = true;
  });
  const heard = [];
  for (const change of [layer, layer, () => page.evaluate(() => window.__lf.looper.setVolume(0, 0.33))]) {
    const before = await refused();
    await change();
    await refusedPast(before);
    await page.waitForTimeout(200);
    heard.push(await told());
  }
  await page.evaluate(() => void (window.__diskFull = false));
  const fullSince = await savedAt();
  for (const t0 = Date.now(); (await savedAt()) === fullSince && Date.now() - t0 < 15_000;) await page.waitForTimeout(100);
  await page.waitForTimeout(700); // more than a poll
  heard.push(await told());
  console.log('full disk', JSON.stringify(heard));
  assert.deepEqual(heard.slice(0, 3).map((h) => h.full), [1, 2, 2], 'told once per new layer, never for a fader');
  assert.deepEqual(heard.map((h) => h.again), [0, 0, 0, 1], 'one note once saving works again');
  consumeConsoleErrors('[autosave] Jam autosave failed');

  // A fresh engine: the reloaded page restores the jam into it.
  await page.reload();
  await page.waitForFunction(() => '__lf' in window && window.__lf.native.loadedSessions.length === 1, undefined, { timeout: 15000 });
  const restored = await page.evaluate(async () => {
    const { splitSessionBytes } = await import('/src/platform/engine-wire.ts');
    return splitSessionBytes(window.__lf.native.loadedSessions[0].slice().buffer).header;
  });
  console.log('restored', JSON.stringify(restored));
  assert.deepEqual(restored.tracks.map((t) => [t.index, t.state]), [[0, 'Stopped'], [1, 'Stopped'], [2, 'Stopped']], 'the jam comes back with all three lanes STOPPED');
  assert.deepEqual([restored.meter, restored.bars], [THREE, 3], 'the jam comes back in its meter: three bars of 3/4');
  await context.close();
});
