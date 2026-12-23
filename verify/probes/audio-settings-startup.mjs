/**
 * The real startup and settings orchestration (`bootEngine` in `src/app/boot.ts`,
 * `src/ui/state/audio-devices.ts`) on the web engine fake (`src/platform/host.web.ts`, the engine-seam
 * pattern) with an instrumented plugin host installed before the app boots (host.web.ts served with
 * `available: true`):
 *
 * - the saved buffer size and driver choice reach the engine's device open before plugins become
 *   selectable, and a manual rescan made while the host starts does not bypass startup;
 * - the last of two buffer picks is the one shown and saved;
 * - on WASAPI with ASIO offered and off, DEVICE's ASIO row says what the box does and what runs
 *   (`off · WASAPI runs`) at the other rows' height, and the Sample rate, one option under WASAPI, is a
 *   read-out (the select's box, disabled, no caret, the legend's colour) while the Buffer stays a pick;
 *   the rail's DIAGNOSTICS claims audio only (`audio ok`); PLUGINS with no plugin says what to do;
 * - while a lane counts in or records, the controls that reopen the device are disabled, a line says why
 *   and a buffer change forced through opens nothing; Share stays live; when the take ends a buffer pick
 *   opens the device again;
 * - under ASIO the input and output device selects are disabled and name the ASIO device, and a slot's
 *   input pick offers the ASIO device's inputs; pruning an unplugged Windows endpoint leaves the slots'
 *   input picks alone; a pair saved on a device with more inputs goes to the startup open as saved and
 *   stays saved (the slot's window that names it with its fallback: `slot-sources`);
 * - a startup whose plugin host fails says so, leaves native selection closed and a following manual
 *   scan does nothing.
 *
 * Cannot see the native host, the engine or a driver. logs/layout/audio-settings.png shows the panel.
 * Run: pnpm probe audio-settings-startup
 */
import { probe } from '../harness/probe.ts';
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';

/** Runs before the app: this launch's host, which logs its calls, holds `init` until `releaseInit()`
 * and fails it when `window.__startupFail` is set. */
function installHost() {
  const calls = [];
  let releaseInit = () => {};
  window.__startup = { calls, picks: [], releaseInit: () => releaseInit() };
  window.__startupHost = {
    init: () => {
      calls.push('init');
      if (window.__startupFail) return Promise.reject(new Error('Injected failed startup'));
      return new Promise((resolve) => (releaseInit = resolve));
    },
    listLoaded: async () => [],
    listInputDevices: async () => [],
    listOutputDevices: async () => [],
    asioStatus: async () => ({ status: 'ready', detail: '' }),
    asioProbe: async () => ({ status: 'ready', detail: '' }),
    asioDeviceInfo: async () => ({ name: 'Probe ASIO', inputChannels: 4, outputChannels: 2, bufferMin: null, bufferMax: null }),
    scanPlugins: async () => { calls.push('scan'); return []; },
  };
}

/** Serve host.web.ts with the plugin host on, this launch's host methods over it and the engine
 * fake's device open logged in the same call list. */
const serveHost = (p) => p.route('**/src/platform/host.web.ts', async (route) => {
  const response = await route.fetch();
  const body = (await response.text()).replace('available: false', 'available: true') + `
Object.assign(webPluginHost, window.__startupHost ?? {});
const __probeOpen = webEngineFake.open;
webEngineFake.open = (request, force) => {
  window.__startup?.calls.push('open:' + request.backend + ':' + request.buffer);
  window.__startup?.picks.push(JSON.stringify(request.inputChannels));
  return __probeOpen(request, force);
};
`;
  await route.fulfill({ response, body });
});

