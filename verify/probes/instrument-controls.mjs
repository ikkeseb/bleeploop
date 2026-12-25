/**
 * Rendered regression coverage for the slot row's level knob, the keyboard's octave and the MIDI device list, on
 * the web engine fake (`src/platform/host.web.ts`, the engine-seam pattern) with the desktop app's screens on
 * (`__lfDesktop`) and no plugin found: native MIDI's port list (scripted with `__lf.native.midiEmit`) reads in
 * the Audio Settings diagnostics and the command bar's status lamp, a port another program holds says so, and
 * LEARN is enabled only while a port is open; both slots show the install hint, the keyboard octave survives a
 * placement remount, and the slot's level honors the unity detent under keyboard steps and slider input, does
 * not jump when Shift is pressed or released in a drag, lets a sideways scroll pass, and shows its dB read-out
 * at home (0.0 dB) untouched (the owner's call). The plugin host and native MIDI are simulated in the page; no
 * native or hardware claim (which port Windows lets the app open is native MIDI's,
 * `src-tauri/src/engine_io/midi/ports.rs`). Run: pnpm probe instrument-controls
 */
import assert from 'node:assert/strict';
import { probe } from '../harness/probe.ts';

await probe(async ({ open }) => {
  const { page } = await open({
    viewport: { width: 1920, height: 1080 },
    init: (p) => p.addInitScript(() => {
      window.__lfEngineFake = true;
      window.__lfDesktop = ({ pluginHost }) => { pluginHost.scanPlugins = async () => []; };
    }),
  });

  await page.waitForFunction(
    () => document.querySelector('[aria-label="Rescan plugins"]')?.disabled === false,
  );

  // The MIDI device list: what native MIDI's ports event says, a held port named as such.
  await page.evaluate(() => window.__lf.ui.openSettings('midi'));
  const LEARN = page.locator('[aria-label="Learn a MIDI control for this action"]');
  const midiRow = page.locator('.audio-settings__diag-row', { hasText: /^midi/ }).locator('b');
  await LEARN.waitFor();
  assert.equal(await midiRow.textContent(), 'no devices', 'no port: no devices');
  assert.equal(await LEARN.isDisabled(), true, 'LEARN waits for an open port');
  const ports = (list) => page.evaluate((p) => window.__lf.native.midiEmit({ ports: { ports: p } }), list);
  await ports([{ id: 'busy', name: 'Keystation 49', state: 'busy' }]);
  await page.waitForFunction(() => document.querySelector('.audio-settings__diag')?.textContent.includes('Keystation'));
  assert.equal(await midiRow.textContent(), 'Keystation 49 (held by another program)', 'a port another program holds says so');
  assert.equal(await LEARN.isDisabled(), true, 'a held port cannot learn');
  await ports([{ id: 'pedal', name: 'FS-6 Pedal', state: 'open' }, { id: 'busy', name: 'Keystation 49', state: 'busy' }, { id: 'gone', name: 'Launchkey', state: 'closed' }]);
  await page.waitForFunction(() => document.querySelector('.audio-settings__diag')?.textContent.includes('FS-6'));
  assert.equal(await midiRow.textContent(), 'FS-6 Pedal, Keystation 49 (held by another program), Launchkey (closed)');
  assert.equal(await LEARN.isDisabled(), false, 'an open port can learn');
  const lamp = await page.locator('[title^="host:"]').first().getAttribute('title');
  assert.ok(lamp?.includes('midi: FS-6 Pedal, Keystation 49 (held by another program)'), `the status lamp lists the ports: ${lamp}`);
  await page.evaluate(() => window.__lf.ui.closeSettings());

  const emptyPluginCopy =
    'No plugins found · the standard CLAP, VST3 and VST2 folders are scanned · add your own in Audio Settings · rescan ⟳ in the command bar';
  await page.waitForFunction(
    (copy) => [...document.querySelectorAll('[role="note"]')].filter((element) => element.textContent?.trim() === copy).length === 2,
    emptyPluginCopy,
  );
  assert.deepEqual(
    await page.locator('[role="note"]').allTextContents(),
    [emptyPluginCopy, emptyPluginCopy],
    'both slots must show the plugin installation hint',
  );
  const octaveDown = page.getByRole('button', { name: 'Octave down', exact: true });
  await octaveDown.click();
  await octaveDown.click();
  assert.equal(await page.locator('.kb__base').textContent(), 'C2');
  await page.evaluate(() => window.__lf.layoutStore.setKeyboardPlacement('hidden'));
  await page.locator('.kb').waitFor({ state: 'detached' });
  await page.evaluate(() => window.__lf.layoutStore.setKeyboardPlacement('bottom'));
  await page.locator('.kb').waitFor();
  assert.equal(await page.locator('.kb__base').textContent(), 'C2', 'octave must survive a keyboard remount');

  const output = page.getByRole('slider', { name: 'Volume for slot A', exact: true });
  const gain = async () => Number(await output.inputValue());
  assert.equal(await gain(), 1, 'the level starts at unity');
  // The read-out always shows (the owner's call): at home (0.0 dB) and untouched it reads `+0.0 dB`.
  const vdb = page.locator('.slot__vol', { has: output }).locator('.slot__vdb');
  await page.mouse.move(1, 1);
  const atHome = await vdb.evaluate((el) => ({ text: el.textContent, visibility: getComputedStyle(el).visibility, width: el.getBoundingClientRect().width }));
  assert.ok(
    atHome.text === '+0.0 dB' && atHome.visibility === 'visible' && atHome.width > 0,
    `the read-out shows +0.0 dB at home while untouched: ${JSON.stringify(atHome)}`,
  );
  await output.focus();
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowRight');
  assert.ok((await gain()) > 1, 'keyboard steps must leave the unity detent');

  await output.evaluate((element) => {
    element.value = '1.05';
    element.dispatchEvent(new Event('input', { bubbles: true }));
  });
  assert.equal(await gain(), 1.05);
  await page.keyboard.press('ArrowLeft');
  await page.keyboard.press('ArrowLeft');
  assert.equal(await gain(), 1, 'approaching unity must retain the soft detent');

  // Shift in the middle of a drag moves nothing by itself: the travel so far keeps its sensitivity, and
  // only what is dragged while it is held is four times finer.
  const volume = page.locator('.slot__vol', { has: output });
  const knob = await volume.locator('.slot__knob').boundingBox();
  const [kx, ky] = [Math.round(knob.x + knob.width / 2), Math.round(knob.y + knob.height / 2)];
  const dragged = [];
  await page.mouse.move(kx, ky);
  await page.mouse.down();
  for (const [left, shift] of [[108, false], [109, true], [97, true], [85, false]]) {
    await page.keyboard[shift ? 'down' : 'up']('Shift');
    await page.mouse.move(kx - left, ky);
    dragged.push(await gain());
  }
  await page.mouse.up();
  assert.deepEqual(dragged, [0.1, 0.1, 0.12, 0.22], 'Shift pressed or released during a volume drag must not jump the level');
  // A sideways scroll is the browser's, and no step down.
  const passed = await volume.evaluate((el) => el.dispatchEvent(new WheelEvent('wheel', { deltaX: 100, bubbles: true, cancelable: true })));
  assert.deepEqual([passed, await gain()], [true, 0.22], 'a sideways scroll over the volume must pass by and leave the level');
});
