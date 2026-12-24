/**
 * The export's archive paths, with the real TypeScript executing (`export.ts`, `import.ts`, `unzip.ts`),
 * the engine side on the web engine fake (`src/platform/host.web.ts`, the `engine-seam` pattern: the
 * probe scripts the feed and the snapshot the engine would answer through `__lf.native`):
 *
 * - An editable export keeps float32 stems exactly (samples past ±1 and a 1e-7), and importing the zip
 *   hands the engine that PCM exactly and restores the lane's volume. The export asks the snapshot for
 *   the master, and its master is the snapshot's (`master.kind` 'wet-engine').
 * - A snapshot whose master render failed (the fake's `masterError`) still completes the export, with
 *   the dry mixdown (`master.kind` 'dry-fallback'), its console.error naming the engine's error; a lane
 *   panned hard right reaches it with its pan (the left channel exactly silent). Import
 *   refuses an archive over its size cap and a small archive whose central directory repeats one payload
 *   128 times (entry cap 9).
 * - A lane's volume and the master's moved while the engine renders the master (the fake holds its
 *   snapshot answer) land in neither: session.json keeps the mix from when the export asked.
 * - A 3/4 and a 6/8 snapshot export session.json v2 with the meter and its bars, and import in it.
 * - The success toast waits for the save (the fake's `__lfExportFake`): none while it is held, then the
 *   name and the path it landed at, a long Windows path wrapped inside the toast; a rejected save shows the
 *   failure toast and no success toast.
 * - A 44.1 kHz engine's eight-bar loop reads eight bars and 16 s in the command bar, and still does after
 *   its device stops (a `status: null` frame: the engine stays at its rate).
 *
 * The master here is the fake's stand-in (a dry sum under volume and mute), NOT the engine's sound: what
 * the master holds (FX, a STOPPED lane in it, a muted one out, alignment) is lf-engine's
 * `tests/render_master.rs` and engine_io's snapshot tests, and `pnpm native:export-master` in the app.
 * Cannot see the native snapshot and load (the fake answers them), the native save (its rules are
 * `src-tauri/src/export_save.rs`'s tests, the real toast `release:smoke`'s `export`), or anything audible.
 * Run: pnpm probe export-context
 */
import assert from 'node:assert/strict';
import { probe } from '../harness/probe.ts';

const RATE = 48000;
const MASTER = 2 * RATE; // one bar at 120 BPM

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
const transport = (master) => ({ Transport: { frame: 0, master, bpm: 120, locked: master > 0 } });

