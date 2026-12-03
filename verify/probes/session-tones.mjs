/**
 * Session tones on the engine fake (`src/ui/state/slot-tones.ts`): engine mode's export carries each loaded
 * slot's tone, taken fresh through the host, and names its plugin in session.json; an import hands each
 * tone to the host (`importTone`), reloads a slot that holds that plugin through the normal unload and
 * load, keeping its level and GO LIVE, and leaves a slot that holds another plugin or none alone, with
 * one toast (a note) naming the plugin to load. A load whose stored tone the host could not restore toasts. The
 * host is handed the plugin session.json names with each tone (it refuses a tone of another plugin). A
 * reload is skipped when the player picked another plugin for the slot while the import was in flight, or
 * the same plugin again (another instance), and its parked tone is handed back; the reload's load passes
 * the reload token the import answered. An export whose take of a slot's tone straddles a swap of that
 * slot leaves the tone out (it may be the new plugin's) and says so. GO LIVE comes back after the reload, and the other slot going
 * live meanwhile (its unload included) stays live beside it: both slots may be live. An archive whose tone
 * entry is past the tone limit is refused before anything is handed to the host. The plugin host is a
 * stand-in that records its calls and treats a tone as opaque bytes, as the frontend does. Cannot see
 * the native store, a real plugin or the Rust side: `pnpm native:tone-recall` does.
 *
 * With the chain drawn (the chain fake, `__lfChainFake`; `src/session/rig-archive.ts`): slot A holds two
 * instances of one plugin with different tones around an ECHO, slot B a plugin and a REVERB; the export
 * writes session.json's `rig` in each chain's order, with each slot's input pick (a channel, a pair), level and
 * the note target, and a tone entry per plugin unit equal to the tone that unit was seeded with (A's two
 * differ), named by its unit's `state`; its `plugins` mirror names the first toned unit per slot, and today's
 * `importSession` accepts the archive with those two tones. A unit whose take throws, one parked while its
 * tone was taken, and one replaced by another plugin under its id while an earlier unit's tone was taken,
 * are left out of the tones (and the mirror) with a toast and a log line each, the export going on.
 * Run: pnpm probe session-tones
 */
import assert from 'node:assert/strict';
import { probe } from '../harness/probe.ts';

const RATE = 48000;
const MASTER = 2 * RATE; // one bar at 120 BPM

/** A tone file as `src-tauri/src/host/tone.rs` `encode` writes one, as a plain array (it crosses `evaluate`). */
function tone(plugin, name, state) {
  const out = [0x42, 0x4c, 0x54, 0x4e, 1, 0];
  const put = (b) => out.push(b.length & 0xff, (b.length >> 8) & 0xff, (b.length >> 16) & 0xff, b.length >>> 24, ...b);
  for (const field of [plugin.format, plugin.path, plugin.id, name]) put([...new TextEncoder().encode(field)]);
  put([...new TextEncoder().encode(state)]);
  let h = 0xcbf29ce484222325n;
  for (const b of out) h = BigInt.asUintN(64, (h ^ BigInt(b)) * 0x100000001b3n);
  for (let k = 0n; k < 8n; k++) out.push(Number((h >> (8n * k)) & 0xffn));
  return out;
}

