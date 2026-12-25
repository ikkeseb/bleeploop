/**
 * A slot is its own input, on the web engine fake (`src/platform/host.web.ts`, the engine-seam pattern) with
 * the desktop app's device settings over a scripted input list (`window.__lfDesktop`). Both chains stay
 * empty, so each slot plays its input dry. Drives the real slot line and asserts what the fake engine got:
 *
 * - boot: a saved global input channel (from before the per-slot pick) seeds both slots: the device opens
 *   with it for each, and each slot's input pick shows it;
 * - both slots live at once on different inputs: each input pick switches its slot's channel, and going live
 *   on one never takes the other off; the picks survive a reload;
 * - a pair is offered beside the single inputs, sent and saved as [left, right];
 * - a slot's pick stays the one the player asked for on a device that lacks it (an open whose status
 *   reads auto for it, a device the owner reopened on, a prune with a device running or none): saved and
 *   asked for again by the next open, the slot's window naming it with the input the slot reads instead
 *   ("In 4 · In 2"), Auto kept plain, judged from the status alone (a headset no device list names
 *   yet, a four-input endpoint whose stream still reads auto; a pick the stream reads shows plain, and
 *   so does a pick whose switch the status has not answered);
 * - an input device change and a vanished device reset the picks, in storage, on screen and in the reopen: to
 *   Auto, and on a fresh install to its default (slot A on In 1, slot B Auto).
 *
 * The rows' layout and the slot's level: `chain-ui`. Cannot see the native engine, the Rust device side (a
 * channel the device lacks) or anything audible. Run: pnpm probe slot-sources
 */
import assert from 'node:assert/strict';
import { probe } from '../harness/probe.ts';

const FAKE = { id: 'fake-in', name: 'Fake input', channels: 4 };
const OTHER = { id: 'other', name: 'Other input', channels: 2 };