await probe(async ({ open }) => {
  const results = [];

  // ── The engine fake: a device, and every lane EMPTY ───────────────────────────────────────────────
  const { page, consumeConsoleErrors } = await open({ init: (p) => p.addInitScript(() => void (window.__lfEngineFake = true)) });
  await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 10000 });
  let seq = 0;
  const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
  await emit({
    reset: true,
    settings: [],
    events: [transport(0), ...[0, 1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty'))), { Selected: { frame: 0, lane: 0 } }],
    anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
  });
  await page.evaluate(() => window.__lf.autosave.ready());

  /** The engine now holds `pcm` on lane 0 in `state`: the feed says so and the snapshot answers it. */
  const engineHolds = async (pcm, state) => {
    await page.evaluate(async ([pcm, state, master]) => {
      const { encodeSessionBytes } = await import('/src/platform/engine-wire.ts');
      window.__lf.native.snapshotBytes = encodeSessionBytes(
        { rate: 48000, masterLengthFrames: master, bpm: 120, tracks: [{ index: 0, frames: master, reversed: false, state }] },
        [Float32Array.from(pcm)],
      ).buffer;
    }, [pcm, state, MASTER]);
    await emit({ events: [transport(MASTER), laneEvent(0, lane(state))] });
  };

  // ── The editable download and its import ──────────────────────────────────────────────────────────
  const editable = Array.from({ length: MASTER }, () => 0);
  editable.splice(1024, 3, 1.5, -1.5, 1e-7);
  // Loaded as an import loads it (the engine takes the bytes, the store the mix), then the engine plays it.
  await page.evaluate(async ([pcm, master]) => {
    const { session } = await import('/src/ui/state/audio.ts');
    const { defaultFxStates } = await import('/src/ui/state/fx-metadata.ts');
    await session.loadSession({ bpm: 120, bars: 1, masterLengthFrames: master,
      tracks: [{ index: 0, pcm: [Float32Array.from(pcm)], volume: 0.25, muted: false, reversed: false, fx: defaultFxStates() }] });
  }, [editable, MASTER]);
  await engineHolds(editable, 'Playing');
  const exported = await page.evaluate(async (pcm) => {
    const lf = window.__lf;
    const { session } = await import('/src/ui/state/audio.ts');
    const { parseZip } = await import('/src/session/unzip.ts');
    const { decodeWav } = await import('/src/session/wav.ts');
    const asked = lf.native.snapshots.length;
    const bundle = await lf.buildExportBundle(session);
    if (!bundle) throw new Error('No export bundle');
    window.__bundle = bundle.zipBytes;
    const entries = parseZip(bundle.zipBytes);
    const stem = decodeWav(entries.find((entry) => entry.name.endsWith('-track1.wav')).data).channels[0];
    const meta = JSON.parse(new TextDecoder().decode(entries.find((entry) => entry.name.endsWith('-session.json')).data));
    const master = decodeWav(entries.find((entry) => entry.name === meta.master.file).data).channels;
    const want = Float32Array.from(pcm);
    return { stemErrors: want.reduce((n, x, k) => n + Number(stem[k] !== x), 0), stemSamples: Array.from(stem.slice(1024, 1027)),
      askedMaster: lf.native.snapshots.slice(asked), masterKind: meta.master.kind, masterShape: master.map((c) => c.length) };
  }, editable);
  results.push({ name: 'The export asks the snapshot for the master and ships it as wet-engine',
    askedMaster: exported.askedMaster, masterKind: exported.masterKind, masterShape: exported.masterShape,
    // The export asks once, with the master; recovery's own save of the loaded jam may fall inside a slow export.
    pass: exported.askedMaster.filter(Boolean).length === 1 && exported.masterKind === 'wet-engine'
      && JSON.stringify(exported.masterShape) === JSON.stringify([MASTER, MASTER]) });
  // The engine cleared (every lane EMPTY) and the lane's volume moved: only the import brings it back.
  await emit({ events: [transport(0), laneEvent(0, lane('Empty'))] });
  await page.evaluate(() => {
    window.__lf.looper.setVolume(0, 1);
    window.__lf.native.sent.length = 0;
  });
  results.push(await page.evaluate(async ([pcm, exported]) => {
    const lf = window.__lf;
    const { session } = await import('/src/ui/state/audio.ts');
    const { splitSessionBytes } = await import('/src/platform/engine-wire.ts');
    const before = lf.native.loadedSessions.length;
    const sentBefore = lf.native.sent.length;
    await lf.importSession(window.__bundle, session);
    const loads = lf.native.loadedSessions.length - before;
    const { header, pcm: [restored] } = splitSessionBytes(lf.native.loadedSessions.at(-1).slice().buffer);
    const want = Float32Array.from(pcm);
    const errors = exported.stemErrors + want.reduce((n, x, k) => n + Number(restored[k] !== x), 0);
    const volume = lf.looper.trackVolume(0);
    // The saved volume rides in the load header (the engine sets it with the loop); no lane setting follows.
    const headerVolume = header.tracks[0].mix.volume;
    const mixSent = lf.native.sent.slice(sentBefore).filter((c) => ['SetVolume', 'SetMute', 'SetDubFeedback', 'SetFxParam', 'SetFxBypass'].some((k) => k in c));
    return { name: 'Download bundle preserves editable overdub headroom and quiet samples', loads, errors,
      stemSamples: exported.stemSamples, samples: Array.from(restored.slice(1024, 1027)), volume, headerVolume, mixSent,
      pass: loads === 1 && errors === 0 && volume === 0.25 && headerVolume === 0.25 && mixSent.length === 0 };
  }, [editable, exported]));

  // ── The dry fallback, and the import caps ─────────────────────────────────────────────────────────
  await engineHolds(editable, 'Playing');
  results.push(await page.evaluate(async () => {
    const lf = window.__lf;
    const { session } = await import('/src/ui/state/audio.ts');
    const { MAX_ARCHIVE_ENTRIES, maxImportArchiveBytes } = await import('/src/session/archive-limits.ts');
    const { parseZip } = await import('/src/session/unzip.ts');
    const { makeZip } = await import('/src/session/zip.ts');
    const { decodeWav } = await import('/src/session/wav.ts');
    const panned = (v) => new Promise((resolve, reject) => {
      lf.looper.setPan(0, v);
      const until = performance.now() + 5000;
      const poll = () => (lf.looper.trackPan(0) === v ? resolve() : performance.now() > until ? reject(new Error(`no pan ${v}`)) : setTimeout(poll, 20));
      poll();
    });
    await panned(1);
    lf.native.masterError = 'export render: an injected failure';
    let fallbackKind;
    let fallbackShape;
    let fallbackSides;
    try {
      const fallback = await lf.buildExportBundle(session);
      const entries = parseZip(fallback.zipBytes);
      const meta = JSON.parse(new TextDecoder().decode(entries.find((entry) => entry.name.endsWith('-session.json')).data));
      fallbackKind = meta.master.kind;
      const channels = decodeWav(entries.find((entry) => entry.name === meta.master.file).data).channels;
      fallbackShape = channels.map((c) => c.length);
      fallbackSides = { pan: meta.tracks[0].pan, leftSilent: channels[0].every((x) => x === 0), rightPeak: channels[1].reduce((m, x) => Math.max(m, Math.abs(x)), 0) };
    } finally {
      lf.native.masterError = null;
      await panned(0);
    }
    const cap = maxImportArchiveBytes(48000);
    let oversizedRejected = false;
    try { await lf.importSession(new Uint8Array(cap + 1), session); }
    catch (error) { oversizedRejected = String(error).includes(`maximum is ${cap}`); }
    // A small valid ZIP can repeat one large local payload through many central-directory records.
    const one = makeZip([{ name: 'same.wav', data: new Uint8Array(1024 * 1024) }]);
    const view = new DataView(one.buffer);
    const eocd = one.length - 22;
    const start = view.getUint32(eocd + 16, true), size = view.getUint32(eocd + 12, true);
    const count = 128;
    const hostile = new Uint8Array(start + count * size + 22);
    hostile.set(one.subarray(0, start));
    for (let i = 0; i < count; i++) hostile.set(one.subarray(start, eocd), start + i * size);
    hostile.set(one.subarray(eocd), hostile.length - 22);
    const directory = new DataView(hostile.buffer), end = hostile.length - 22;
    directory.setUint16(end + 8, count, true);
    directory.setUint16(end + 10, count, true);
    directory.setUint32(end + 12, count * size, true);
    let repeatedPayloadRejected = false;
    const began = performance.now();
    try { await lf.importSession(hostile, session); }
    catch (error) { repeatedPayloadRejected = String(error).includes(`128 entries; maximum is ${MAX_ARCHIVE_ENTRIES}`); }
    const rejectionMs = performance.now() - began;
    return { name: 'A snapshot without its master exports a dry master with each lane\'s pan; import refuses oversized and repeated-payload archives',
      fallbackKind, fallbackShape, fallbackSides, oversizedRejected, cap, repeatedPayloadRejected, rejectionMs,
      pass: fallbackKind === 'dry-fallback' && JSON.stringify(fallbackShape) === JSON.stringify([96000, 96000])
        && fallbackSides.pan === 1 && fallbackSides.leftSilent && fallbackSides.rightPeak > 0
        && oversizedRejected && repeatedPayloadRejected };
  }));

  // ── A fader moved while the master renders ────────────────────────────────────────────────────────
  await engineHolds(editable, 'Playing');
  results.push(await page.evaluate(async () => {
    const lf = window.__lf;
    const { session } = await import('/src/ui/state/audio.ts');
    const { parseZip } = await import('/src/session/unzip.ts');
    const volume = lf.looper.trackVolume(0);
    const level = session.masterLevel();
    let release = () => {};
    lf.native.snapshotHold = new Promise((resolve) => (release = resolve));
    let meta;
    try {
      const asked = lf.native.snapshots.length;
      const pending = lf.buildExportBundle(session);
      // The engine has the request and renders: the player moves lane 1's fader and the master's.
      while (lf.native.snapshots.length === asked) await new Promise((resolve) => setTimeout(resolve, 5));
      lf.looper.setVolume(0, volume / 2);
      lf.master.setVolume(level / 2);
      release();
      const entries = parseZip((await pending).zipBytes);
      meta = JSON.parse(new TextDecoder().decode(entries.find((entry) => entry.name.endsWith('-session.json')).data));
    } finally {
      lf.native.snapshotHold = null;
      release();
    }
    const kept = { volume: meta.tracks[0].volume, level: meta.master.level };
    // The lane shows what the engine applied: wait for its report of the moved fader.
    for (const until = performance.now() + 2000; lf.looper.trackVolume(0) === volume && performance.now() < until; ) {
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    const moved = { volume: lf.looper.trackVolume(0), level: session.masterLevel() };
    return { name: 'A fader moved while the master renders stays out of session.json', before: { volume, level }, kept, moved,
      pass: kept.volume === volume && kept.level === level && moved.volume !== volume && moved.level !== level };
  }));

  // ── The grid as the snapshot holds it ─────────────────────────────────────────────────────────────
  // The feed shows two bars, but the engine halved the loop before the export's snapshot: the Export
  // button's archive declares the snapshot's grid, and imports as it.
  await engineHolds(editable, 'Playing');
  await emit({ events: [transport(2 * MASTER), laneEvent(0, lane('Playing', { length: 2 * MASTER }))] });
  results.push(await page.evaluate(async () => {
    const { session } = await import('/src/ui/state/audio.ts');
    const { parseZip } = await import('/src/session/unzip.ts');
    const { validateSession } = await import('/src/session/session-schema.ts');
    const { TIME_SIGNATURES } = await import('/src/platform/engine-wire.ts');
    const blobs = [];
    const createObjectURL = URL.createObjectURL;
    URL.createObjectURL = (blob) => (blobs.push(blob), createObjectURL(blob));
    try {
      document.querySelector('.tool--export').click();
      for (const t0 = Date.now(); blobs.length === 0 && Date.now() - t0 < 10000; ) await new Promise((resolve) => setTimeout(resolve, 20));
    } finally {
      URL.createObjectURL = createObjectURL;
    }
    if (blobs.length === 0) throw new Error('the Export button downloaded nothing');
    const zip = new Uint8Array(await blobs[0].arrayBuffer());
    const meta = JSON.parse(new TextDecoder().decode(parseZip(zip).find((entry) => entry.name.endsWith('-session.json')).data));
    let validation = 'ok';
    try { validateSession(meta, TIME_SIGNATURES); } catch (error) { validation = String(error); }
    const grid = { bpm: meta.bpm, bars: meta.bars, masterLengthFrames: meta.masterLengthFrames, feedMaster: session.masterFramesValue() };
    return { name: "The Export button's archive declares the snapshot's grid", grid, validation, zip: Array.from(zip),
      pass: grid.bars === 1 && grid.bpm === 120 && grid.masterLengthFrames === 96000 && validation === 'ok' };
  }));
  const gridZip = results.at(-1).zip;
  delete results.at(-1).zip;
  // The engine empties: the archive imports with its own grid.
  await emit({ events: [transport(0), laneEvent(0, lane('Empty'))] });
  results.push(await page.evaluate(async (zip) => {
    const lf = window.__lf;
    const { session } = await import('/src/ui/state/audio.ts');
    const { splitSessionBytes } = await import('/src/platform/engine-wire.ts');
    let imported = 'ok';
    try { await lf.importSession(Uint8Array.from(zip), session); } catch (error) { imported = String(error); }
    const header = imported === 'ok' ? splitSessionBytes(lf.native.loadedSessions.at(-1).slice().buffer).header : null;
    return { name: 'That archive round-trips with the snapshot grid', imported, header: header && { bpm: header.bpm, bars: header.bars, master: header.masterLengthFrames },
      pass: imported === 'ok' && header?.bars === 1 && header?.masterLengthFrames === 96000 };
  }, gridZip));

  // ── "Exported" waits for the save ─────────────────────────────────────────────────────────────────
  // 93 characters and no space to break at inside its folders, the longest path a toast shows whole.
  const LANDED = `C:\\Users\\${'a'.repeat(40)}\\Downloads\\bleeploop-2026-10-31-1234 (2).zip`;
  const successToasts = () => page.locator('.toast--info .toast__msg', { hasText: 'Exported' }).allTextContents();
  await engineHolds(editable, 'Playing');
  await page.evaluate((landed) => {
    for (const close of document.querySelectorAll('.toast__close')) close.click();
    window.__lfExportFake = { calls: [], hold: new Promise((resolve) => (window.__releaseSave = resolve)), landed };
  }, LANDED);
  await page.locator('.tool--export').click();
  await page.waitForFunction(() => window.__lfExportFake.calls.length === 1, undefined, { timeout: 10000 });
  await page.waitForTimeout(200);
  assert.deepEqual(await successToasts(), [], 'no success toast while held');
  await page.evaluate(() => window.__releaseSave());
  const success = page.locator('.toast--info', { hasText: 'Exported' });
  await success.waitFor({ timeout: 10000 });
  const landedToast = await success.evaluate((toast) => {
    const detail = toast.querySelector('.toast__detail');
    const box = toast.getBoundingClientRect();
    return { message: toast.querySelector('.toast__msg').textContent, detail: detail.textContent, width: box.width, right: box.right, viewport: innerWidth,
      overflow: detail.scrollWidth - detail.clientWidth, lines: Math.round(detail.getBoundingClientRect().height / parseFloat(getComputedStyle(detail).lineHeight)) };
  });
  results.push({ name: 'After the save the toast names the file and its path, wrapped inside the toast', ...landedToast,
    pass: landedToast.message === 'Exported bleeploop-2026-10-31-1234 (2).zip'
      && landedToast.detail === `One .zip with every track + the master as WAV. ${LANDED}`
      && landedToast.overflow <= 0 && landedToast.lines >= 2 && landedToast.width <= 340 && landedToast.right <= landedToast.viewport });
  await page.evaluate(() => {
    for (const close of document.querySelectorAll('.toast__close')) close.click();
    window.__lfExportFake = { calls: [], fail: 'The disk is full.' };
  });
  await page.locator('.tool--export').click();
  const failure = page.locator('.toast:not(.toast--info):not(.toast--note)', { hasText: 'Could not export the loops' });
  await failure.waitFor({ timeout: 10000 });
  results.push({ name: 'A rejected save shows the failure toast and no success toast', success: await successToasts(), detail: await failure.locator('.toast__detail').textContent(),
    pass: (await successToasts()).length === 0 && (await failure.locator('.toast__detail').textContent()) === 'The disk is full.' });
  assert.equal(consumeConsoleErrors('[transport] export failed').length, 1, 'the failure logs once');
  await page.evaluate(() => {
    for (const close of document.querySelectorAll('.toast__close')) close.click();
    delete window.__lfExportFake;
  });

  // ── A meter other than 4/4 ────────────────────────────────────────────────────────────────────────
  // The snapshot's meter writes session.json (v3) with the meter and its bars (3 bars of 3/4 at 120 are
  // 216000 frames, which 4/4 would call 2.25 bars), and the import hands the engine that meter back.
  for (const [meter, bars] of [[{ num: 3, den: 4, beats: 3 }, 3], [{ num: 6, den: 8, beats: 2 }, 1]]) {
    const frames = bars * Math.round((60 / 120) * meter.beats * RATE);
    await page.evaluate(async ([meter, frames]) => {
      const { encodeSessionBytes } = await import('/src/platform/engine-wire.ts');
      window.__lf.native.snapshotBytes = encodeSessionBytes(
        { rate: 48000, masterLengthFrames: frames, bpm: 120, meter, tracks: [{ index: 0, frames, reversed: false, state: 'Playing' }] },
        [new Float32Array(frames).fill(0.25)],
      ).buffer;
    }, [meter, frames]);
    await emit({ events: [transport(frames), laneEvent(0, lane('Playing', { length: frames }))] });
    const written = await page.evaluate(async () => {
      const lf = window.__lf;
      const { session } = await import('/src/ui/state/audio.ts');
      const { parseZip } = await import('/src/session/unzip.ts');
      const bundle = await lf.buildExportBundle(session);
      const meta = JSON.parse(new TextDecoder().decode(parseZip(bundle.zipBytes).find((entry) => entry.name.endsWith('-session.json')).data));
      return { zip: Array.from(bundle.zipBytes), formatVersion: meta.formatVersion, meter: meta.meter, bars: meta.bars };
    });
    await emit({ events: [transport(0), laneEvent(0, lane('Empty'))] });
    const loaded = await page.evaluate(async (zip) => {
      const lf = window.__lf;
      const { session } = await import('/src/ui/state/audio.ts');
      const { splitSessionBytes } = await import('/src/platform/engine-wire.ts');
      let imported = 'ok';
      try { await lf.importSession(Uint8Array.from(zip), session); } catch (error) { imported = String(error); }
      const header = imported === 'ok' ? splitSessionBytes(lf.native.loadedSessions.at(-1).slice().buffer).header : null;
      return { imported, meter: header?.meter, bars: header?.bars, master: header?.masterLengthFrames };
    }, written.zip);
    delete written.zip;
    results.push({ name: `A ${meter.num}/${meter.den} export writes its meter and bars, and imports in it`, written, loaded,
      pass: written.formatVersion === 3 && JSON.stringify(written.meter) === JSON.stringify(meter) && written.bars === bars
        && loaded.imported === 'ok' && JSON.stringify(loaded.meter) === JSON.stringify(meter) && loaded.bars === bars && loaded.master === frames });
  }

  console.log(JSON.stringify(results, null, 2));
  assert.ok(results.every((result) => result.pass), JSON.stringify(results));
  // The injected render failure's fallback logs the one error this page may show, naming the engine's.
  const fallbackLogs = consumeConsoleErrors('[export] the engine rendered no wet master');
  assert.equal(fallbackLogs.length, 1, 'the fallback logs once');
  assert.ok(fallbackLogs[0].includes('an injected failure'), `the log carries the engine's error: ${fallbackLogs[0]}`);

  // ── A 44.1 kHz engine whose device stopped keeps its rate ─────────────────────────────────────────
  // An eight-bar loop at 120 BPM and 44.1 kHz (705600 frames, 16 s): the loop readout reads it so while
  // the device runs, and still after the device stops and the engine stays (a `status: null` frame).
  const slow = await open({
    init: (p) => p.addInitScript(() => {
      window.__lfEngineFake = true;
      globalThis.__lfEngineFakeRate = 44100;
    }),
  });
  await slow.page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 10000 });
  const EIGHT = 705600;
  const slowEmit = (frame) => slow.page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
  await slowEmit({
    reset: true,
    settings: [],
    events: [transport(EIGHT), laneEvent(0, lane('Playing', { length: EIGHT })), ...[1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty'))),
      { Selected: { frame: 0, lane: 0 } }],
    anchor: { frame: 0, atMs: Date.now(), rate: 44100, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
  });
  // LOOP shows the bars; the seconds, which a wrong rate would bend, live in its title.
  const readout = async () => {
    const text = (await slow.page.locator('.transport__loop-v').textContent()).trim();
    const title = await slow.page.locator('.transport__loop').getAttribute('title');
    return `${text} | ${title}`;
  };
  const running = await readout();
  await slowEmit({ status: null });
  const stopped = await readout();
  console.log(JSON.stringify({ scene: '44.1 kHz loop readout', running, stopped }));
  const eight = /^8 BARS \| Master loop length: 8 bars, 16\.0 s$/;
  assert.match(running, eight, 'a running 44.1 kHz device reads its eight-bar loop');
  assert.match(stopped, eight, 'the stopped device leaves the engine at 44.1 kHz: the loop still reads eight bars');
});
