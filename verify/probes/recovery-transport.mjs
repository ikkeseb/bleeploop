/**
 * What happens to the jam while a recovery save runs (`src/session/autosave.ts`), on the web engine fake
 * (`src/platform/host.web.ts`), whose snapshot answers what it held when it was asked and is held back
 * meanwhile. The recovery reads the jam's change counter (`SessionSource.changes`) before it asks.
 *
 * - The snapshot pins lane 1 STOPPED and the player starts it again before the save is done, the feed
 *   telling both in one frame: the first save holds it STOPPED, and a second follows, holding it PLAYING.
 * - A loop committed on lane 2 while that second save runs is in a third.
 * - Then nothing more is saved.
 *
 * Counts every save of the jam as the session worker writes it (`verify/harness/jam-saves.ts`). Cannot see
 * the native engine or its snapshot over Tauri IPC.
 * Run: pnpm probe recovery-transport
 */
import assert from 'node:assert/strict';
import { watchJamSaves } from '../harness/jam-saves.ts';
import { probe } from '../harness/probe.ts';

const RATE = 48000;
const MASTER = 2 * RATE; // one bar at 120 BPM

const lane = (state) => ({
  state,
  length: state === 'Empty' ? 0 : MASTER,
  armed: false,
  autoArmed: false,
  canUndo: false,
  canReverse: false,
  reversed: false,
  stopAt: null,
  fading: false,
  retakePass: 0,
});
const laneEvent = (i, info) => ({ Lane: { frame: 0, lane: i, info } });

await probe(async ({ open }) => {
  const { page } = await open({ init: (p) => p.addInitScript(() => void (window.__lfEngineFake = true)) });
  const saves = await watchJamSaves(page);
  await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 10000 });
  await page.evaluate(() => window.__lf.autosave.ready());
  let seq = 0;
  const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
  /** The snapshot the engine answers: a loop per lane, each in its of `states`. */
  const snapshot = (states) =>
    page.evaluate(
      async ([states, master]) => {
        const { encodeSessionBytes } = await import('/src/platform/engine-wire.ts');
        const pcm = Float32Array.from({ length: master }, (_, i) => 0.2 * Math.sin((2 * Math.PI * 330 * i) / 48000));
        window.__lf.native.snapshotBytes = encodeSessionBytes(
          { rate: 48000, masterLengthFrames: master, bpm: 120, tracks: states.map((state, index) => ({ index, frames: master, reversed: false, state })) },
          states.map(() => pcm),
        ).buffer;
      },
      [states, MASTER],
    );
  /** Hold the answer of every snapshot asked for from now on. */
  const hold = () => page.evaluate(() => void (window.__lf.native.snapshotHold = new Promise((resolve) => (window.__releaseSnapshot = resolve))));
  /** Wait until the engine was asked for its `n`th snapshot. */
  const asked = (n) => page.waitForFunction((n) => window.__lf.native.snapshots.length >= n, n, { timeout: 8000 });
  const release = () => page.evaluate(() => { window.__lf.native.snapshotHold = null; window.__releaseSnapshot(); });
  /** The state of each lane in the recovery's latest slot. */
  const savedStates = () =>
    page.evaluate(async () => {
      const db = await new Promise((resolve, reject) => {
        const r = indexedDB.open('bleeploop');
        r.onsuccess = () => resolve(r.result);
        r.onerror = () => reject(r.error);
      });
      const record = await new Promise((resolve, reject) => {
        const r = db.transaction('recovery', 'readonly').objectStore('recovery').get('latest');
        r.onsuccess = () => resolve(r.result);
        r.onerror = () => reject(r.error);
      });
      db.close();
      const { parseZip } = await import('/src/session/unzip.ts');
      const entries = parseZip(new Uint8Array(record.bytes));
      return JSON.parse(new TextDecoder().decode(entries.find((e) => e.name.endsWith('-session.json')).data)).tracks.map((t) => t.state);
    });
  const waitSaves = async (n, ms) => {
    for (const t0 = Date.now(); saves.at.length < n; await page.waitForTimeout(200)) if (Date.now() - t0 > ms) return false;
    return true;
  };

  await emit({
    reset: true,
    settings: [],
    events: [{ Transport: { frame: 0, master: 0, bpm: 120, locked: false } }, ...[0, 1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty'))), { Selected: { frame: 0, lane: 0 } }],
    anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
  });
  // Lane 1 commits and is stopped; the save asks for a snapshot, which pins that.
  await snapshot(['Stopped']);
  await hold();
  await emit({ events: [{ Transport: { frame: 0, master: MASTER, bpm: 120, locked: true } }, laneEvent(0, lane('Playing'))] });
  await asked(1);
  await emit({ events: [laneEvent(0, lane('Stopped')), laneEvent(0, lane('Playing'))] });
  await snapshot(['Playing']);
  await release();
  assert.ok(await waitSaves(1, 8000), 'the committed loop is saved');
  const first = await savedStates();
  // The second save asks; lane 2's take commits before it is done.
  await hold();
  await asked(2);
  await emit({ events: [laneEvent(1, lane('Recording'))] });
  await emit({ events: [laneEvent(1, lane('Playing'))] });
  await snapshot(['Playing', 'Playing']);
  await release();
  assert.ok(await waitSaves(2, 6000), 'a jam whose save pinned another transport state does not count as saved: a second save follows');
  const second = await savedStates();
  assert.ok(await waitSaves(3, 6000), 'a loop committed while a save ran is saved after it');
  const third = await savedStates();
  await page.waitForTimeout(3500);
  console.log(JSON.stringify({ saves: saves.at.length, first, second, third }));
  assert.deepEqual(first, ['STOPPED'], 'the first save holds the state its snapshot pinned');
  assert.deepEqual(second, ['PLAYING'], 'the second holds the lane playing');
  assert.deepEqual(third, ['PLAYING', 'PLAYING'], 'the third holds the new loop too');
  assert.equal(saves.at.length, 3, 'and then nothing more is saved');
});
