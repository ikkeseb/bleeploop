/**
 * Engine mode's session paths on the web engine fake (`src/platform/host.web.ts`): export, local
 * recovery and import go through `engineSession` (`src/ui/state/engine-store.ts`), which reads the
 * engine's snapshot bytes and loads sessions as bytes; Share output's saved pick is sent at boot and
 * forgotten on `ShareLost`. The probe scripts the lanes on the feed and the snapshot the engine would
 * answer, then drives the real UI:
 *
 * Each lane's two sides differ in the snapshot (lane 1 `[x, -x]`, which a mean would save as silence;
 * lane 2 two unalike signals), and every path keeps them: format v3 (`docs/unit-contract.md` §8).
 *
 * - export: the Export button's download holds both stems exactly as the snapshot's PCM (play order), each
 *   a two-channel WAV of the lane's sides, session.json format v3, the
 *   store's mix (DUB FEEDBACK included, set in the lane's FX drawer; the pan, set on the lane's pan control,
 *   and a centred lane's 0), the lane states, and the master the
 *   snapshot carries (`master.kind` 'wet-engine'; here the fake's stand-in, a dry sum under the mix the
 *   UI sent, NOT the engine's sound: this proves the plumbing, never the master's sound); no
 *   AudioContext is built;
 * - recovery: autosave saves the jam without asking for the master, and a reloaded page (a fresh engine)
 *   loads it back into the engine, two channels a track bit for bit, and sends the loaded lanes' mix, DUB
 *   FEEDBACK and pan included;
 * - import: the exported zip goes to the engine as one session (header, both sides' PCM, orientation), and the store
 *   sends the loaded lanes' mix; the same zip with its session.json written before pan (no `pan`) loads
 *   every lane centred; while that load is held, IMPORT reads busy and a second pick starts no load;
 * - Share output: the saved pick reaches the engine at boot, and ShareLost clears it with a toast.
 *
 * Cannot see the native engine, the Rust side of the bytes or Tauri's raw IPC: the fake records them.
 * Run: pnpm probe engine-session
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { probe } from '../harness/probe.ts';
import { parseZip } from '../../src/session/unzip.ts';
import { decodeWav, panGains } from '../../src/session/wav.ts';
import { makeZip } from '../../src/session/zip.ts';

const RATE = 48000;
const MASTER = 2 * RATE + 280; // a free KEEP whose one bar rounds to 120 BPM

const lane = (state, extra = {}) => ({
  state,
  length: state === 'Empty' ? 0 : MASTER,
  armed: false,
  autoArmed: false,
  canUndo: false,
  canReverse: state === 'Playing' || state === 'Stopped',
  reversed: false,
  stopAt: null,
  fading: false,
  retakePass: 0,
  ...extra,
});
const laneEvent = (i, info) => ({ Lane: { frame: 0, lane: i, info } });

/** `got` holds `want`'s blocks sample for sample (`Object.is`: a -0 a codec lost shows), named at the
 * first difference: a whole-array diff of this size would not print. */
function sameBlocks(got, want, what) {
  assert.equal(got.length, want.length, `${what}: ${got.length} blocks, expected ${want.length}`);
  for (const [k, block] of want.entries()) {
    assert.equal(got[k].length, block.length, `${what}: block ${k} is ${got[k].length} samples, expected ${block.length}`);
    const at = block.findIndex((x, f) => !Object.is(got[k][f], x));
    const show = (x) => (Object.is(x, -0) ? '-0' : String(x));
    assert.equal(at, -1, `${what}: block ${k} differs first at frame ${at} (${show(got[k][at])} vs ${show(block[at])})`);
  }
}