await probe(async ({ open }) => {
  const { page } = await open({
    viewport: { width: 960, height: 600 },
    init: async (p) => {
      await serveHost(p);
      await p.addInitScript(() => {
        window.__lfEngineFake = true;
        localStorage.setItem('lf.audioDevices', JSON.stringify({ bufferFrames: 128, asioEnabled: false }));
      });
      await p.addInitScript(installHost);
    },
  });
  await page.waitForFunction(() => window.__startup.calls.includes('init'), undefined, { timeout: 10000 });
  const result = await page.evaluate(async () => {
    const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
    const instrument = await import('/src/ui/state/instrument.ts');
    const settings = await import('/src/ui/state/audio-devices.ts');
    const { readAudioDeviceSettings, writeAudioDeviceSettings } = await import('/src/ui/state/audio-settings.ts');
    const { calls } = window.__startup;
    await window.__lf.scanForPlugins(); // A manual rescan while the host starts must not bypass startup.
    const earlyScan = calls.includes('scan');
    window.__startup.releaseInit();
    const deadline = Date.now() + 10000;
    while (!instrument.nativeHostReady() || instrument.scanning() || !calls.includes('scan')) {
      if (Date.now() > deadline) throw new Error('native host boot did not finish');
      await pause(20);
    }
    const startup = [...calls];

    await Promise.all([settings.setBufferSize(64), settings.setBufferSize(256)]);
    const final = { shown: settings.bufferFrames(), saved: readAudioDeviceSettings().bufferFrames };

    window.__lf.ui.openSettings('device');
    await pause(100);
    const rowOf = (label) => document.querySelector(`[aria-label="${label}"]`).closest('.audio-settings__row');
    const rate = document.querySelector('[aria-label="Sample rate"]');
    const buffer = document.querySelector('[aria-label="Buffer size in frames"]');
    const wasapiUi = {
      word: document.querySelector('.audio-settings__toggle-text')?.textContent ?? null,
      asioRow: rowOf('Use ASIO low-latency audio').getBoundingClientRect().height,
      bufferRow: rowOf('Buffer size in frames').getBoundingClientRect().height,
      rate: {
        options: rate.options.length,
        disabled: rate.disabled,
        caret: getComputedStyle(rate).backgroundImage,
        height: rate.getBoundingClientRect().height,
        color: getComputedStyle(rate).color,
      },
      buffer: {
        disabled: buffer.disabled,
        caret: getComputedStyle(buffer).backgroundImage !== 'none',
        height: buffer.getBoundingClientRect().height,
        color: getComputedStyle(buffer).color,
      },
      rail: Object.fromEntries([...document.querySelectorAll('.audio-settings__tab')].map((t) => [t.id.replace('lf-settings-tab-', ''), t.querySelector('.audio-settings__tab-state').textContent])),
    };
    window.__lf.ui.openSettings('plugins');
    await pause(60);
    wasapiUi.pluginsHint = document.querySelector('#lf-settings-plugins .audio-settings__hint')?.textContent.trim() ?? null;

    window.__lf.ui.openSettings('device');
    await pause(60);
    const control = (label) => document.querySelector(`[aria-label="${label}"]`);
    const setLane = (seq, state, armed) =>
      window.__lf.native.emit({ seq, reset: false, events: [{ Lane: { frame: 0, lane: 0, info: {
        state, length: 0, armed, autoArmed: false, canUndo: false, canReverse: false, reversed: false, stopAt: null, fading: false, retakePass: 0,
      } } }] });
    const pickBuffer = async (frames) => {
      const from = calls.length;
      control('Buffer size in frames').value = frames;
      control('Buffer size in frames').dispatchEvent(new Event('change', { bubbles: true }));
      await pause(150);
      return calls.slice(from).filter((c) => c.startsWith('open:'));
    };
    const lockable = ['Use ASIO low-latency audio', 'Buffer size in frames', 'Audio input device', 'Output device', 'Share output device'];
    const devicePage = () => ({
      disabled: lockable.filter((label) => control(label).disabled),
      why: [...document.querySelectorAll('#lf-settings-device .audio-settings__hint')].map((h) => h.textContent.trim()).filter((t) => /take is recording/.test(t)).length,
    });
    const take = {};
    setLane(1, 'Recording', true);
    await pause(30);
    take.countIn = devicePage();
    setLane(2, 'Recording', false);
    await pause(30);
    take.recording = devicePage();
    take.opened = await pickBuffer('512');
    take.shown = control('Buffer size in frames').value;
    setLane(3, 'Empty', false);
    await pause(30);
    take.ended = devicePage();
    take.reopened = await pickBuffer('512');
    window.__lf.ui.closeSettings();

    await settings.setAsioEnabled(true);
    // As the ASIO box does: the device reopens, on ASIO (a slot's input pick counts the backend that runs).
    await (await import('/src/ui/state/engine-store.ts')).openEngineDevice();
    writeAudioDeviceSettings({ inputDeviceId: 'unplugged-windows-endpoint', inputChannel: '1' });
    settings.saveSlotInputChannels([1, null]);
    await settings.refreshAndPruneDevices();
    const s = readAudioDeviceSettings();
    const afterWindowsPrune = { inputChannel: s.inputChannel, slotInputChannels: s.slotInputChannels };

    instrument.selectOff(0);
    while (instrument.slotPendingCounts()[0] > 0) await pause(10);
    window.__lf.ui.openSettings();
    await pause(100);
    const input = document.querySelector('[aria-label="Audio input device"]');
    const output = document.querySelector('[aria-label="Output device"]');
    const slotInput = document.querySelector('[aria-label="Input for slot A"]');
    const asioUi = {
      inputDisabled: input.disabled,
      outputDisabled: output.disabled,
      name: input.selectedOptions[0].textContent,
      slotInputs: slotInput ? slotInput.options.length - 1 : null,
    };
    window.__lf.ui.closeSettings();
    return { startup, earlyScan, final, wasapiUi, take, afterWindowsPrune, asioUi };
  });
  console.log(JSON.stringify(result));
  assert.equal(result.earlyScan, false, 'a manual rescan must not bypass startup');
  assert.deepEqual(result.startup, ['open:Wasapi:128', 'init', 'scan'],
    'the saved buffer and driver reach the device open before plugins become selectable');
  assert.deepEqual(result.final, { shown: 256, saved: 256 }, 'the last buffer pick is shown and saved');
  const w = result.wasapiUi;
  assert.equal(w.word, 'off · WASAPI runs', 'the ASIO row says the box is off and WASAPI runs');
  assert.equal(w.asioRow, w.bufferRow, 'the ASIO row keeps the rows\' rhythm');
  assert.deepEqual({ ...w.rate, color: null }, { options: 1, disabled: true, caret: 'none', height: w.buffer.height, color: null },
    'one rate on offer: the select\'s box as a read-out, no caret, no Tab stop');
  assert.equal(w.rate.color, w.buffer.color, 'its value in the legend\'s colour, not the disabled one');
  assert.deepEqual({ disabled: w.buffer.disabled, caret: w.buffer.caret }, { disabled: false, caret: true }, 'the buffer stays a pick');
  assert.deepEqual({ device: w.rail.device, diagnostics: w.rail.diagnostics }, { device: 'WASAPI', diagnostics: 'audio ok' }, 'DIAGNOSTICS claims audio only');
  assert.equal(w.pluginsHint, 'No plugins found yet: press Add folder… and pick the folder your CLAP, VST3 or VST2 plugins are in.', 'PLUGINS with no plugin says what to do');
  const locked = { disabled: ['Use ASIO low-latency audio', 'Buffer size in frames', 'Audio input device', 'Output device'], why: 1 };
  assert.deepEqual(result.take, {
    countIn: locked,
    recording: locked,
    opened: [],
    shown: '128', // the pick goes back to the device that runs: the 256 above was saved, never opened
    ended: { disabled: [], why: 0 },
    reopened: ['open:Wasapi:512'],
  }, 'a take in flight keeps its device: what reopens it is disabled and opens nothing until the take ends');
  // Four inputs: In 1..In 4 and the pairs In 1+2, In 3+4.
  assert.deepEqual(result.asioUi, { inputDisabled: true, outputDisabled: true, name: 'Probe ASIO', slotInputs: 6 });
  assert.deepEqual(result.afterWindowsPrune, { inputChannel: '1', slotInputChannels: [1, null] },
    'pruning an unrelated Windows endpoint must not reset the ASIO input picks');
  await page.evaluate(() => {
    for (const toast of window.__lf.notify.toasts()) window.__lf.notify.dismissToast(toast.id);
    window.__lf.ui.openSettings();
  });
  await mkdir('logs/layout', { recursive: true });
  await page.screenshot({ path: 'logs/layout/audio-settings.png' });

  // A launch under ASIO (four inputs) with a pair saved on a device with more: the startup open sends
  // it as saved, so the device side sees the pick it lacks (and logs its fallback to auto); the pick
  // stays saved, as asked, while the status says the slot reads auto (input 2).
  const lacking = await open({
    viewport: { width: 960, height: 600 },
    init: async (p) => {
      await serveHost(p);
      await p.addInitScript(() => {
        window.__lfEngineFake = true;
        localStorage.setItem('lf.audioDevices', JSON.stringify({ asioEnabled: true, slotInputChannels: [[0, 5], 2] }));
      });
      await p.addInitScript(installHost);
    },
  });
  await lacking.page.waitForFunction(() => window.__startup.calls.includes('init'), undefined, { timeout: 10000 });
  await lacking.page.waitForFunction(() => window.__startup.picks.length > 0, undefined, { timeout: 10000 });
  const unpruned = await lacking.page.evaluate(async () => {
    const { readAudioDeviceSettings } = await import('/src/ui/state/audio-settings.ts');
    const { engineDevice } = await import('/src/ui/state/engine-store.ts');
    for (let i = 0; i < 400 && !engineDevice(); i++) await new Promise((r) => setTimeout(r, 25));
    return { opened: window.__startup.picks[0], saved: readAudioDeviceSettings().slotInputChannels, reads: engineDevice()?.inputChannels };
  });
  console.log(JSON.stringify({ unpruned }));
  assert.deepEqual(unpruned, { opened: '[[0,5],2]', saved: [[0, 5], 2], reads: [1, 2] },
    'the startup open sends the saved pair the device lacks; it reads auto there, and the pick stays saved as asked');

  // A launch whose plugin host fails to start.
  const failed = await open({
    viewport: { width: 960, height: 600 },
    init: async (p) => {
      await serveHost(p);
      await p.addInitScript(() => {
        window.__lfEngineFake = true;
        window.__startupFail = true;
      });
      await p.addInitScript(installHost);
    },
  });
  await failed.page.waitForFunction(() => window.__lf.notify.toasts().some((t) => t.message === 'Could not start the audio engine. Restart BleepLoop.'), undefined, { timeout: 10000 });
  const blocked = await failed.page.evaluate(async () => {
    const instrument = await import('/src/ui/state/instrument.ts');
    await window.__lf.scanForPlugins();
    return { ready: instrument.nativeHostReady(), init: window.__startup.calls.includes('init'), scanned: window.__startup.calls.includes('scan') };
  });
  console.log(JSON.stringify({ blocked }));
  assert.deepEqual(blocked, { ready: false, init: true, scanned: false }, 'a failed startup blocks the native host and a following manual scan');
  assert.equal(failed.consumeConsoleErrors('[app] engine boot failed Error: Injected failed startup').length, 1, 'the failed startup reaches the release log');
}, { launch: {} });
