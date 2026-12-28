/**
 * A fresh profile's first session through the real controls and downloaded files, in engine mode on the
 * web engine fake (`src/platform/host.web.ts`, the engine-seam pattern: an init script sets
 * `window.__lfEngineFake`, the probe scripts the feed through `__lf.native` and the snapshot the engine
 * would answer through `__lf.native.snapshotBytes`, and reads the sessions loaded into it):
 *
 * - an empty looper: Export is disabled, Import is enabled, Help's Manual tab has a Session section;
 * - the first take through real controls: FIXED (aria-pressed off, then on, from the `Toggled` the fake
 *   answers) and a step down on its bars send the engine's FIXED toggle / `SetFixedBars`; the lane's record core sends `SelectTrack` + `RecDub`; a PC
 *   key's press and release reach native MIDI's router (`__lf.native.inputSent`); the take the feed then
 *   reports makes Import disabled;
 * - Export's download: a .zip whose stem is the snapshot's PCM, exactly;
 * - recovery: autosave saves the jam without an explicit flush; a closed and reopened page (a fresh
 *   engine) loads that session back into the engine, header and PCM;
 * - a malformed zip: "Import failed:" and nothing loads; the retry through the Import button's file
 *   picker loads the downloaded zip into an entirely empty second profile, header and PCM as recorded;
 * - CLEAR ALL's two presses (the second names the confirm) send `ClearAll`; the engine's clear empties
 *   the recovery, and the key turns into ↶ UNDO, whose one press loads the cleared jam back (header and
 *   PCM), a loop committed too late for any poll to save included, which then saves again; after a second clear, a take dropped before it committed leaves the UNDO and a
 *   kept one leaves the plain, disabled ✕ ALL, and a reload restores nothing;
 * - on a full disk, CLEAR ALL of a jam whose newest loop no save holds still offers the UNDO: it loads the
 *   last saved loops and a note says the newest is missing, also after a second clear before any save works.
 *
 * Expected console errors: `[transport] import failed` from the malformed import, and the full disk's failed saves.
 * Cannot see the native engine: the take, its PCM and every lane state are scripted (a synth reaching
 * the take is lf-engine `tests/sound.rs`), nor the Rust side of the bytes or Tauri IPC.
 * Run: pnpm probe first-session
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile } from 'node:fs/promises';
import { watchJamSaves } from '../harness/jam-saves.ts';
import { probe } from '../harness/probe.ts';
import { parseZip } from '../../src/session/unzip.ts';
import { decodeWav } from '../../src/session/wav.ts';

await mkdir('logs/first-session', { recursive: true });

const RATE = 48000;
const BAR = 2 * RATE; // one 4/4 bar at 120 BPM
const lane = (state, extra = {}) => ({
  state,
  length: state === 'Empty' || state === 'Recording' ? 0 : BAR,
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
const hash = (values) => createHash('sha256').update(Buffer.from(Float32Array.from(values).buffer)).digest('hex');

await probe(async ({ open, browser }) => {
  const attach = (page) => page.on('dialog', (dialog) => dialog.accept());
  let seq = 0;
  const emit = (page, frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
  const emptyEngine = (page) =>
    emit(page, {
      reset: true,
      settings: [],
      events: [{ Transport: { frame: 0, master: 0, bpm: 120, locked: false } }, ...[0, 1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty'))), { Selected: { frame: 0, lane: 0 } }],
      anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 },
      meter: { peak: [0, 0], clip: [false, false] },
    });
  /** Open the app in `context` on the engine fake, once its device runs and recovery has started. */
  const openSession = async (context) => {
    const app = await open({ context, init: async (p) => { attach(p); await p.addInitScript(() => void (window.__lfEngineFake = true)); } });
    const { page } = app;
    await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });
    await page.evaluate(() => Promise.race([
      window.__lf.autosave.ready(),
      new Promise((_, reject) => setTimeout(() => reject(new Error('Recovery startup timed out')), 10000)),
    ]));
    return app;
  };
  const sent = (page) => page.evaluate(() => window.__lf.native.sent.slice());
  const clearSent = (page) => page.evaluate(() => void (window.__lf.native.sent.length = 0));
  /** The session the fake engine was loaded with last: its header and each lane's PCM hash; null when none. */
  const loaded = (page) =>
    page.evaluate(async () => {
      const sessions = window.__lf.native.loadedSessions;
      if (sessions.length === 0) return null;
      const { splitSessionBytes } = await import('/src/platform/engine-wire.ts');
      const { header, pcm } = splitSessionBytes(sessions.at(-1).slice().buffer);
      return { header, pcm: pcm.map((p) => Array.from(p)) };
    }).then((s) => s && { header: s.header, hashes: s.pcm.map(hash) });
  const clear = async (page) => {
    await page.getByRole('button', { name: 'Clear all tracks', exact: true }).click();
    await page.getByRole('button', { name: 'Clear all tracks, press again to confirm', exact: true }).click();
  };
  const waitSaved = async (page, expected) => {
    const deadline = Date.now() + 15000;
    while (await page.evaluate(() => window.__lf.autosave.hasSaved()) !== expected) {
      assert.ok(Date.now() < deadline, `Recovery did not become ${expected ? 'saved' : 'empty'}`);
      await page.waitForTimeout(100);
    }
  };

  const context = await browser.newContext({ viewport: { width: 1280, height: 820 }, acceptDownloads: true });
  let { page } = await openSession(context);
  await emptyEngine(page);
  assert.equal(await page.getByRole('button', { name: 'Export loops as a zip of WAV files' }).isDisabled(), true, 'nothing to export');
  assert.equal(await page.getByRole('button', { name: 'Import a session zip' }).isEnabled(), true, 'an empty looper imports');
  await page.getByRole('button', { name: 'Help', exact: true }).click();
  await page.getByRole('tab', { name: 'Manual', exact: true }).click();
  assert.match(await page.locator('#lf-help-popover').innerText(), /Session/);
  await page.keyboard.press('Escape');

  // ── The first take, through real controls ────────────────────────────────────────────────────────
  const fixed = page.getByRole('button', { name: 'Fixed take length', exact: true });
  assert.equal(await fixed.getAttribute('aria-pressed'), 'false');
  await clearSent(page);
  await fixed.click();
  assert.equal(await fixed.getAttribute('aria-pressed'), 'true');
  // The bars ride on the key: a step down on the focused FIXED (its drag and wheel take the same steps).
  for (let i = 0; i < 3; i++) await fixed.press('ArrowDown');
  const fixedSent = await sent(page);
  console.log('FIXED sent', JSON.stringify(fixedSent));
  assert.deepEqual(fixedSent[0], { Action: { Toggle: 'Fixed' } }, "FIXED sends the engine's toggle");
  assert.deepEqual(fixedSent.at(-1), { SetFixedBars: 1 }, 'a step down on FIXED reaches one bar');
  assert.equal((await page.locator('.transport__fixed .k-key__v').textContent()).trim(), '1 BAR');
  await page.evaluate(() => document.activeElement?.blur());
  await clearSent(page);
  await page.getByRole('button', { name: 'Track 1 record', exact: true }).click();
  await page.waitForFunction(() => window.__lf.native.sent.length >= 2, undefined, { timeout: 5000 });
  assert.deepEqual(await sent(page), [{ SelectTrack: 0 }, { RecDub: 0 }], 'the record core selects, then REC/DUB');
  // The engine's count-in, then the take: the PC key plays into it.
  await emit(page, { events: [laneEvent(0, lane('Recording', { armed: true })), { Transport: { frame: 0, master: 0, bpm: 120, locked: true } }] });
  await emit(page, { events: [laneEvent(0, lane('Recording'))] });
  await clearSent(page);
  await page.evaluate(() => document.activeElement instanceof HTMLElement && document.activeElement.blur());
  await page.keyboard.down('a');
  await page.waitForTimeout(200);
  await page.keyboard.up('a');
  await page.waitForFunction(() => window.__lf.native.inputSent.some((e) => e.note && !e.note.on), undefined, { timeout: 5000 });
  const played = await page.evaluate(() => window.__lf.native.inputSent.filter((e) => e.note).map((e) => e.note));
  const on = played.find((n) => n.on);
  assert.ok(on, 'a PC key plays its note');
  assert.deepEqual(played.find((n) => !n.on), { ...on, velocity: 0, on: false }, 'its release lets go of it');
  // The FIXED bar commits: the lane plays, and the engine's snapshot holds the take.
  const take = await page.evaluate(async (bar) => {
    const { encodeSessionBytes } = await import('/src/platform/engine-wire.ts');
    const pcm = Float32Array.from({ length: bar }, (_, i) => (i < 0.2 * bar ? 0.4 * Math.sin((2 * Math.PI * 523.25 * i) / 48000) * Math.exp(-i / 9600) : 0));
    window.__lf.native.snapshotBytes = encodeSessionBytes(
      { rate: 48000, masterLengthFrames: bar, bpm: 120, tracks: [{ index: 0, frames: bar, reversed: false, state: 'Playing' }] },
      [pcm],
    ).buffer;
    return Array.from(pcm);
  }, BAR);
  // A load header carries each track's mix (the engine sets it with the loop): here the take's, at unity.
  const unity = {
    volume: 1,
    muted: false,
    dubFeedback: 1,
    fx: [
      { bypassed: true, params: { cutoff: 1200, q: 2 } },
      { bypassed: true, params: { semitones: 0 } },
      { bypassed: true, params: { rate: 1 } },
      { bypassed: true, params: { time: 1, feedback: 0.4, mix: 0.3 } },
      { bypassed: true, params: { amount: 0.3 } },
    ],
  };
  const recorded = {
    // Format v3 saves the lane's two sides (here alike: a one-channel snapshot), and loads them as two.
    header: { bpm: 120, bars: 1, masterLengthFrames: BAR, tracks: [{ index: 0, frames: BAR, channels: 2, reversed: false, state: 'Playing', mix: unity }] },
    hashes: [hash(take), hash(take)],
  };
  await emit(page, {
    events: [laneEvent(0, lane('Playing')), { Transport: { frame: 0, master: BAR, bpm: 120, locked: true } }],
    peaks: [{ lane: 0, start: 0, count: 4, min: [-0.4, -0.1, 0, 0], max: [0.4, 0.1, 0, 0] }],
  });
  assert.equal(await page.locator('.lp-lane').first().getAttribute('data-state'), 'play');
  assert.equal(await page.getByRole('button', { name: 'Import a session zip' }).isDisabled(), true, 'a loop present: no import');
  await page.screenshot({ path: 'logs/first-session/recorded.png' });

  // ── Export: the button's download ─────────────────────────────────────────────────────────────────
  const downloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Export loops as a zip of WAV files' }).click();
  const download = await downloadPromise;
  assert.match(download.suggestedFilename(), /\.zip$/);
  const archivePath = 'logs/first-session/session.zip';
  await download.saveAs(archivePath);
  assert.equal(await download.failure(), null);
  const archive = await readFile(archivePath);
  assert.ok(archive.length > 1000);
  const entries = parseZip(new Uint8Array(archive.buffer, archive.byteOffset, archive.length));
  const session = JSON.parse(new TextDecoder().decode(entries.find((e) => e.name.endsWith('-session.json')).data));
  assert.equal(session.tracks.length, 1, 'one track exported');
  const stem = decodeWav(entries.find((e) => e.name === session.tracks[0].file).data).channels[0];
  assert.equal(hash(stem), recorded.hashes[0], "the exported stem is the engine's take, exactly");
  // Wait for normal autosave, without forcing a flush that could hide a missing UI save trigger.
  await waitSaved(page, true);
  await page.close();

  // ── Recovery: a reopened page loads the jam back into a fresh engine ────────────────────────────
  ({ page } = await openSession(context));
  await page.waitForFunction(() => window.__lf.native.loadedSessions.length === 1, undefined, { timeout: 15000 });
  const restored = await loaded(page);
  console.log('restored', JSON.stringify(restored.header));
  assert.deepEqual(restored, recorded, 'recovery loads the recorded take back, sample for sample');
  await context.close();

  // ── Import the file into another entirely empty profile, not the recovery that just restored ─────
  const importing = await browser.newContext({ viewport: { width: 1280, height: 820 } });
  const importer = await openSession(importing);
  page = importer.page;
  await emptyEngine(page);
  await page.locator('input[type=file]').setInputFiles({ name: 'broken.zip', mimeType: 'application/zip', buffer: Buffer.from('not a zip') });
  await page.getByText('Could not import the session.').waitFor();
  assert.equal(await loaded(page), null, 'a malformed zip loads nothing');
  assert.equal(importer.consumeConsoleErrors('[transport] import failed').length, 1, 'and reaches the release log');
  const pickerPromise = page.waitForEvent('filechooser');
  await page.getByRole('button', { name: 'Import a session zip' }).click();
  await (await pickerPromise).setFiles(archivePath);
  await page.waitForFunction(() => window.__lf.native.loadedSessions.length === 1, undefined, { timeout: 10000 });
  assert.deepEqual(await loaded(page), recorded, 'the import loads the recorded take into the empty engine');
  // The engine plays what it loaded, and its snapshot answers it.
  await page.evaluate(async () => {
    const { encodeSessionBytes, splitSessionBytes } = await import('/src/platform/engine-wire.ts');
    const { header, pcm } = splitSessionBytes(window.__lf.native.loadedSessions[0].slice().buffer);
    window.__lf.native.snapshotBytes = encodeSessionBytes({ rate: 48000, masterLengthFrames: header.masterLengthFrames, bpm: header.bpm, tracks: header.tracks }, pcm).buffer;
  });
  await emit(page, { events: [laneEvent(0, lane('Playing')), { Transport: { frame: 0, master: BAR, bpm: 120, locked: true } }] });
  await waitSaved(page, true);
  await clearSent(page);
  const clearedEvents = [
    ...[0, 1, 2, 3, 4].flatMap((i) => [{ Cleared: { frame: 0, lane: i } }, laneEvent(i, lane('Empty'))]),
    { Transport: { frame: 0, master: 0, bpm: 120, locked: false } },
  ];
  const clearedByEngine = () => emit(page, { events: clearedEvents });
  // A second loop commits and ✕ ALL is pressed twice before the recovery's poll can see it: the commit,
  // the presses and the engine's clear run in one task, with only microtasks between them.
  const labels = await page.evaluate(async ({ bar, commit, cleared }) => {
    const { encodeSessionBytes, splitSessionBytes } = await import('/src/platform/engine-wire.ts');
    const native = window.__lf.native;
    const { header, pcm } = splitSessionBytes(native.snapshotBytes.slice(0));
    const second = Float32Array.from({ length: bar }, (_, i) => 0.2 * Math.sin((2 * Math.PI * 330 * i) / 48000));
    const track = { ...header.tracks[0], index: 1 };
    const both = encodeSessionBytes({ ...header, tracks: [...header.tracks, track] }, [...pcm, ...pcm.map(() => second)]).buffer;
    const key = document.querySelector('.transport__key.k-key--clr');
    await new Promise((resolve) => setTimeout(resolve));
    native.snapshotBytes = both;
    native.emit(commit);
    const seen = [key.getAttribute('aria-label')];
    key.click();
    seen.push(key.getAttribute('aria-label'));
    for (let i = 0; i < 100; i++) await Promise.resolve();
    key.click();
    native.snapshotBytes = null;
    native.emit(cleared);
    window.__second = Array.from(second);
    return seen;
  }, {
    bar: BAR,
    commit: { seq: ++seq, reset: false, events: [laneEvent(1, lane('Playing'))] },
    cleared: { seq: ++seq, reset: false, events: clearedEvents },
  });
  assert.deepEqual(labels, ['Clear all tracks', 'Clear all tracks, press again to confirm'], 'the first press only arms');
  assert.deepEqual(await sent(page), ['ClearAll'], 'the confirming press sends CLEAR ALL');
  await waitSaved(page, false);
  // ── The cleared jam comes back with one press, and saves again ───────────────────────────────────
  const undo = page.getByRole('button', { name: 'Bring back the cleared jam', exact: true });
  await undo.waitFor();
  assert.equal(await undo.innerText(), '↶ UNDO');
  await undo.click();
  await page.waitForFunction(() => window.__lf.native.loadedSessions.length === 2, undefined, { timeout: 10000 });
  const second = hash(await page.evaluate(() => window.__second));
  assert.deepEqual((await loaded(page)).hashes, [...recorded.hashes, second, second], 'the undo loads both cleared loops back');
  assert.deepEqual((await loaded(page)).header.tracks, [0, 1].map((index) => ({ ...recorded.header.tracks[0], index })), 'on the lanes they held');
  await page.evaluate(async () => {
    const { encodeSessionBytes, splitSessionBytes } = await import('/src/platform/engine-wire.ts');
    const { header, pcm } = splitSessionBytes(window.__lf.native.loadedSessions[1].slice().buffer);
    window.__lf.native.snapshotBytes = encodeSessionBytes({ rate: 48000, masterLengthFrames: header.masterLengthFrames, bpm: header.bpm, tracks: header.tracks }, pcm).buffer;
  });
  await emit(page, { events: [laneEvent(0, lane('Playing')), laneEvent(1, lane('Playing')), { Transport: { frame: 0, master: BAR, bpm: 120, locked: true } }] });
  await waitSaved(page, true);
  // ── A full disk: the newest loop reaches no save, and the clear still leaves the last saved jam ───
  const saves = await watchJamSaves(page);
  saves.fault = () => 'quota';
  const savedJam = await page.evaluate(() => {
    window.__savedJam = window.__lf.native.snapshotBytes;
    return window.__lf.native.loadedSessions.length;
  });
  // Rounds 1 and 2 lose a loop played since the copy they come back to; round 3 clears that copy untouched.
  for (const round of [1, 2, 3]) {
    const refused = saves.at.length;
    if (round === 3) await page.evaluate(() => void (window.__lf.native.snapshotBytes = window.__savedJam.slice(0)));
    else await page.evaluate(async () => {
      const { encodeSessionBytes, splitSessionBytes } = await import('/src/platform/engine-wire.ts');
      const { header, pcm } = splitSessionBytes(window.__savedJam.slice(0));
      window.__lf.native.snapshotBytes = encodeSessionBytes({ ...header, tracks: [...header.tracks, { ...header.tracks[0], index: 2 }] }, [...pcm, ...pcm.slice(0, 2)]).buffer;
    });
    // With their waveforms, as the engine sends a loaded or recorded loop: they mark the lanes changed.
    const peaks = (lanes) => lanes.map((i) => ({ lane: i, start: 0, count: 1, min: [-0.4], max: [0.4] }));
    await emit(page, {
      events: [...[0, 1].map((i) => laneEvent(i, lane('Playing'))), { Transport: { frame: 0, master: BAR, bpm: 120, locked: true } }],
      peaks: peaks([0, 1]),
    });
    if (round < 3) {
      // round 2's is a COPY: it closes no take, and no save holds it either
      await emit(page, { events: [round === 1 ? laneEvent(2, lane('Recording')) : { Copied: { frame: 0, from: 1, to: 2, feedback: 1 } }] });
      await emit(page, { events: [laneEvent(2, lane('Playing'))], peaks: peaks([2]) });
    }
    await clear(page);
    await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
    await clearedByEngine();
    await undo.waitFor({ timeout: 10_000 });
    await undo.click();
    await page.waitForFunction((n) => window.__lf.native.loadedSessions.length === n, savedJam + round, { timeout: 10000 });
    assert.deepEqual((await loaded(page)).hashes, [...recorded.hashes, second, second], `clear ${round}: the last saved loops come back`);
    await page.waitForFunction((n) => window.__lf.notify.toasts().some((t) => t.kind === 'note' && t.message.includes('newest loop') && t.count === n), Math.min(round, 2), { timeout: 5000 });
    assert.ok(saves.at.length > refused, `round ${round}: its save was refused`);
  }
  await page.waitForTimeout(300);
  assert.equal(await page.evaluate(() => window.__lf.notify.toasts().find((t) => t.message.includes('newest loop')).count), 2, 'nothing was missing in round 3');
  saves.fault = () => '';
  await page.evaluate(() => void (window.__lf.native.snapshotBytes = window.__savedJam));
  await emit(page, { events: [...[0, 1].map((i) => laneEvent(i, lane('Playing'))), { Transport: { frame: 0, master: BAR, bpm: 120, locked: true } }] });
  await waitSaved(page, true);
  importer.consumeConsoleErrors('[autosave] Jam autosave failed');
  // ── A take cancelled in its count-in leaves the undo; a kept one drops it, and the plain ✕ ALL is back ──
  await clear(page);
  await page.evaluate(() => (window.__lf.native.snapshotBytes = null));
  await clearedByEngine();
  await waitSaved(page, false);
  await undo.waitFor();
  await emit(page, { events: [laneEvent(1, lane('Recording', { armed: true }))] });
  await page.waitForTimeout(800); // more than a recovery poll
  assert.equal(await undo.count(), 0, 'no undo is offered while a take waits');
  await emit(page, { events: [laneEvent(1, lane('Empty'))] });
  await undo.waitFor();
  await page.waitForTimeout(800);
  assert.equal(await undo.innerText(), '↶ UNDO', 'a take cancelled in its count-in costs no jam');
  await emit(page, { events: [laneEvent(1, lane('Playing')), { Transport: { frame: 0, master: BAR, bpm: 120, locked: true } }] });
  await emit(page, { events: [laneEvent(1, lane('Empty')), { Transport: { frame: 0, master: 0, bpm: 120, locked: false } }] });
  const plain = page.getByRole('button', { name: 'Clear all tracks', exact: true });
  await plain.waitFor();
  assert.equal(await plain.innerText(), '✕ ALL');
  assert.equal(await plain.isDisabled(), true, 'the emptied looper has nothing to clear or undo');
  await page.reload();
  await page.waitForFunction(() => !!window.__lf && window.__lf.native.opened.length === 1, undefined, { timeout: 10000 });
  await page.evaluate(() => window.__lf.autosave.ready());
  await page.waitForTimeout(500);
  assert.equal(await loaded(page), null, 'a cleared session is not restored after a reload');
  console.log(JSON.stringify({ pass: true, recorded: recorded.hashes, archiveBytes: archive.length,
    recoveryExact: true, importIntoFreshProfileExact: true, malformedImportRetried: true, clearSurvivedReload: true }));
  await importing.close();
});