await probe(async ({ open }) => {
  const { page, consumeConsoleErrors } = await open({
    init: async (p) => {
      // The stand-in native host must be available at boot, as the Tauri one is.
      await p.route('**/src/platform/host.web.ts', async (route) => {
        const response = await route.fetch();
        const body = (await response.text()).replace('available: false', 'available: true');
        await route.fulfill({ response, body });
      });
      await p.addInitScript(() => {
        window.__lfEngineFake = true;
      });
    },
  });
  await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });

  const out = await page.evaluate(
    async ({ RATE, MASTER }) => {
      const { platform, encodeSessionBytes } = await import('/src/platform/index.ts');
      const instrument = await import('/src/ui/state/instrument.ts');
      const slots = await import('/src/ui/state/instrument-slots.ts');
      const nativeIo = await import('/src/ui/state/native-io.ts');
      const { buildExportBundle } = await import('/src/session/export.ts');
      const { importSession } = await import('/src/session/import.ts');
      const { parseZip } = await import('/src/session/unzip.ts');
      const { makeZip } = await import('/src/session/zip.ts');
      const { restoreSessionTones } = await import('/src/ui/state/slot-tones.ts');
      const { toasts } = await import('/src/notify.ts');
      const { session } = await import('/src/ui/state/audio.ts');
      const native = window.__lf.native;
      const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
      const until = async (what, predicate) => {
        for (let i = 0; i < 100; i++) {
          if (predicate()) return;
          await pause(20);
        }
        throw new Error(`timed out waiting for ${what}`);
      };
      await until('the native host ready', () => slots.nativeHostReady());

      // ── The stand-in host: plugins by id, a tone store by plugin id, every call recorded ────────────
      const amp = { id: 'amp', name: 'Probe Amp', path: 'C:\\probe\\amp.vst3', format: 'vst3', isEffect: true };
      const synth = { id: 'syn', name: 'Probe Synth', path: 'C:\\probe\\syn.clap', format: 'clap', isEffect: false };
      const byId = (id) => [amp, synth].find((d) => d.id === id);
      const calls = [];
      const held = [null, null];
      const store = new Map();
      let refuse = false;
      // A gate holds the answer of one slot's import or load until the test opens it.
      const gate = () => {
        let open;
        const closed = new Promise((resolve) => (open = resolve));
        return { closed, open };
      };
      let importGate = null;
      let loadGate = null;
      let unloadGate = null;
      const expected = [];
      // The reload tokens the stand-in answered, and the one each load passed.
      let lastToken = 0;
      const answered = [];
      const loadTokens = [];
      const host = platform.pluginHost;
      host.loadPlugin = async (slot, _path, id, toneToken) => {
        calls.push(`load ${slot} ${id}`);
        loadTokens.push(toneToken ?? null);
        if (loadGate?.slot === slot) await loadGate.closed;
        held[slot] = id;
        return { slot, descriptor: byId(id), tone: refuse ? 'failed' : store.has(id) ? 'restored' : undefined };
      };
      host.unloadPlugin = async (slot) => {
        calls.push(`unload ${slot}`);
        if (unloadGate?.slot === slot) await unloadGate.closed;
        held[slot] = null;
      };
      host.forgetTone = async (slot, token) => {
        calls.push(`forget ${slot} ${token}`);
      };
      host.takeTone = async (slot) => {
        calls.push(`take ${slot}`);
        const bytes = new TextEncoder().encode(`${held[slot]} state ${slot}`);
        store.set(held[slot], bytes);
        return bytes;
      };
      host.importTone = async (slot, bytes, plugin) => {
        const text = new TextDecoder().decode(bytes.subarray(0, 32));
        const [id] = text.split(' ');
        calls.push(`import ${slot} ${text}`);
        expected.push(plugin ? { format: plugin.format, path: plugin.path, id: plugin.id } : null);
        store.set(id, bytes);
        const { name, format, path } = byId(id);
        // Answered as the native host answers: for the slot as it was when the tone was stored.
        const reloadToken = held[slot] === id ? ++lastToken : null;
        if (reloadToken !== null) answered.push(reloadToken);
        const answer = { reloadToken, name, format, path, id };
        if (importGate?.slot === slot) await importGate.closed;
        return answer;
      };

      // The page's first reset (its subscription's), which disarms GO LIVE, before the rig goes live.
      native.emit({ seq: 0, reset: true, events: [] });
      await pause(20);
      // ── A rig: the amp in slot A, live, at 0.6; the synth in slot B; one committed lane ───────────
      await instrument.selectPlugin(0, amp);
      await instrument.selectPlugin(1, synth);
      instrument.setPluginGain(0, 0.6);
      await nativeIo.goLive(0);
      let seq = 0;
      const lanes = (state) =>
        [0, 1, 2, 3, 4].map((i) => ({
          Lane: {
            frame: 0,
            lane: i,
            info: {
              state: i === 0 ? state : 'Empty',
              length: i === 0 && state !== 'Empty' ? MASTER : 0,
              armed: false,
              autoArmed: false,
              canUndo: false,
              canReverse: false,
              reversed: false,
              stopAt: null,
              fading: false,
              retakePass: 0,
            },
          },
        }));
      const feed = (state) =>
        native.emit({
          seq: ++seq,
          reset: true,
          events: [{ Transport: { frame: 0, master: state === 'Empty' ? 0 : MASTER, bpm: 120, locked: state !== 'Empty' } }, ...lanes(state)],
          anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 },
          meter: { peak: [0, 0], clip: [false, false] },
        });
      feed('Playing');
      const pcm = Float32Array.from({ length: MASTER }, (_, i) => 0.25 * Math.sin((2 * Math.PI * 220 * i) / RATE));
      native.snapshotBytes = encodeSessionBytes(
        { rate: RATE, masterLengthFrames: MASTER, bpm: 120, tracks: [{ index: 0, frames: MASTER, reversed: false, state: 'Playing' }] },
        [pcm],
      ).buffer;
      await pause(50);

      // ── Export ──────────────────────────────────────────────────────────────────────────────────────
      calls.length = 0;
      const bundle = await buildExportBundle(session);
      const entries = parseZip(bundle.zipBytes);
      const text = (name) => new TextDecoder().decode(entries.find((e) => e.name.endsWith(name)).data);
      const exported = {
        calls: calls.slice(),
        tones: [text('-tone-slot-a.bin'), text('-tone-slot-b.bin')],
        plugins: JSON.parse(text('-session.json')).plugins,
      };

      // ── Import into empty lanes: both slots hold their plugin, so both reload ──────────────────────
      const reimport = async () => {
        feed('Empty');
        await pause(50);
        calls.length = 0;
        const sentBefore = native.sent.length;
        await restoreSessionTones(await importSession(bundle.zipBytes, session));
        return { calls: calls.slice(), sent: native.sent.slice(sentBefore).map((c) => JSON.stringify(c)) };
      };
      loadTokens.length = 0;
      const first = await reimport();
      await pause(50); // the live flags reach the UI on the feed, after the batch that sent them
      const afterFirst = {
        ...first,
        tokens: { answered: answered.splice(0), passed: loadTokens.splice(0) },
        expected: expected.splice(0),
        slots: instrument.slotPlugins().map((d) => d?.id ?? null),
        live: nativeIo.inputArmed().slice(),
        gain: instrument.pluginGain().slice(),
        toasts: toasts().map((t) => t.message),
      };

      // ── Slot B emptied: its tone is stored, nothing loads there, one toast says what to load ────────
      await instrument.clearPlugin(1);
      const second = await reimport();
      const afterSecond = {
        ...second,
        slots: instrument.slotPlugins().map((d) => d?.id ?? null),
        toasts: toasts().map((t) => t.message),
        kinds: toasts().map((t) => t.kind),
      };

      // ── A stored tone the host could not restore: the load goes on, and says so ────────────────────
      refuse = true;
      await instrument.selectPlugin(1, synth);
      const refused = { slot: instrument.slotPlugins()[1]?.id ?? null, toasts: toasts().map((t) => t.message) };
      refuse = false;

      // ── The player picks another plugin for slot A while the import is in flight ────────────────────
      // The host answered for slot A as it was (the amp, held); by the time the answer lands the slot
      // holds the synth, which must not be reloaded.
      const toastsBefore = new Set(toasts().map((t) => t.message));
      feed('Empty');
      await pause(50);
      importGate = { slot: 0, ...gate() };
      calls.length = 0;
      const inFlight = importSession(bundle.zipBytes, session).then(restoreSessionTones);
      await until('the import of slot A', () => calls.includes('import 0 amp state 0'));
      await instrument.selectPlugin(0, synth);
      const picked = calls.length;
      importGate.open();
      await inFlight;
      importGate = null;
      const moved = {
        after: calls.slice(picked),
        slots: instrument.slotPlugins().map((d) => d?.id ?? null),
        newToasts: toasts().map((t) => t.message).filter((m) => !toastsBefore.has(m)),
      };

      // ── The player makes slot B live while slot A reloads: both are live after it ───────────────────
      await instrument.selectPlugin(0, amp);
      await nativeIo.goLive(0);
      feed('Empty');
      await pause(50);
      loadGate = { slot: 0, ...gate() };
      calls.length = 0;
      const reloading = importSession(bundle.zipBytes, session).then(restoreSessionTones);
      await until('slot A reloading', () => calls.includes('load 0 amp'));
      await nativeIo.goLive(1);
      const liveMidReload = nativeIo.inputArmed().slice();
      loadGate.open();
      await reloading;
      loadGate = null;
      await pause(50);
      const liveChoice = { calls: calls.slice(), liveMidReload, live: nativeIo.inputArmed().slice() };

      // ── The player makes slot B live while slot A's reload unloads: both are live after it ──────────
      await nativeIo.goLive(0);
      feed('Empty');
      await pause(50);
      unloadGate = { slot: 0, ...gate() };
      calls.length = 0;
      const unloading = importSession(bundle.zipBytes, session).then(restoreSessionTones);
      await until('slot A unloading', () => calls.includes('unload 0'));
      await nativeIo.goLive(1);
      const liveMidUnload = nativeIo.inputArmed().slice();
      unloadGate.open();
      await unloading;
      unloadGate = null;
      await pause(50);
      const liveDuringUnload = { calls: calls.slice(), liveMidUnload, live: nativeIo.inputArmed().slice() };

      // ── The player switches slot A to the synth and back to the amp while the import is in flight ───
      // The host answered for the amp slot A held before; the amp there now is another instance, which
      // must not be reloaded, and the tone parked for that reload is handed back.
      feed('Empty');
      await pause(50);
      importGate = { slot: 0, ...gate() };
      calls.length = 0;
      answered.length = 0;
      const backAgain = importSession(bundle.zipBytes, session).then(restoreSessionTones);
      await until('the import of slot A', () => calls.includes('import 0 amp state 0'));
      await instrument.selectPlugin(0, synth);
      await instrument.selectPlugin(0, amp);
      const switched = calls.length;
      importGate.open();
      await backAgain;
      importGate = null;
      const sameAgain = {
        after: calls.slice(switched),
        token: answered[0] ?? null,
        slots: instrument.slotPlugins().map((d) => d?.id ?? null),
      };

      // ── The player swaps slot A while the export takes its tone ─────────────────────────────────────
      // The take answers after the swap, with the new plugin's state: the export must not name the amp
      // for those bytes, so slot A's tone is left out and the player is told; slot B's goes on.
      feed('Playing');
      await pause(50);
      let takeGate = { slot: 0, asked: false, ...gate() };
      const take = host.takeTone;
      host.takeTone = async (slot) => {
        if (takeGate?.slot === slot) {
          takeGate.asked = true;
          await takeGate.closed;
        }
        return take(slot);
      };
      const toastsBeforeSwap = new Set(toasts().map((t) => t.message));
      calls.length = 0;
      const exporting = buildExportBundle(session);
      await until('the take of slot A', () => takeGate.asked);
      await instrument.selectPlugin(0, synth);
      takeGate.open();
      const swapped = parseZip((await exporting).zipBytes);
      takeGate = null;
      host.takeTone = take;
      const swapText = (name) => new TextDecoder().decode(swapped.find((e) => e.name.endsWith(name))?.data ?? new Uint8Array());
      const swapDuringExport = {
        calls: calls.slice(),
        files: swapped.map((e) => e.name),
        plugins: JSON.parse(swapText('-session.json')).plugins?.map((p) => [p.slot, p.id]) ?? [],
        toneB: swapText('-tone-slot-b.bin'),
        newToasts: toasts().map((t) => t.message).filter((m) => !toastsBeforeSwap.has(m)),
      };
      await instrument.selectPlugin(0, amp);

      // ── A tone entry past the tone limit never reaches the host ─────────────────────────────────────
      feed('Empty');
      await pause(50);
      const oversized = makeZip(
        parseZip(bundle.zipBytes).map((e) =>
          e.name.endsWith('-tone-slot-a.bin') ? { name: e.name, data: new Uint8Array((16 << 20) + (1 << 16) + 1) } : e,
        ),
      );
      calls.length = 0;
      let bigTone = null;
      try {
        await restoreSessionTones(await importSession(oversized, session));
      } catch (e) {
        bigTone = e instanceof Error ? e.message : String(e);
      }
      const tooBig = { error: bigTone, calls: calls.slice() };
      return {
        exported,
        afterFirst,
        afterSecond,
        refused,
        moved,
        liveChoice,
        liveDuringUnload,
        sameAgain,
        swapDuringExport,
        tooBig,
        loadedSessions: native.loadedSessions.length,
      };
    },
    { RATE, MASTER },
  );
  console.log(JSON.stringify(out, null, 1));

  assert.deepEqual(out.exported.calls, ['take 0', 'take 1'], 'the export takes each loaded slot’s tone fresh');
  assert.deepEqual(out.exported.tones, ['amp state 0', 'syn state 1'], 'a tone file per slot, as the host handed it');
  assert.deepEqual(
    out.exported.plugins.map((p) => [p.slot, p.format, p.path, p.id, p.name, p.file.slice(-16)]),
    [
      ['A', 'vst3', 'C:\\probe\\amp.vst3', 'amp', 'Probe Amp', '-tone-slot-a.bin'],
      ['B', 'clap', 'C:\\probe\\syn.clap', 'syn', 'Probe Synth', '-tone-slot-b.bin'],
    ],
    'session.json names each slot’s plugin and its tone file',
  );

  assert.deepEqual(
    out.afterFirst.calls,
    ['import 0 amp state 0', 'unload 0', 'load 0 amp', 'import 1 syn state 1', 'unload 1', 'load 1 syn'],
    'each tone goes to the host, and a slot holding its plugin reloads through the normal path',
  );
  assert.deepEqual(out.afterFirst.slots, ['amp', 'syn']);
  assert.deepEqual(out.afterFirst.live, [true, false], 'slot A is live again after its reload');
  const sent = out.afterFirst.sent;
  const offAt = sent.indexOf(JSON.stringify({ SetSlotLive: [0, false] }));
  const onAt = sent.lastIndexOf(JSON.stringify({ SetSlotLive: [0, true] }));
  assert.ok(offAt >= 0 && onAt > offAt, `GO LIVE ends at the unload and comes back after the load: ${sent.join(' ')}`);
  assert.equal(out.afterFirst.gain[0], 0.6, 'slot A keeps its level');
  assert.equal(
    sent.filter((c) => c.startsWith('{"SetSlotGain":[0,')).at(-1),
    JSON.stringify({ SetSlotGain: [0, 0.6] }),
    'and the engine gets it back',
  );
  assert.equal(out.afterFirst.toasts.length, 0, `no toast: ${JSON.stringify(out.afterFirst.toasts)}`);
  assert.deepEqual(
    out.afterFirst.expected,
    [
      { format: 'vst3', path: 'C:\\probe\\amp.vst3', id: 'amp' },
      { format: 'clap', path: 'C:\\probe\\syn.clap', id: 'syn' },
    ],
    'the host is handed the plugin session.json names with each tone, to check it against the tone file',
  );

  assert.deepEqual(
    out.afterSecond.calls,
    ['import 0 amp state 0', 'unload 0', 'load 0 amp', 'import 1 syn state 1'],
    'an empty slot B is left alone: nothing loads there',
  );
  assert.deepEqual(out.afterSecond.slots, ['amp', null]);
  assert.deepEqual(out.afterSecond.toasts, ["This session used Probe Synth in slot B. Load it there to hear the session's tone."]);
  assert.deepEqual(out.afterSecond.kinds, ['note'], 'what to load is a note, not a finished action');

  assert.equal(out.refused.slot, 'syn', 'a tone the host could not restore never fails the load');
  assert.ok(
    out.refused.toasts.includes('Could not restore the saved settings of Probe Synth. Set it up again from its defaults.'),
    `the player is told: ${JSON.stringify(out.refused.toasts)}`,
  );
  assert.ok(
    !out.moved.after.some((c) => c.startsWith('unload 0') || c.startsWith('load 0')),
    `a slot the player moved to another plugin during the import is not reloaded: ${out.moved.after.join(', ')}`,
  );
  assert.deepEqual(out.moved.slots, ['syn', 'syn'], 'the player’s pick stands');
  assert.deepEqual(out.moved.newToasts, [], 'and nothing extra is toasted');

  assert.deepEqual(out.liveChoice.liveMidReload, [false, true], 'slot B went live while slot A reloaded');
  assert.ok(out.liveChoice.calls.includes('load 0 amp'), `slot A reloaded: ${out.liveChoice.calls.join(', ')}`);
  assert.deepEqual(out.liveChoice.live, [true, true], 'slot A is live again after its reload, and slot B stays live');
  assert.deepEqual(out.afterFirst.tokens.passed, out.afterFirst.tokens.answered, 'each reload passes the token its import answered');
  assert.equal(out.afterFirst.tokens.answered.length, 2);

  assert.deepEqual(out.liveDuringUnload.liveMidUnload, [false, true], 'slot B went live while slot A unloaded');
  assert.ok(out.liveDuringUnload.calls.includes('load 0 amp'), `slot A reloaded: ${out.liveDuringUnload.calls.join(', ')}`);
  assert.deepEqual(out.liveDuringUnload.live, [true, true], 'a slot made live during the reload’s unload stays live beside it');

  assert.ok(
    !out.sameAgain.after.some((c) => c.startsWith('unload 0') || c.startsWith('load 0')),
    `the same plugin loaded again during the import is another instance, not reloaded: ${out.sameAgain.after.join(', ')}`,
  );
  assert.deepEqual(out.sameAgain.slots, ['amp', 'syn']);
  assert.ok(out.sameAgain.token !== null && out.sameAgain.after.includes(`forget 0 ${out.sameAgain.token}`), `its parked tone is handed back: ${out.sameAgain.after.join(', ')}`);

  assert.deepEqual(out.swapDuringExport.calls.slice(0, 3), ['unload 0', 'load 0 syn', 'take 0'], `slot A's take answered after its swap: ${out.swapDuringExport.calls.join(', ')}`);
  assert.deepEqual(out.swapDuringExport.plugins, [['B', 'syn']], 'session.json names no plugin for slot A, whose take straddled the swap');
  assert.ok(!out.swapDuringExport.files.some((n) => n.endsWith('-tone-slot-a.bin')), `and carries no tone file for it: ${out.swapDuringExport.files.join(', ')}`);
  assert.equal(out.swapDuringExport.toneB, 'syn state 1', 'slot B’s tone goes on');
  assert.deepEqual(out.swapDuringExport.newToasts, ['Could not export the tone. The plugin changed while exporting; try again.']);
  assert.equal(consumeConsoleErrors('[slot-tones] slot A: Probe Amp changed while its tone was taken').length, 1, 'and the release log says why');

  assert.match(out.tooBig.error ?? '', /tone/, `an oversized tone entry is refused: ${out.tooBig.error}`);
  assert.deepEqual(out.tooBig.calls, [], 'before anything reaches the host');
  assert.equal(out.loadedSessions, 6, 'the six imports that passed reached the engine');
  const { page: linux } = await open({
    init: (p) => p.addInitScript(() => { window.__LF_JACK__ = true; }),
  });
  const notices = await linux.evaluate(async () => {
    const { platform } = await import('/src/platform/index.ts');
    const { restoreSessionTones } = await import('/src/ui/state/slot-tones.ts');
    const { dismissToast, toasts } = await import('/src/notify.ts');
    platform.pluginHost.importTone = async (_slot, _bytes, plugin) => ({ ...plugin, reloadToken: null });
    const messages = [];
    for (const [format, path] of [
      ['clap', 'C:\\Plugins\\Amp.clap'],
      ['clap', '\\\\server\\share\\Amp.clap'],
      ['clap', '/usr/lib/clap/Amp.clap'],
      ['vst2', 'C:\\Plugins\\Amp.dll'],
    ]) {
      for (const notice of toasts()) dismissToast(notice.id);
      await restoreSessionTones([{ slot: 0, plugin: { name: 'Amp', format, id: 'amp', path }, bytes: Uint8Array.of(1) }]);
      messages.push(toasts().at(-1)?.message);
    }
    return messages;
  });
  assert.match(notices[0], /settings for Amp are tied to its Windows installation/);
  assert.equal(notices[1], notices[0], 'a Windows network share has the same limitation');
  assert.match(notices[2], /Load it there to hear the session's tone/, 'a local path still works on the next load');
  assert.equal(notices[3], 'Slot A: Amp uses VST2. BleepLoop on Linux supports CLAP and VST3.');

  // ── With the chain drawn: the rig and a tone per plugin unit ──────────────────────────────────────────
  const AMP = { format: 'vst3', path: 'C:\\Fake\\FakeAmp.vst3', id: 'fake.amp' };
  const LOOK = { format: 'vst2', path: 'C:\\Fake\\FakeLookahead.dll', id: 'fake.lookahead' };
  const SEEDED = { crunch: tone(AMP, 'Fake Amp', 'crunch, gain 8'), clean: tone(AMP, 'Fake Amp', 'clean, gain 2'), look: tone(LOOK, 'Fake Lookahead', 'look 64') };
  const { page: chainPage, consumeConsoleErrors: chainErrors } = await open({
    init: (p) =>
      p.addInitScript(() => {
        window.__lfEngineFake = true;
        window.__lfChainFake = true;
      }),
  });
  const rigOut = await chainPage.evaluate(
    async ({ RATE, MASTER, AMP, LOOK, tones }) => {
      const { platform, encodeSessionBytes } = await import('/src/platform/index.ts');
      const { buildExportBundle } = await import('/src/session/export.ts');
      const { importSession } = await import('/src/session/import.ts');
      const { parseZip } = await import('/src/session/unzip.ts');
      const { slotChain } = await import('/src/ui/state/chain.ts');
      const { setActiveSlot, setSlotLevel, slotLevel } = await import('/src/ui/state/instrument.ts');
      const { setEngineSlotInputChannel } = await import('/src/ui/state/engine-store.ts');
      const { activeSlot } = await import('/src/ui/state/instrument-slots.ts');
      const { slotInputChannels } = await import('/src/ui/state/audio-devices.ts');
      const { toasts } = await import('/src/notify.ts');
      const { session } = await import('/src/ui/state/audio.ts');
      const native = window.__lf.native;
      const chain = platform.chain;
      const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
      const until = async (what, predicate) => {
        for (let i = 0; i < 100; i++) {
          if (predicate()) return;
          await pause(20);
        }
        throw new Error(`timed out waiting for ${what}`);
      };
      const lane = (i, state) => ({
        Lane: { frame: 0, lane: i, info: { state: i === 0 ? state : 'Empty', length: i === 0 && state !== 'Empty' ? MASTER : 0, armed: false, autoArmed: false, canUndo: false, canReverse: false, reversed: false, stopAt: null, fading: false, retakePass: 0 } },
      });
      let seq = 0;
      const feed = (state) =>
        native.emit({
          seq: ++seq,
          reset: true,
          events: [{ Transport: { frame: 0, master: state === 'Empty' ? 0 : MASTER, bpm: 120, locked: state !== 'Empty' } }, ...[0, 1, 2, 3, 4].map((i) => lane(i, state))],
          anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 },
          meter: { peak: [0, 0], clip: [false, false] },
        });
      feed('Playing');
      const pcm = Float32Array.from({ length: MASTER }, (_, i) => 0.25 * Math.sin((2 * Math.PI * 220 * i) / RATE));
      native.snapshotBytes = encodeSessionBytes(
        { rate: RATE, masterLengthFrames: MASTER, bpm: 120, tracks: [{ index: 0, frames: MASTER, reversed: false, state: 'Playing' }] },
        [pcm],
      ).buffer;

      // Each plugin unit loads with its own tone: the slot's file an import stored when no unit matched it,
      // else the token it parked under (the second amp's tone matches the first amp).
      const seat = async (slot, unit, spec, toneBytes) => {
        const stored = toneBytes ? await chain.importTone(slot, Uint8Array.from(toneBytes), spec.plugin) : null;
        await chain.add(slot, unit, spec, slotChain(slot).units.length, stored?.token ?? undefined);
      };
      await seat(0, 0x201, { kind: 'plugin', plugin: AMP }, tones.crunch);
      await seat(0, 0x202, { kind: 'echo', params: { echoLevel: 0.4 }, bypass: true });
      await seat(0, 0x203, { kind: 'plugin', plugin: AMP }, tones.clean);
      await seat(1, 0x301, { kind: 'plugin', plugin: LOOK }, tones.look);
      await seat(1, 0x302, { kind: 'reverb' });
      await until('both chains seated', () => slotChain(0).units.length === 3 && slotChain(1).units.length === 2 &&
        [...slotChain(0).units, ...slotChain(1).units].every((u) => u.state === 'seated'));
      // The player's level on slot A, the notes on slot B, and a non-default input pick on each.
      setSlotLevel(0, 0.7);
      setActiveSlot(1);
      await setEngineSlotInputChannel(0, 0);
      await setEngineSlotInputChannel(1, [2, 3]);
      await pause(50);

      const hex = (b) => (b ? [...b].map((x) => x.toString(16).padStart(2, '0')).join('') : null);
      const unpack = (zipBytes) => {
        const entries = parseZip(zipBytes);
        const json = JSON.parse(new TextDecoder().decode(entries.find((e) => e.name.endsWith('-session.json')).data));
        return { entries, json, byName: (name) => hex(entries.find((e) => e.name === name)?.data) };
      };
      native.chain.calls.length = 0;
      const bundle = await buildExportBundle(session);
      const { entries, json, byName } = unpack(bundle.zipBytes);
      const units = json.rig.slots.flatMap((s) => s.units);
      const exported = {
        calls: native.chain.calls.filter((c) => c[0] === 'takeTone').map((c) => c[1]),
        names: entries.map((e) => e.name.replace(bundle.base, '<base>')),
        rig: json.rig,
        plugins: json.plugins,
        chainIds: [slotChain(0).units.map((u) => u.id), slotChain(1).units.map((u) => u.id)],
        picks: slotInputChannels().slice(),
        levels: [slotLevel(0), slotLevel(1)],
        active: activeSlot(),
        states: Object.fromEntries(units.filter((u) => u.state).map((u) => [u.id, u.state.replace(bundle.base, '<base>')])),
        stored: Object.fromEntries(units.filter((u) => u.state).map((u) => [u.id, byName(u.state)])),
        mirrorBytes: (json.plugins ?? []).map((p) => byName(p.file)),
      };

      // Today's import takes the archive: its loops and the mirror's one tone per slot.
      feed('Empty');
      await pause(50);
      const imported = (await importSession(bundle.zipBytes, session)).map((t) => [t.slot, t.plugin.id, hex(t.bytes)]);

      // A take that throws, and a unit parked while its tone is taken: both left out, the export goes on.
      feed('Playing');
      await pause(50);
      const toastsBefore = new Set(toasts().map((t) => t.message));
      const take = chain.takeTone;
      chain.takeTone = async (unit) => {
        if (unit === 0x201) throw new Error('the plugin would not save');
        if (unit === 0x203) {
          const bytes = await take(unit);
          native.chain.park(unit, 'probe park');
          await until('the park reported', () => slotChain(0).units.find((u) => u.id === unit)?.state === 'failed');
          return bytes;
        }
        return take(unit);
      };
      const second = unpack((await buildExportBundle(session)).zipBytes);
      chain.takeTone = take;
      const failed = {
        states: second.json.rig.slots.flatMap((s) => s.units).filter((u) => u.state).map((u) => u.id),
        ids: second.json.rig.slots.map((s) => s.units.map((u) => u.id)),
        tones: second.entries.filter((e) => e.name.endsWith('.tone')).length,
        plugins: (second.json.plugins ?? []).map((p) => [p.slot, p.id]),
        newToasts: toasts().map((t) => t.message).filter((m) => !toastsBefore.has(m)),
      };
      return { exported, imported, failed };
    },
    {
      RATE, MASTER, AMP, LOOK,
      tones: SEEDED,
    },
  );
  const { exported, imported, failed } = rigOut;
  // What each unit was seeded with, independent of the `takeTone` the export calls.
  const hex = (b) => b.map((x) => x.toString(16).padStart(2, '0')).join('');
  const seeded = { 0x201: hex(SEEDED.crunch), 0x203: hex(SEEDED.clean), 0x301: hex(SEEDED.look) };
  console.log('chain export', JSON.stringify({ names: exported.names, rig: exported.rig, plugins: exported.plugins }));
  assert.deepEqual(exported.calls, [0x201, 0x203, 0x301], 'the export takes each plugin unit\'s tone fresh, in chain order');
  assert.deepEqual(exported.rig.slots.map((s) => s.units.map((u) => u.id)), exported.chainIds, 'the rig keeps each chain\'s order');
  assert.deepEqual(exported.picks, [0, [2, 3]], 'the picks the app\'s setter made');
  assert.deepEqual(exported.rig.slots.map((s) => [s.slot, s.input, s.volume]), [['A', 0, exported.levels[0]], ['B', [2, 3], exported.levels[1]]], 'each slot\'s input pick and level');
  assert.equal(exported.levels[0], 0.7, "slot A's level is the player's");
  assert.equal(exported.rig.noteTarget, 'B', 'the note target');
  assert.equal(exported.active, 1);
  const echo = exported.rig.slots[0].units[1];
  assert.deepEqual([echo.kind, echo.bypass, echo.params.echoLevel], ['echo', true, 0.4], 'a built-in with its bypass and params');
  assert.deepEqual(exported.states, { 0x201: '<base>-unit-513.tone', 0x203: '<base>-unit-515.tone', 0x301: '<base>-unit-769.tone' }, 'each plugin unit names its own entry');
  for (const id of [0x201, 0x203, 0x301]) assert.equal(exported.stored[id], seeded[id], `unit ${id}'s entry is the tone it was seeded with`);
  assert.notEqual(exported.stored[0x201], exported.stored[0x203], 'two instances of one plugin, two different tones');
  assert.ok(exported.stored[0x201] && exported.stored[0x203], 'both carry a tone');
  assert.equal(exported.names.filter((n) => n.endsWith('.tone')).length, 3, 'one entry per toned unit, no bytes twice');
  assert.deepEqual(exported.plugins.map((p) => [p.slot, p.id, p.name, p.file.replace(/^.*-unit-/, '')]),
    [['A', 'fake.amp', 'Fake Amp', '513.tone'], ['B', 'fake.lookahead', 'Fake Lookahead', '769.tone']], 'the mirror: the first toned unit per slot');
  assert.deepEqual(exported.mirrorBytes, [seeded[0x201], seeded[0x301]], 'pointing at that unit\'s entry');
  assert.deepEqual(imported, [[0, 'fake.amp', seeded[0x201]], [1, 'fake.lookahead', seeded[0x301]]], 'today\'s import accepts the archive, one tone per slot');

  assert.deepEqual(failed.ids, [[0x201, 0x202, 0x203], [0x301, 0x302]], 'a failed take keeps its unit in the rig, a parked one too');
  assert.deepEqual(failed.states, [0x301], 'only the untroubled unit carries a tone');
  assert.equal(failed.tones, 1, 'and only its entry is written');
  assert.deepEqual(failed.plugins, [['B', 'fake.lookahead']], 'the mirror names only what has a tone');
  assert.deepEqual(failed.newToasts, [
    'Could not add the settings of Fake Amp to the export. Export again to retry.',
    'Could not export the tone. The plugin changed while exporting; try again.',
  ], 'a toast for each');
  assert.equal(chainErrors(/\[slot-tones\] slot A, unit 513: Fake Amp's tone could not be saved/).length, 1, 'the failed take is logged');
  assert.equal(chainErrors(/\[slot-tones\] slot A, unit 515: Fake Amp changed while its tone was taken/).length, 1, 'the parked unit is logged');

  // A LATER unit replaced under its id (another plugin) while an EARLIER unit's tone is taken: the export
  // began with it as Fake Amp, so its take (Fake Lookahead's bytes) is left out, not stored under that identity.
  const replaced = await chainPage.evaluate(
    async ({ LOOK, look }) => {
      const { platform } = await import('/src/platform/index.ts');
      const { buildExportBundle } = await import('/src/session/export.ts');
      const { parseZip } = await import('/src/session/unzip.ts');
      const { slotChain } = await import('/src/ui/state/chain.ts');
      const { dismissToast, toasts } = await import('/src/notify.ts');
      const { session } = await import('/src/ui/state/audio.ts');
      const native = window.__lf.native;
      const chain = platform.chain;
      const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
      const until = async (what, predicate) => {
        for (let i = 0; i < 100; i++) {
          if (predicate()) return;
          await pause(20);
        }
        throw new Error(`timed out waiting for ${what}`);
      };
      const unitAt = (id) => slotChain(0).units.find((u) => u.id === id);
      native.chain.reseat(0x203);
      await until('the parked unit reseated', () => unitAt(0x203)?.state === 'seated');
      // Slot A's file for Fake Lookahead (no unit of it there): the replacement starts from it.
      await chain.importTone(0, Uint8Array.from(look), LOOK);
      // The same message stood from the case before, and a repeat only counts up on it: start clear.
      for (const t of toasts()) dismissToast(t.id);
      const take = chain.takeTone;
      chain.takeTone = async (unit) => {
        const bytes = await take(unit);
        if (unit === 0x201) {
          await chain.remove(0x203);
          await chain.add(0, 0x203, { kind: 'plugin', plugin: LOOK }, 2);
          await until('the replacement seated', () => unitAt(0x203)?.state === 'seated' && unitAt(0x203)?.plugin?.id === LOOK.id);
        }
        return bytes;
      };
      let zip;
      try {
        zip = (await buildExportBundle(session)).zipBytes;
      } finally {
        chain.takeTone = take;
      }
      const entries = parseZip(zip);
      const json = JSON.parse(new TextDecoder().decode(entries.find((e) => e.name.endsWith('-session.json')).data));
      return {
        ids: json.rig.slots.map((s) => s.units.map((u) => u.id)),
        states: json.rig.slots.flatMap((s) => s.units).filter((u) => u.state).map((u) => u.id),
        tones: entries.filter((e) => e.name.endsWith('.tone')).length,
        plugins: (json.plugins ?? []).map((p) => [p.slot, p.id, p.file.replace(/^.*-unit-/, '')]),
        newToasts: toasts().map((t) => t.message),
      };
    },
    { LOOK, look: SEEDED.look },
  );
  console.log('replaced during an earlier take', JSON.stringify(replaced));
  assert.deepEqual(replaced.ids, [[0x201, 0x202, 0x203], [0x301, 0x302]], 'the rig is the chain as the export began');
  assert.deepEqual(replaced.states, [0x201, 0x301], 'the unit replaced during an earlier take carries no tone');
  assert.equal(replaced.tones, 2, 'and no entry is written for it');
  assert.deepEqual(replaced.plugins, [['A', 'fake.amp', '513.tone'], ['B', 'fake.lookahead', '769.tone']], 'the mirror names only the untroubled units');
  assert.deepEqual(replaced.newToasts, ['Could not export the tone. The plugin changed while exporting; try again.'], 'one toast');
  assert.equal(chainErrors(/\[slot-tones\] slot A, unit 515: Fake Amp changed while its tone was taken/).length, 1, 'the replaced unit is logged');
});
