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
 * the native store, a real plugin or the Rust side: `pnpm native:tone-recall` does. On Linux (`__LF_JACK__`),
 * a tone of a VST2 or of a Windows installation says why it cannot come back, on the per-slot and the
 * per-unit path alike.
 *
 * With the chain drawn (the chain fake, `__lfChainFake`; `src/session/rig-archive.ts`): slot A holds two
 * instances of one plugin with different tones around an ECHO, slot B a plugin and a REVERB; the export
 * writes session.json's `rig` in each chain's order, with each slot's input pick (a channel, a pair), level and
 * the note target, and a tone entry per plugin unit equal to the tone that unit was seeded with (A's two
 * differ), named by its unit's `state`; its `plugins` mirror names the first toned unit per slot, and
 * `importSession` reads both the mirror's two tones and the rig's three by unit. A unit whose take throws, one parked while its
 * tone was taken, and one replaced by another plugin under its id while an earlier unit's tone was taken,
 * are left out of the tones (and the mirror) with a toast and a log line each, the export going on.
 *
 * The import with the chain drawn (`restoreSessionTones`, unit contract §8), each tone read back through the
 * fake's `takeTone`: a) the exported units, their live tones swapped, each take its own tone again by reload,
 * every token taken; a2) a pass-1 tone keeps its own unit even when it is the first of its plugin in chain
 * order; b) new units of the plugin take the tones in chain order; c) one unit for two exported instances
 * takes the first, the other token is forgotten, one toast; g) a unit removed and added again between its
 * tone's park and its reload answers `moved`, keeps its tone, its token is forgotten, the rest lands;
 * d) no unit of the plugin in the slot: the first instance's tone becomes the slot's file (the second is
 * never sent), one toast, and the next add starts from it; e) a v2-style archive (`plugins`, no rig) gives
 * the slot's one unit the list's tone, no unit hint; h) a chain host without tones (`caps.tones` off, the
 * plugin host's `importTone` stubbed): today's per-slot path, the chain host untouched. Cannot see the
 * native `importTone` or `reload` (`src-tauri/src/engine_io/chain_cmds.rs`).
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
    ['take 0', 'import 0 amp state 0', 'unload 0', 'load 0 amp', 'take 1', 'import 1 syn state 1', 'unload 1', 'load 1 syn'],
    'each tone goes to the host, and a slot holding its plugin reloads through the normal path, its own tone taken first',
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
    ['take 0', 'import 0 amp state 0', 'unload 0', 'load 0 amp', 'import 1 syn state 1'],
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
    const plugins = [
      ['clap', 'C:\\Plugins\\Amp.clap'],
      ['clap', '\\\\server\\share\\Amp.clap'],
      ['clap', '/usr/lib/clap/Amp.clap'],
      ['vst2', 'C:\\Plugins\\Amp.dll'],
    ].map(([format, path]) => ({ name: 'Amp', format, id: 'amp', path }));
    const noteOf = async (tones) => {
      for (const notice of toasts()) dismissToast(notice.id);
      await restoreSessionTones(tones);
      return toasts().at(-1)?.message;
    };
    const slots = [];
    for (const plugin of plugins) slots.push(await noteOf({ slots: [{ slot: 0, plugin, bytes: Uint8Array.of(1) }], units: [] }));
    // The JACK chain profile's per-unit import: no unit holds the plugin, so the host stores it as the slot's file.
    Object.defineProperty(platform.chain, 'available', { get: () => true, configurable: true });
    platform.chain.importTone = async () => ({ token: null, name: 'Amp', matches: [] });
    const units = [];
    for (const plugin of plugins) units.push(await noteOf({ slots: [], units: [{ slot: 0, unit: 7, plugin, bytes: Uint8Array.of(1) }] }));
    return { slots, units };
  });
  for (const [path, n] of [['per-slot', notices.slots], ['per-unit', notices.units]]) {
    assert.match(n[0], /settings for Amp are tied to its Windows installation/, `${path}: a Windows path`);
    assert.equal(n[1], n[0], `${path}: a Windows network share has the same limitation`);
    assert.equal(n[3], 'Slot A: Amp uses VST2. BleepLoop on Linux supports CLAP and VST3.', `${path}: a VST2`);
  }
  assert.match(notices.slots[2], /Load it there to hear the session's tone/, 'a local path still works on the next load');
  assert.match(notices.units[2], /Add it there to hear the session's tone/, 'per-unit: a local path still works on the next add');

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
        states: Object.fromEntries(units.filter((u) => u.state).map((u) => [u.id, u.state.replace(bundle.base, '<base>')])),
        stored: Object.fromEntries(units.filter((u) => u.state).map((u) => [u.id, byName(u.state)])),
        mirrorBytes: (json.plugins ?? []).map((p) => byName(p.file)),
      };

      // Today's import takes the archive: its loops and the mirror's one tone per slot.
      feed('Empty');
      await pause(50);
      const read = await importSession(bundle.zipBytes, session);
      const imported = read.slots.map((t) => [t.slot, t.plugin.id, hex(t.bytes)]);
      const importedUnits = read.units.map((t) => [t.slot, t.unit, t.plugin.id, hex(t.bytes)]);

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
      return { exported, imported, importedUnits, failed };
    },
    {
      RATE, MASTER, AMP, LOOK,
      tones: SEEDED,
    },
  );
  const { exported, imported, importedUnits, failed } = rigOut;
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
  assert.deepEqual(imported, [[0, 'fake.amp', seeded[0x201]], [1, 'fake.lookahead', seeded[0x301]]], 'the import reads the mirror, one tone per slot');
  assert.deepEqual(importedUnits, [[0, 0x201, 'fake.amp', seeded[0x201]], [0, 0x203, 'fake.amp', seeded[0x203]], [1, 0x301, 'fake.lookahead', seeded[0x301]]],
    'and the rig, one tone per plugin unit under its id, in chain order');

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
  // ── With the chain drawn: the import puts each tone back on a unit (`restoreSessionTones`, §8) ─────────
  const LEAD = tone(AMP, 'Fake Amp', 'lead, gain 6');
  const { page: importPage, consumeConsoleErrors: importErrors } = await open({
    init: (p) =>
      p.addInitScript(() => {
        window.__lfEngineFake = true;
        window.__lfChainFake = true;
      }),
  });
  const back = await importPage.evaluate(
    async ({ RATE, MASTER, AMP, LOOK, tones }) => {
      const { platform, encodeSessionBytes } = await import('/src/platform/index.ts');
      const { buildExportBundle } = await import('/src/session/export.ts');
      const { importSession } = await import('/src/session/import.ts');
      const { parseZip } = await import('/src/session/unzip.ts');
      const { makeZip } = await import('/src/session/zip.ts');
      const { slotChain } = await import('/src/ui/state/chain.ts');
      const { restoreSessionTones } = await import('/src/ui/state/slot-tones.ts');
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
      const lane = (i, state) => ({
        Lane: { frame: 0, lane: i, info: { state: i === 0 ? state : 'Empty', length: i === 0 && state !== 'Empty' ? MASTER : 0, armed: false, autoArmed: false, canUndo: false, canReverse: false, reversed: false, stopAt: null, fading: false, retakePass: 0 } },
      });
      // A scripted reset frame carries the chain (the fake adds it), so its seq is a `chains` seq: kept above
      // every frame the fake made, as the engine's one sequence is.
      let seq = 0;
      const feed = (state) =>
        native.emit({
          seq: (seq += 1_000_000),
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

      const hex = (b) => (b ? [...b].map((x) => x.toString(16).padStart(2, '0')).join('') : null);
      const unitIn = (slot, id) => slotChain(slot).units.find((u) => u.id === id);
      /** Add `unit` at the end of `slot`'s chain, loading `toneBytes` (parked) if given, else the slot's file. */
      const add = async (slot, unit, spec, toneBytes) => {
        const stored = toneBytes ? await chain.importTone(slot, Uint8Array.from(toneBytes), spec.plugin) : null;
        await chain.add(slot, unit, spec, slotChain(slot).units.length, stored?.token ?? undefined);
        await until(`unit ${unit} seated`, () => unitIn(slot, unit)?.state === 'seated');
      };
      const remove = async (slot, unit) => {
        await chain.remove(unit);
        await until(`unit ${unit} gone`, () => !unitIn(slot, unit));
      };
      /** Make a seated unit's live tone `toneBytes` (a reload with it parked), so the import must change it back. */
      const setTone = async (slot, unit, plugin, toneBytes) => {
        await pause(20);
        const { token } = await chain.importTone(slot, Uint8Array.from(toneBytes), plugin);
        const { chainsSeen } = await import('/src/ui/state/chain.ts');
        const answer = await chain.reload(unit, plugin, chainsSeen(), token);
        if (answer !== 'reloaded') throw new Error(`setting unit ${unit}'s tone answered ${answer}`);
        await until(`unit ${unit} back`, () => unitIn(slot, unit)?.state === 'seated' && unitIn(slot, unit)?.reloading !== true);
      };
      /** Each listed unit's live tone, as its take answers it (hex). */
      const live = async (...units) => Object.fromEntries(await Promise.all(units.map(async (u) => [u, hex(await chain.takeTone(u))])));
      const clearToasts = () => toasts().forEach((t) => dismissToast(t.id));
      /** One import of `zip` into empty lanes, its tones restored: the chain calls it made and the toasts it left. */
      const importOf = async (zip) => {
        feed('Empty');
        await pause(50);
        clearToasts();
        native.chain.calls.length = 0;
        await restoreSessionTones(await importSession(zip, session));
        await pause(50);
        const calls = native.chain.calls.filter((c) => c[0] !== 'takeTone').map(([m, ...a]) =>
          m === 'importTone' ? [m, a[0], a[2].id, ...a.slice(3)] : m === 'reload' ? [m, a[0], a[1].id, a[3]] : [m, ...a]);
        feed('Playing');
        await pause(50);
        return { calls, toasts: toasts().map((t) => t.message) };
      };

      // The rig the export writes: two Fake Amps in A with different tones around an ECHO, a lookahead in B.
      await add(0, 0x201, { kind: 'plugin', plugin: AMP }, tones.crunch);
      await add(0, 0x202, { kind: 'echo' });
      await add(0, 0x203, { kind: 'plugin', plugin: AMP }, tones.clean);
      await add(1, 0x301, { kind: 'plugin', plugin: LOOK }, tones.look);
      await pause(50);
      const bundle = await buildExportBundle(session);
      const ids = () => [slotChain(0).units.map((u) => u.id), slotChain(1).units.map((u) => u.id)];
      const out = {};

      // a) Pass 1: the same units, their live tones swapped: each takes its own exported tone back, by reload.
      await setTone(0, 0x201, AMP, tones.clean);
      await setTone(0, 0x203, AMP, tones.crunch);
      out.a = { before: await live(0x201, 0x203), ...(await importOf(bundle.zipBytes)), after: await live(0x201, 0x203, 0x301), ids: ids() };

      // a2) Pass 1 runs before pass 2: unit 0x201 replaced by 0x204 behind 0x203, so 0x203 is the first Fake
      // Amp in chain order; the tone of 0x201 must still leave 0x203 to its own tone.
      await remove(0, 0x201);
      await add(0, 0x204, { kind: 'plugin', plugin: AMP }, tones.lead);
      await setTone(0, 0x203, AMP, tones.lead);
      out.a2 = { ids: ids(), ...(await importOf(bundle.zipBytes)), after: await live(0x203, 0x204) };

      // b) Pass 2: both replaced by new units (new ids): the first exported tone to the first in chain order.
      await remove(0, 0x203);
      await remove(0, 0x204);
      await add(0, 0x205, { kind: 'plugin', plugin: AMP }, tones.lead);
      await add(0, 0x206, { kind: 'plugin', plugin: AMP }, tones.lead);
      out.b = { ids: ids(), ...(await importOf(bundle.zipBytes)), after: await live(0x205, 0x206) };

      // c) Duplicates: two instances exported, one held now: it takes the first, the other's token is dropped.
      await remove(0, 0x206);
      await setTone(0, 0x205, AMP, tones.lead);
      out.c = { ids: ids(), ...(await importOf(bundle.zipBytes)), after: await live(0x205) };

      // g) A unit removed and added again between its tone's park and its reload: `moved`, the token dropped,
      // the other unit's tone still lands.
      await add(0, 0x207, { kind: 'plugin', plugin: AMP }, tones.lead);
      await setTone(0, 0x205, AMP, tones.lead);
      const importTone = chain.importTone;
      let parks = 0;
      chain.importTone = async (...args) => {
        const answer = await importTone(...args);
        if (++parks === 2) {
          await remove(0, 0x207);
          await add(0, 0x207, { kind: 'plugin', plugin: AMP }, tones.lead);
        }
        return answer;
      };
      try {
        out.g = { ...(await importOf(bundle.zipBytes)), after: await live(0x205, 0x207), ids: ids() };
      } finally {
        chain.importTone = importTone;
      }

      // f) A reload that fails (the native host refuses a plugin whose bundle moved): one error toast names
      // the plugin and slot, its token is dropped, the unit keeps its old tone, and the other units still
      // take theirs.
      await setTone(0, 0x205, AMP, tones.lead);
      native.chain.failures.set(0x207, 'the plugin bundle moved');
      out.f = { ...(await importOf(bundle.zipBytes)), kinds: toasts().map((t) => t.kind), after: await live(0x205, 0x207, 0x301), ids: ids() };

      // d) No Fake Amp left in A: the first instance's tone becomes the slot's file (the last removed held
      // `lead`), the second is not sent; one toast; the next Fake Amp added there starts from it.
      await remove(0, 0x205);
      await remove(0, 0x207);
      const d = await importOf(bundle.zipBytes);
      await add(0, 0x208, { kind: 'plugin', plugin: AMP });
      out.d = { ...d, ids: ids(), added: await live(0x208) };

      // e) A v2-style archive (the `plugins` list, no rig) with the chain drawn: the slot's one Fake Amp gets
      // the list's tone (the mirror: the first instance's), with no unit hint.
      await setTone(0, 0x208, AMP, tones.lead);
      const entries = parseZip(bundle.zipBytes);
      const jsonEntry = entries.find((e) => e.name.endsWith('-session.json'));
      const json = JSON.parse(new TextDecoder().decode(jsonEntry.data));
      delete json.rig;
      json.formatVersion = 2;
      // A v2 stem is mono PCM16 (the session's channels say so); v3's Float32 pair is refused under v2.
      const { decodeWav, encodeWav } = await import('/src/session/wav.ts');
      for (const t of json.tracks) {
        const e = entries.find((x) => x.name === t.file);
        e.data = encodeWav([decodeWav(e.data).channels[0]], RATE, 'pcm16');
        t.channels = 1;
      }
      jsonEntry.data = new TextEncoder().encode(JSON.stringify(json));
      const v2 = makeZip(entries);
      out.e = { plugins: json.plugins.map((p) => [p.slot, p.id]), ...(await importOf(v2)), after: await live(0x208, 0x301) };

      // i) UNDO on that import's toast: the slot plays the settings it had, its chain in the same order. A sound
      // that cannot be kept is not replaced: the import leaves the player's settings alone and says so.
      const kinds = () => slotChain(0).units.map((u) => [u.kind, u.state]);
      const order = kinds();
      const back = toasts().find((t) => t.action?.label === 'UNDO');
      back.action.run();
      await until('the old sound back', () => !slotChain(0).units.some((u) => u.id === 0x208) && kinds().length === order.length && kinds().every(([, state]) => state === 'seated'));
      const amp = () => slotChain(0).units.find((u) => u.kind === 'plugin').id;
      const takeTone = chain.takeTone;
      out.i = { order, undone: kinds(), tone: hex(await takeTone(amp())) };
      chain.takeTone = async () => null;
      try {
        out.i.refused = (await importOf(v2)).toasts;
      } finally {
        chain.takeTone = takeTone;
      }
      out.i.kept = hex(await takeTone(amp()));
      await remove(0, amp());
      await add(0, 0x208, { kind: 'plugin', plugin: AMP });

      // h) A chain host without tones: today's per-slot path over `plugins`, the chain untouched.
      await setTone(0, 0x208, AMP, tones.lead);
      const caps = chain.caps;
      const slotImports = [];
      const hostImport = platform.pluginHost.importTone;
      chain.caps = { ...caps, tones: false };
      platform.pluginHost.importTone = async (slot, _bytes, plugin) => {
        slotImports.push([slot, plugin.id]);
        return { ...plugin, name: plugin.id === AMP.id ? 'Fake Amp' : 'Fake Lookahead', reloadToken: null };
      };
      try {
        out.h = { ...(await importOf(bundle.zipBytes)), slotImports, after: await live(0x208) };
      } finally {
        chain.caps = caps;
        platform.pluginHost.importTone = hostImport;
      }
      return out;
    },
    { RATE, MASTER, AMP, LOOK, tones: { ...SEEDED, lead: LEAD } },
  );
  const h = (b) => b.map((x) => x.toString(16).padStart(2, '0')).join('');
  const CRUNCH = h(SEEDED.crunch), CLEAN = h(SEEDED.clean), LOOKED = h(SEEDED.look), LEADED = h(LEAD);
  const reloads = (r) => r.calls.filter((c) => c[0] === 'reload').map((c) => c[1]);
  const forgets = (r) => r.calls.filter((c) => c[0] === 'forgetTone').map((c) => c[1]);
  const parks = (r) => r.calls.filter((c) => c[0] === 'importTone');
  console.log('chain import', JSON.stringify(back));

  // a) pass 1
  assert.deepEqual(back.a.before, { 0x201: CLEAN, 0x203: CRUNCH }, 'a) the live tones differ from the exported ones before the import');
  assert.deepEqual(parks(back.a).map((c) => [c[1], c[2], c[3]]), [[0, 'fake.amp', 0x201], [0, 'fake.amp', 0x203], [1, 'fake.lookahead', 0x301]], 'a) each unit tone is parked with its unit as the hint, in archive order');
  assert.deepEqual(back.a.after, { 0x201: CRUNCH, 0x203: CLEAN, 0x301: LOOKED }, 'a) each unit has its own exported tone again, by id');
  assert.deepEqual(reloads(back.a), [0x201, 0x203, 0x301], 'a) through a reload of each');
  assert.deepEqual(forgets(back.a), [], 'a) every token taken, none to drop');
  assert.deepEqual(back.a.ids, [[0x201, 0x202, 0x203], [0x301]], 'a) the rig is never swapped');
  const REPLACED = "This session's settings for Fake Amp replaced yours in slot A.";
  assert.deepEqual(back.a.toasts, [REPLACED], 'a) one toast for the slot whose settings differed, none for the one that already had them');
  // a2) pass 1 before pass 2
  assert.deepEqual(back.a2.ids[0], [0x202, 0x203, 0x204], 'a2) 0x203 is the first Fake Amp in chain order');
  assert.deepEqual(back.a2.after, { 0x203: CLEAN, 0x204: CRUNCH }, 'a2) 0x203 keeps its own tone, and the replaced unit\'s tone goes to the other');
  // b) pass 2
  assert.deepEqual(back.b.ids[0], [0x202, 0x205, 0x206]);
  assert.deepEqual(back.b.after, { 0x205: CRUNCH, 0x206: CLEAN }, 'b) new units: the first exported tone to the first in chain order, the second to the second');
  assert.deepEqual(reloads(back.b), [0x205, 0x206, 0x301], 'b) by reload');
  // c) duplicates
  assert.deepEqual(back.c.ids[0], [0x202, 0x205]);
  assert.deepEqual(back.c.after, { 0x205: CRUNCH }, 'c) the one Fake Amp takes the first instance\'s tone');
  assert.equal(forgets(back.c).length, 1, 'c) the other token is dropped');
  assert.ok(!back.c.calls.some((c) => c[0] === 'reload' && c[3] === forgets(back.c)[0]), 'c) and it is not the one reloaded');
  assert.deepEqual(back.c.toasts, [REPLACED, 'Slot A: this session had 2 instances of Fake Amp, and this rig holds 1. The settings of 1 were left out.'], 'c) a toast says what was left out');
  // g) moved
  assert.deepEqual(back.g.after, { 0x205: CRUNCH, 0x207: LEADED }, 'g) the re-added unit keeps its tone (moved); the other still takes its own');
  assert.deepEqual(reloads(back.g), [0x205, 0x207, 0x301], 'g) both reloads were asked');
  assert.equal(forgets(back.g).length, 1, 'g) the moved token is dropped');
  assert.deepEqual(back.g.toasts, [REPLACED], 'g) no toast for the unit that moved');
  assert.deepEqual(back.g.ids, [[0x202, 0x205, 0x207], [0x301]], 'g) nothing else disturbed');
  // f) a reload that fails
  assert.deepEqual(reloads(back.f), [0x205, 0x207, 0x301], 'f) every reload was asked');
  assert.deepEqual(back.f.toasts, ['Could not apply the session\'s settings for Fake Amp in slot A. Set it up again by hand.', REPLACED], 'f) one toast names the plugin and slot whose reload failed');
  assert.deepEqual(back.f.kinds, ['error', 'note'], 'f) as an error');
  assert.deepEqual(back.f.after, { 0x205: CRUNCH, 0x207: LEADED, 0x301: LOOKED }, 'f) the failed unit keeps its old tone; the others take theirs');
  assert.deepEqual(forgets(back.f), [back.f.calls.find((c) => c[0] === 'reload' && c[1] === 0x207)[3]], 'f) the failed reload\'s token is dropped, and only it');
  assert.deepEqual(back.f.ids, [[0x202, 0x205, 0x207], [0x301]], 'f) nothing else disturbed');
  assert.equal(importErrors(/\[slot-tones\] slot A, unit 519: Fake Amp did not come back/).length, 1, 'f) the failure is logged');
  // d) missing plugin
  assert.deepEqual(parks(back.d).map((c) => [c[1], c[2], c[3]]), [[0, 'fake.amp', 0x201], [1, 'fake.lookahead', 0x301]], 'd) the first instance is stored as the slot file, the second never sent');
  assert.deepEqual(reloads(back.d), [0x301], 'd) slot B still takes its tone');
  assert.deepEqual(back.d.toasts, ['This session used 2 instances of Fake Amp in slot A. Add it there to hear the first one\'s tone; the settings of the other one were left out.'], 'd) one toast');
  assert.deepEqual(back.d.added, { 0x208: CRUNCH }, 'd) the next Fake Amp added there starts from the first instance\'s tone');
  // e) v2-style
  assert.deepEqual(back.e.plugins, [['A', 'fake.amp'], ['B', 'fake.lookahead']]);
  assert.deepEqual(parks(back.e).map((c) => c.length), [3, 3], 'e) the list\'s tones are parked with no unit hint');
  assert.deepEqual(back.e.after, { 0x208: CRUNCH, 0x301: LOOKED }, 'e) the slot\'s one Fake Amp gets the list\'s tone');
  // i) the way back
  assert.deepEqual(back.i.undone, back.i.order, 'i) UNDO brings the same chain back');
  assert.equal(back.i.tone, LEADED, 'i) with the settings the import replaced');
  assert.equal(back.i.refused[0], "Kept your settings for Fake Amp in slot A. The session's were left out: yours could not be saved first.", 'i) nothing is replaced that cannot come back');
  assert.equal(back.i.kept, LEADED, 'i) and the settings stay');
  assert.equal(importErrors(/\[slot-tones\] slot [AB]: the sound there could not be kept/).length, 2, 'i) each slot logged once');
  // h) a chain host without tones
  assert.deepEqual(back.h.slotImports, [[0, 'fake.amp'], [1, 'fake.lookahead']], 'h) chain tones off: today\'s per-slot import over the plugins list');
  assert.deepEqual(parks(back.h), [], 'h) and nothing reaches the chain host\'s importTone');
  assert.deepEqual(back.h.after, { 0x208: LEADED }, 'h) the chain\'s unit is untouched');
  assert.ok(back.h.toasts.includes('This session used Fake Amp in slot A. Load it there to hear the session\'s tone.'), `h) today's toast: ${JSON.stringify(back.h.toasts)}`);
  assert.deepEqual(importErrors(/\[slot-tones\]/), [], 'no tone error logged on the chain import');
});