await probe(async ({ browser, open }) => {
  /** A page of its own over the saved device settings `saved`, booted on a fresh engine; its input list is
   * `window.__inputs`. */
  const start = async (saved, options = {}) => {
    const context = await browser.newContext();
    const { page } = await open({
      ...options,
      context,
      viewport: { width: 1280, height: 800 },
      init: (p) => p.addInitScript(([inputs, devices]) => {
        window.__lfEngineFake = true;
        window.__inputs = inputs;
        window.__lfDesktop = ({ pluginHost }) => { pluginHost.listInputDevices = async () => window.__inputs; };
        if (devices && !localStorage.getItem('lf.audioDevices')) localStorage.setItem('lf.audioDevices', devices);
      }, [[FAKE], saved ? JSON.stringify(saved) : null]),
    });
    page.setDefaultTimeout(5000);
    const boot = async () => {
      await page.waitForFunction(() => window.__lf?.native.opened.length > 0);
      await page.evaluate(() => window.__lf.native.emit({ seq: 1, reset: true, settings: [], events: [] }));
    };
    await boot();
    const input = (letter) => page.getByRole('combobox', { name: `Input for slot ${letter}`, exact: true });
    return {
      page,
      boot,
      input,
      close: () => context.close(),
      live: (letter, pressed) => page.getByRole('button', { name: `Live input for slot ${letter}`, exact: true, pressed }),
      saved: () => page.evaluate(() => JSON.parse(localStorage.getItem('lf.audioDevices') ?? '{}').slotInputChannels ?? null),
      /** The channels every device open asked for. */
      opens: () => page.evaluate(() => window.__lf.native.opened.map((o) => o.inputChannels)),
      /** Pick `value` in slot `letter`'s input window; answers what reached the engine. */
      pick: async (letter, value) => {
        const n = await page.evaluate(() => window.__lf.native.slotInputChannels.length);
        await input(letter).selectOption(value);
        await page.waitForFunction((k) => window.__lf.native.slotInputChannels.length > k, n);
        return page.evaluate(() => window.__lf.native.slotInputChannels.at(-1));
      },
    };
  };
  /** Pick the other input device in Audio Settings; resolves once the device reopened on it. */
  const changeDevice = async ({ page, opens }) => {
    await page.evaluate((inputs) => { window.__inputs = inputs; window.__lf.ui.openSettings(); }, [FAKE, OTHER]);
    await page.waitForFunction(() => document.querySelectorAll('[aria-label="Audio input device"] option').length === 3);
    const n = (await opens()).length;
    await page.getByRole('combobox', { name: 'Audio input device', exact: true }).selectOption('other');
    await page.waitForFunction((k) => window.__lf.native.opened.length > k, n);
    await page.evaluate(() => window.__lf.ui.closeSettings());
  };
  /** Prune a saved input device that is gone, over the picks `picks`. */
  const vanish = ({ page }, picks) => page.evaluate(async ([picks, inputs]) => {
    const devices = await import('/src/ui/state/audio-devices.ts');
    const { writeAudioDeviceSettings, readAudioDeviceSettings } = await import('/src/ui/state/audio-settings.ts');
    writeAudioDeviceSettings({ inputDeviceId: 'other' });
    devices.saveSlotInputChannels(picks);
    window.__inputs = inputs;
    await devices.refreshAndPruneDevices();
    return { saved: readAudioDeviceSettings().slotInputChannels, shown: devices.slotInputChannels() };
  }, [picks, [FAKE]]);

  // ── A saved global channel (input 2) from before the per-slot pick ───────────────────────────────────
  {
    const a = await start({ inputChannel: '1' });
    assert.deepEqual(await a.opens(), [[1, 1]], 'the saved global channel opens both slots on input 2');
    assert.deepEqual([await a.input('A').inputValue(), await a.input('B').inputValue()], ['1', '1'], 'and each slot shows it');

    // Both slots live, each on its own input.
    assert.deepEqual([await a.pick('A', '0'), await a.pick('B', '2')], [[0, 0], [1, 2]], 'each input pick switches its own slot');
    const from = await a.page.evaluate(() => window.__lf.native.sent.length);
    for (const letter of ['A', 'B']) {
      await a.live(letter, false).click();
      await a.live(letter, true).waitFor();
    }
    assert.deepEqual(
      await a.page.evaluate((n) => window.__lf.native.sent.slice(n).filter((c) => c.SetSlotLive || c.Action?.Toggle?.Live !== undefined), from),
      [{ Action: { Toggle: { Live: 0 } } }, { Action: { Toggle: { Live: 1 } } }],
      'going live on slot B leaves slot A live: each press toggles its own slot',
    );
    assert.equal(await a.live('A', true).count(), 1);

    await a.page.reload();
    await a.boot();
    assert.deepEqual((await a.opens()).at(-1), [0, 2], 'the input picks reopen with the device');
    assert.deepEqual([await a.input('A').inputValue(), await a.input('B').inputValue()], ['0', '2']);
    await a.close();
  }

  // ── A pick the device lacks ──────────────────────────────────────────────────────────────────────────
  {
    const a = await start();
    const { page: p, saved } = a;
    await a.pick('B', '1');
    // A pair (unit contract §7): offered beside the single inputs, sent and saved as [left, right].
    assert.deepEqual(await a.pick('A', '0+1'), [0, [0, 1]], 'a pair pick reaches the engine as [left, right]');
    assert.deepEqual(await saved(), [[0, 1], 1], 'and is saved in the same shape');
    assert.equal(await p.locator('.slot__inval').first().textContent(), 'In 1+2', 'the window names the pair');
    await a.pick('A', '3');

    // 1a. A reopen on a device with two inputs, whose status says slot A reads input 2: it lacks input 4.
    const shownIn = (slot) => p.locator('.slot__inval').nth(slot - 1).textContent();
    await p.evaluate(async () => {
      window.__inputs = [
        { id: 'fake-in', name: 'Fake input', channels: 4 }, { id: 'small', name: 'Small input', channels: 2 }, { id: 'mono', name: 'Mono input', channels: 1 }];
      await (await import('/src/ui/state/audio-devices.ts')).refreshInputDevices();
      const native = window.__lf.native;
      const real = native.open;
      native.open = async (request, force) => ({ ...(await real.call(native, request, force)), inputName: 'Small input', inputChannels: [1, 1] });
      await (await import('/src/ui/state/engine-store.ts')).openEngineDevice();
      native.open = real;
    });
    assert.deepEqual(await saved(), [3, 1], 'a pick the device lacks stays saved as the player asked');
    assert.equal(await a.input('A').inputValue(), '3', "and stays the select's value");
    assert.equal(await shownIn(1), 'In 4 · In 2', 'the window names the pick and the input the slot reads instead');
    assert.equal(await shownIn(2), 'In 2', 'a pick the device has reads plain');
    const autoText = (slot, text) => p.waitForFunction(([s, t]) =>
      document.querySelector(`[aria-label="Input for slot ${'AB'[s - 1]}"] option[value=""]`)?.textContent === t, [slot, text], { timeout: 2000 })
      .then(() => true, () => false);
    assert.ok(await autoText(1, 'Auto'), 'a slot with a pick of its own keeps Auto plain, its window names what it reads');
    // The next open asks for the pick again: the four-input device reads it.
    await p.evaluate(async () => void (await (await import('/src/ui/state/engine-store.ts')).openEngineDevice()));
    assert.deepEqual((await a.opens()).at(-1), [3, 1], 'the next open asks for the saved pick');
    assert.equal(await shownIn(1), 'In 4', 'and a device that has it reads it again');
    // 1b. The owner reopened on another device (a fallback) with one input: each slot reads input 1.
    await p.evaluate(() => window.__lf.native.emit({ seq: 2, reset: false, events: [], status: {
      backend: 'Wasapi', sampleRate: 48000, block: 256, inputName: 'Mono input', outputName: 'Fake output',
      alignFrames: 0, inputFrames: 0, inputOpen: true, inputChannels: [0, 0], inputRequests: [3, 1] } }));
    const shows = (slot, text) => p.waitForFunction(([s, t]) => document.querySelectorAll('.slot__inval')[s - 1]?.textContent === t, [slot, text], { timeout: 2000 });
    await shows(2, 'In 2 · In 1');
    assert.deepEqual(await saved(), [3, 1], 'a device the owner reopened on keeps the picks');
    assert.equal(await shownIn(1), 'In 4 · In 1');
    assert.equal(await a.input('B').inputValue(), '1');
    assert.ok(await autoText(2, 'Auto'), 'Auto stays plain beside a pick of its own');
    // The fallback is the status's: what it reads against the pick it answers, whatever the device list.
    // Windows moved the default to a headset plugged in since the list was read (it names none).
    const status = (seq, inputName, inputChannels, inputRequests) => p.evaluate((st) => window.__lf.native.emit({ seq: st.seq, reset: false, events: [], status: {
      backend: 'Wasapi', sampleRate: 48000, block: 256, outputName: 'Fake output', alignFrames: 0, inputFrames: 0, inputOpen: true, ...st.s } }),
    { seq, s: { inputName, inputChannels, inputRequests } });
    await status(3, 'USB headset', [0, 0], [3, 1]);
    await shows(1, 'In 4 · In 1');
    assert.equal(await shownIn(2), 'In 2 · In 1', 'a headset the list does not name shows each fallback');
    // Moved to the four-input device at another rate: the stream that opened on two plays on and reads auto.
    await status(4, 'Fake input', [1, 1], [3, 1]);
    await shows(1, 'In 4 · In 2');
    assert.equal(await shownIn(2), 'In 2', 'a pick the stream reads shows plain, never "In 2 · In 2"');
    // A switch whose status is not in yet (it answers the pick before): the new pick shows plain.
    await status(5, 'Fake input', [1, 1], [2, 1]);
    await shows(1, 'In 4');
    // 1c. An input device change in Audio Settings resets both picks (back on the four-input device first).
    await status(6, 'Fake input', [1, 1], [3, 1]);
    await a.pick('A', '2');
    await changeDevice(a);
    assert.deepEqual(await saved(), [null, null], 'an input device change resets both picks');
    assert.deepEqual((await a.opens()).at(-1), [null, null], 'and the reopen asks for auto');
    // 1d. The prune with a device running: a pick past the saved device's inputs (two) stays; a vanished
    // device resets both.
    const kept = await p.evaluate(async () => {
      const devices = await import('/src/ui/state/audio-devices.ts');
      const { engineDevice } = await import('/src/ui/state/engine-store.ts');
      const { writeAudioDeviceSettings, readAudioDeviceSettings } = await import('/src/ui/state/audio-settings.ts');
      writeAudioDeviceSettings({ inputDeviceId: 'other' });
      devices.saveSlotInputChannels([3, 1]);
      await devices.refreshAndPruneDevices();
      return engineDevice() ? readAudioDeviceSettings().slotInputChannels : 'no device runs';
    });
    assert.deepEqual(kept, [3, 1], "no prune drops a pick past the running device's inputs");
    assert.deepEqual(await vanish(a, [1, 0]), { saved: [null, null], shown: [null, null] }, 'a vanished device resets both');
    await a.close();
  }

  // ── A fresh install: a reset of the picks goes to its default (slot A on In 1), not to Auto ──────────
  {
    const a = await start(null, { firstLaunch: true });
    assert.deepEqual(await a.opens(), [[0, null]], 'a fresh install opens slot A on input 1, slot B on auto');
    await changeDevice(a);
    assert.deepEqual(await a.saved(), [0, null], 'an input device change on a fresh install keeps slot A on input 1');
    assert.deepEqual((await a.opens()).at(-1), [0, null], 'and the reopen asks for input 1 on slot A, auto on slot B');
    assert.deepEqual(await vanish(a, [1, 0]), { saved: [0, null], shown: [0, null] }, 'a vanished input device on a fresh install resets the picks to slot A on input 1');
    await a.close();
  }
});