await probe(async ({ browser, open }) => {
  const context = await browser.newContext({ viewport: { width: 1600, height: 900 }, acceptDownloads: true });
  const init = (p) =>
    p.addInitScript(() => {
      window.__lfEngineFake = true;
      window.__audioContexts = 0;
      const Native = window.AudioContext;
      window.AudioContext = class extends Native {
        constructor(...args) {
          super(...args);
          window.__audioContexts++;
        }
      };
      if (!sessionStorage.getItem('probe.seeded')) {
        sessionStorage.setItem('probe.seeded', '1');
        localStorage.setItem('lf.audioDevices', JSON.stringify({ shareDeviceId: 'probe-endpoint' }));
      }
    });
  const { page, consumeConsoleErrors } = await open({ context, init });
  let seq = 0;
  const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
  await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });

  // ── Share output: the saved pick reaches the engine once the device runs ─────────────────────────
  await page.waitForFunction(() => window.__lf.native.shares.length === 1, undefined, { timeout: 5000 });
  assert.deepEqual(await page.evaluate(() => window.__lf.native.shares), ['probe-endpoint']);

  // ── Two committed lanes on the feed, and the snapshot the engine would answer ────────────────────
  await emit({
    reset: true,
    events: [
      { Transport: { frame: 0, master: MASTER, bpm: 120, locked: true } },
      laneEvent(0, lane('Playing')),
      laneEvent(1, lane('Stopped', { reversed: true })),
      ...[2, 3, 4].map((i) => laneEvent(i, lane('Empty'))),
      { Selected: { frame: 0, lane: 0 } },
    ],
    anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
  });
  const pcm = await page.evaluate(async (master) => {
    const { encodeSessionBytes } = await import('/src/platform/engine-wire.ts');
    const a = Float32Array.from({ length: master }, (_, i) => 0.5 * Math.sin((2 * Math.PI * 440 * i) / 48000));
    const b = Float32Array.from({ length: master }, (_, i) => (i % 4800 < 100 ? 0.8 : 0) * (1 - i / master));
    // Lane 1 `[x, -x]`; lane 2's right a quiet saw of its own.
    const sides = [a, a.map((x) => -x), b, Float32Array.from({ length: master }, (_, i) => 0.3 * ((i % 331) / 331) - 0.15)];
    window.__lf.native.snapshotBytes = encodeSessionBytes(
      {
        rate: 48000,
        masterLengthFrames: master,
        bpm: 120,
        tracks: [
          { index: 0, frames: master, channels: 2, reversed: false, state: 'Playing' },
          { index: 1, frames: master, channels: 2, reversed: true, state: 'Stopped' },
        ],
      },
      sides,
    ).buffer;
    return sides.map((side) => Array.from(side));
  }, MASTER);
  /** Each lane's sides, `[left, right]`. */
  const lanes = [pcm.slice(0, 2), pcm.slice(2, 4)];
  await page.getByRole('slider', { name: 'Track 1 volume' }).fill('80');
  await page.getByRole('button', { name: 'Track 1 FX', exact: true }).click();
  await page.getByRole('slider', { name: 'Track 1 dub feedback', exact: true }).fill('40');
  await page.getByRole('button', { name: 'Close FX panel' }).click();
  await page.getByRole('slider', { name: 'Track 1 pan', exact: true }).fill('-30');
  await page.waitForFunction(() => window.__lf.looper.trackPan(0) === -0.3, undefined, { timeout: 5000 });

  // ── Export: the button's download ─────────────────────────────────────────────────────────────────
  const downloading = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Export loops as a zip of WAV files' }).click();
  const download = await downloading;
  assert.equal(await download.failure(), null);
  const zip = readFileSync(await download.path());
  const entries = parseZip(new Uint8Array(zip.buffer, zip.byteOffset, zip.length));
  const session = JSON.parse(new TextDecoder().decode(entries.find((e) => e.name.endsWith('-session.json')).data));
  console.log('export', download.suggestedFilename(), entries.map((e) => e.name).join(', '));
  console.log('session', JSON.stringify(session, (key, value) => (key === 'fx' ? undefined : value)));
  assert.equal(session.sampleRate, RATE);
  assert.equal(session.masterLengthFrames, MASTER);
  assert.equal(session.bpm, 120);
  assert.equal(session.bars, 1);
  assert.deepEqual(
    session.tracks.map((t) => [t.track, t.volume, t.muted, t.reversed, t.state, t.dubFeedback, t.pan]),
    [
      [1, 0.8, false, false, 'PLAYING', 0.4, -0.3],
      [2, 1, false, true, 'STOPPED', 1, 0],
    ],
  );
  assert.equal(session.formatVersion, 3, 'format v3: stereo stems');
  assert.deepEqual(session.meter, { num: 4, den: 4, beats: 4 }, 'v3 names its meter, 4/4 too');
  for (const [k, t] of session.tracks.entries()) {
    assert.equal(t.channels, 2, `track ${t.track} says two channels`);
    const stem = decodeWav(entries.find((e) => e.name === t.file).data).channels;
    assert.equal(stem.length, 2, `stem ${t.track} is a two-channel WAV`);
    sameBlocks(stem.map((c) => Array.from(c)), lanes[k], `stem ${t.track}'s sides are the snapshot's, bit for bit`);
  }
  assert.equal(session.master.kind, 'wet-engine', "the snapshot's master");
  const master = decodeWav(entries.find((e) => e.name === session.master.file).data);
  assert.equal(master.channels.length, 2);
  // The fake's stand-in is lane 1 at volume 0.8 panned -0.3 (the pan law's gain per side) + lane 2 on each
  // side (the mix the UI sent): the PCM16 WAV holds it as sent, clipped at full scale.
  const pan = panGains(-0.3);
  for (const [c, channel] of master.channels.entries()) {
    const standIn = lanes[0][c].map((a, i) => Math.max(-1, Math.min(1, 0.8 * pan[c] * a + lanes[1][c][i])));
    assert.equal(channel.length, MASTER);
    const off = channel.reduce((m, x, i) => Math.max(m, Math.abs(x - standIn[i])), 0);
    assert.ok(off < 1e-4, `the master WAV's side ${c} is the snapshot's master (off by ${off})`);
  }

  // ── Recovery: autosave keeps the jam; a fresh page loads it back into the engine ─────────────────
  // The take's commit saves at once, before the mix moved; the mix's own save follows its quiet window.
  // Wait for that one: the latest record's lane 1 holds the mix (`hasSaved()` turns true at the first).
  const savedMix = () =>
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
      if (!record) return null;
      const { parseZip } = await import('/src/session/unzip.ts');
      const entries = parseZip(new Uint8Array(record.bytes));
      const t = JSON.parse(new TextDecoder().decode(entries.find((e) => e.name.endsWith('-session.json')).data)).tracks[0];
      return [t.volume, t.dubFeedback, t.pan];
    });
  for (let t0 = Date.now(); JSON.stringify(await savedMix()) !== JSON.stringify([0.8, 0.4, -0.3]); ) {
    assert.ok(Date.now() - t0 < 15000, 'autosave saved the jam with its mix within 15 s');
    await page.waitForTimeout(250);
  }
  const asked = await page.evaluate(() => window.__lf.native.snapshots.slice());
  console.log('snapshots asked with the master', JSON.stringify(asked));
  assert.ok(asked.length >= 2 && asked.filter(Boolean).length === 1, 'the export asked for the master once, autosave never');
  await page.reload();
  await page.waitForFunction(() => '__lf' in window && window.__lf.native.loadedSessions.length === 1, undefined, { timeout: 15000 });
  const recovered = await page.evaluate(async () => {
    const { splitSessionBytes } = await import('/src/platform/engine-wire.ts');
    const { header, pcm } = splitSessionBytes(window.__lf.native.loadedSessions[0].slice().buffer);
    return { header, pcm: pcm.map((block) => Array.from(block)), sent: window.__lf.native.sent.slice() };
  });
  console.log('recovered', JSON.stringify(recovered.header));
  const { tracks: recoveredTracks, ...recoveredRest } = recovered.header;
  assert.deepEqual(recoveredRest, { bpm: 120, bars: 1, masterLengthFrames: MASTER });
  assert.deepEqual(
    recoveredTracks.map((t) => ({ index: t.index, frames: t.frames, channels: t.channels, reversed: t.reversed, state: t.state })),
    [
      { index: 0, frames: MASTER, channels: 2, reversed: false, state: 'Playing' },
      { index: 1, frames: MASTER, channels: 2, reversed: true, state: 'Stopped' },
    ],
  );
  sameBlocks(recovered.pcm, pcm, "the recovered PCM is the snapshot's, both sides of each lane");
  // The recovered mix rides in the load header (the engine sets it with the loops), not sent after it.
  assert.deepEqual(recoveredTracks.map((t) => [t.mix.volume, t.mix.muted, t.mix.dubFeedback, t.mix.pan]), [[0.8, false, 0.4, -0.3], [1, false, 1, undefined]],
    'the recovered mix, DUB FEEDBACK too (a lane left at 100 % gets 100 %), and the pan (a centred lane carries none, as the engine writes it)');
  assert.ok(!recovered.sent.some((c) => JSON.stringify(c) === JSON.stringify({ SetVolume: [0, 0.8] })), 'no mix is sent after the load');

  // ── Import: the exported zip into the (still empty) engine ────────────────────────────────────────
  await page.locator('input[type="file"]').setInputFiles({ name: download.suggestedFilename(), mimeType: 'application/zip', buffer: zip });
  await page.waitForFunction(() => window.__lf.native.loadedSessions.length === 2, undefined, { timeout: 10000 });
  const imported = await page.evaluate(async () => {
    const { splitSessionBytes } = await import('/src/platform/engine-wire.ts');
    const { header, pcm } = splitSessionBytes(window.__lf.native.loadedSessions[1].slice().buffer);
    return { header, pcm: pcm.map((block) => Array.from(block)) };
  });
  assert.deepEqual(imported.header, recovered.header, 'import sends the session the export holds');
  sameBlocks(imported.pcm, pcm, "the import's PCM is the snapshot's, both sides of each lane");
  await page.waitForFunction(() => window.__lf.looper.trackPan(0) === -0.3, undefined, { timeout: 5000 });

  // ── A legacy session: the same zip, its session.json from before pan, loads every lane centred ──────
  const legacySession = structuredClone(session);
  for (const t of legacySession.tracks) delete t.pan;
  const legacyZip = makeZip(entries.map((e) => (e.name.endsWith('-session.json') ? { name: e.name, data: new TextEncoder().encode(JSON.stringify(legacySession)) } : e)));
  const legacyFile = { name: 'legacy.zip', mimeType: 'application/zip', buffer: Buffer.from(legacyZip) };
  // IMPORT is busy while its load runs (held here at the engine), and a second pick then starts nothing.
  await page.evaluate(() => {
    const native = window.__lf.native;
    const real = native.loadSession;
    let release;
    const held = new Promise((resolve) => { release = resolve; });
    window.__importHold = { calls: 0, release: () => { native.loadSession = real; release(); } };
    native.loadSession = async (bytes) => {
      window.__importHold.calls++;
      await held;
      return real.call(native, bytes);
    };
  });
  await page.locator('input[type="file"]').setInputFiles(legacyFile);
  await page.waitForFunction(() => window.__importHold.calls === 1, undefined, { timeout: 10000 });
  const importTool = page.locator('.tool--import');
  const busy = { ariaBusy: await importTool.getAttribute('aria-busy'), disabled: await importTool.isDisabled() };
  await page.locator('input[type="file"]').setInputFiles(legacyFile);
  await page.waitForTimeout(300);
  const secondPick = await page.evaluate(() => window.__importHold.calls);
  await page.evaluate(() => window.__importHold.release());
  await page.waitForFunction(() => window.__lf.native.loadedSessions.length >= 3, undefined, { timeout: 10000 });
  await page.waitForFunction(() => document.querySelector('.tool--import')?.getAttribute('aria-busy') !== 'true', undefined, { timeout: 5000 });
  await page.waitForTimeout(300);
  const afterImport = await page.evaluate(() => window.__lf.native.loadedSessions.length);
  console.log('import busy', JSON.stringify({ ...busy, secondPick, afterImport }));
  assert.deepEqual(busy, { ariaBusy: 'true', disabled: true }, 'IMPORT reads busy and is disabled while an import runs');
  assert.equal(secondPick, 1, 'a second pick while an import runs starts no second load');
  assert.equal(afterImport, 3, 'one pick, one load');
  const legacy = await page.evaluate(async () => {
    const { splitSessionBytes } = await import('/src/platform/engine-wire.ts');
    return splitSessionBytes(window.__lf.native.loadedSessions[2].slice().buffer).header;
  });
  await page.waitForFunction(() => window.__lf.looper.trackPan(0) === 0, undefined, { timeout: 5000 });
  console.log('legacy', JSON.stringify(legacy.tracks.map((t) => t.mix.pan)));
  assert.ok(legacy.tracks.every((t) => !('pan' in t.mix)), 'a session from before pan loads centred lanes');
  assert.deepEqual(
    legacy.tracks.map((t) => [t.index, t.mix.volume, t.mix.dubFeedback]),
    recovered.header.tracks.map((t) => [t.index, t.mix.volume, t.mix.dubFeedback]),
    'and the rest of its mix as saved',
  );

  // ── ShareLost: a toast, and the pick is forgotten ────────────────────────────────────────────────
  assert.deepEqual(await page.evaluate(() => window.__lf.native.shares), ['probe-endpoint'], 'the reloaded page sent the saved pick');
  await emit({ device: [{ ShareLost: { reason: 'the Share output endpoint stopped' } }] });
  await page.getByText('Could not keep Share output running.', { exact: false }).waitFor({ timeout: 3000 });
  assert.equal(await page.evaluate(() => JSON.parse(localStorage.getItem('lf.audioDevices')).shareDeviceId), '');

  assert.equal(await page.evaluate(() => window.__audioContexts), 0, 'no AudioContext was built (the engine plays everything)');
  assert.deepEqual(consumeConsoleErrors('[engine] share output lost'), ['[engine] share output lost: the Share output endpoint stopped'],
    'the lost Share output reaches the release log once');
  await context.close();
});
