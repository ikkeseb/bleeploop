// Loaded by chain-instances.mjs's private Vite server in the real Tauri WebView. Two copies of LF Test
// Gain in slot A: the first set through its editor (the runner's XTEST click), the second through its
// parameter drawer. Then the session round trip through the app's own EXPORT and IMPORT buttons (the
// zip goes to the runner and back). A value that does not arrive is reported and the run goes on, so a
// negative control shows every check it fails, not only the first.
import { listen } from '@tauri-apps/api/event';
import { engineDevice } from '../../src/ui/state/engine-store';
import { session } from '../../src/ui/state/audio';
import { importSession } from '../../src/session/import';
import { restoreSessionTones } from '../../src/ui/state/slot-tones';

const GAIN = 7; // The fixture's GAIN parameter id.
const A_GAIN = 1.5; // The editor click at 75 % of its width.
const B_GAIN = 0.25; // Set in the drawer; not 1.0, which is passthrough.
// Each copy's gain between the export and the import: neither exported value nor the default 0.5, so an
// import that restores nothing, or hands a copy the other's tone, reads wrong.
const A_AWAY = 0.75, B_AWAY = 1.25;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const row = () => window.__lf.chainRow()[0].units;
const plate = (id) => document.querySelector(`.slot--a .unit[data-unit="${id}"]`);
const label = (text) => document.querySelector(`[aria-label="${text}"]`);
const lane = () => document.querySelector('.lp-lane')?.dataset.state;
const toastIds = () => new Set(window.__lf.notify.toasts().map((t) => t.id));
const newToasts = (before) => window.__lf.notify.toasts().filter((t) => !before.has(t.id));
const describe = (toasts) => toasts.map((t) => `${t.kind}: ${t.message}${t.detail ? ` (${t.detail})` : ''}`).join('; ') || 'none';
const log = (message) => console.log('[chain-instances]', message);
async function until(what, get, timeout = 8000) {
  const end = performance.now() + timeout;
  do {
    const result = await get();
    if (result) return result;
    await sleep(25);
  } while (performance.now() < end);
  throw new Error(`Timed out waiting for ${what}; slot A: ${document.querySelector('.slot--a')?.textContent}`);
}
async function request(phase, data = {}) {
  const response = await fetch(window.__chainProbeUrl, { method: 'POST', body: JSON.stringify({ phase, ...data }) });
  if (!response.ok) throw new Error(await response.text());
  return response;
}
/** A soft check: the runner records it and the run goes on. */
const check = (name, ok, detail) => request('check', { name, ok: !!ok, detail });

/** `chain:param-changed` payloads by unit, from the click on. */
const params = new Map();
const gainOf = async (lf, id) => (await lf.platform.chain.listParams(id)).find((p) => p.id === GAIN)?.value;
async function settle(lf, id, want, timeout) {
  try {
    await until(`unit ${id} GAIN ${want}`, async () => Math.abs((await gainOf(lf, id)) - want) < 1e-9, timeout);
  } catch {}
  return gainOf(lf, id);
}
/** The value the plate's own parameter drawer shows: open it (a fresh `listParams`), read, close. */
async function drawer(id) {
  const trigger = plate(id).querySelector('.unit__name');
  trigger.click();
  const slider = await until(`unit ${id}'s drawer`, () => document.getElementById(`unit-${id}-params`)?.querySelector('input[aria-label="Gain"]'));
  const value = Number(slider.value);
  trigger.click();
  await until(`unit ${id}'s drawer closed`, () => !document.getElementById(`unit-${id}-params`));
  return value;
}
/** Set a copy's GAIN through its own parameter drawer, as a player drags the slider. */
async function setDrawer(id, value) {
  const trigger = plate(id).querySelector('.unit__name');
  trigger.click();
  const slider = await until(`unit ${id}'s drawer`, () => document.getElementById(`unit-${id}-params`)?.querySelector('input[aria-label="Gain"]'));
  slider.value = String(value);
  slider.dispatchEvent(new Event('input', { bubbles: true }));
  trigger.click();
  await until(`unit ${id}'s drawer closed`, () => !document.getElementById(`unit-${id}-params`));
}
async function add(name) {
  document.querySelector('.slot--a .unit-add').click();
  (await until(`the ${name} menu item`, () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === name))).click();
  const before = new Set(row().map((u) => u.id));
  return (await until(`${name} seated`, () => row().find((u) => u.kind === 'plugin' && u.state === 'seated' && !before.has(u.id)))).id;
}
async function toggle(name, on) {
  const button = await until(name, () => label(name));
  if (button.getAttribute('aria-pressed') !== String(on)) button.click();
  await until(`${name} ${on}`, () => button.getAttribute('aria-pressed') === String(on));
}
async function bypass(id, on) {
  plate(id).querySelector('.plate__lamp').click();
  await until(`unit ${id} bypass ${on}`, () => row().find((u) => u.id === id)?.bypass === on);
}
async function levels(lf, a, b, rate) {
  await check(`A reads ${A_GAIN} at ${rate} Hz`, (await gainOf(lf, a)) === A_GAIN, `A GAIN ${await gainOf(lf, a)}`);
  await check(`B reads ${B_GAIN} at ${rate} Hz`, (await gainOf(lf, b)) === B_GAIN, `B GAIN ${await gainOf(lf, b)}`);
  await bypass(b, true);
  await request('a-only', { rate });
  await bypass(b, false);
  await bypass(a, true);
  await request('b-only', { rate });
  await bypass(a, false);
  await request('both', { rate });
}
async function reopen(lf, rate) {
  await lf.platform.engine.close();
  await request('change-rate', { rate });
  const device = await lf.platform.engine.open({ backend: 'Jack', input: null, output: null, inputChannels: [0, 1], buffer: 512, sampleRate: rate });
  if (device.sampleRate !== rate || device.inputName !== 'fixture_src' || device.outputName !== 'fixture_out') {
    throw new Error(`Unexpected reopened device: ${JSON.stringify(device)}`);
  }
  await until(`both copies seated at ${rate} Hz`, () => row().length === 2 && row().every((u) => u.state === 'seated'));
}

try {
  const lf = await until('the native DEV app', () => window.__lf, 30000);
  if (lf.native || lf.platform.kind !== 'tauri') throw new Error('Expected the real Tauri platform');
  const caps = lf.platform.chain.caps;
  if (!caps.editor || !caps.params) throw new Error('The JACK chain profile offers no editor or parameters');
  // Without these the export carries no tones and the import takes the per-slot path: the round-trip checks fail.
  await check('the JACK chain profile takes and exports tones per unit', caps.tones && caps.exportTones, JSON.stringify(caps));
  await listen('chain:param-changed', ({ payload }) => {
    if (!params.has(payload.unit)) params.set(payload.unit, []);
    params.get(payload.unit).push(payload);
  });
  const device = await until('JACK with the fixture source and sink', () => {
    const d = engineDevice();
    return d?.backend === 'Jack' && d.inputName === 'fixture_src' && d.outputName === 'fixture_out' && d;
  }, 30000);
  if (device.sampleRate !== 48000) throw new Error(`Unexpected graph rate ${device.sampleRate}`);
  const live = await until('the slot A LIVE button', () => label('Live input for slot A'));
  live.click();
  await until('input live', () => label('Live input for slot A').getAttribute('aria-pressed') === 'true');
  await request('dry', { rate: 48000 });

  const scanned = await lf.platform.pluginHost.scanPlugins(false);
  const name = scanned.find((p) => p.format === 'clap')?.name;
  if (scanned.length !== 1 || name !== 'LF Test Gain') throw new Error(`Unexpected private scan: ${JSON.stringify(scanned)}`);
  const a = await add('LF Test Gain (CLAP)');
  const b = await add('LF Test Gain (CLAP)');
  log(`Copies: A ${a}, B ${b}`);
  await request('ids', { a, b });

  // 1. A through its editor (its add opened it, the chain's first plugin; else the plate's button), A's drawer opened before the click (a drawer
  // opened after it would list the new value afresh, so only the open drawer's live subscription can
  // move this one), then the runner's click at 75 %.
  if (plate(a).querySelector('.plate__ed').getAttribute('aria-pressed') !== 'true') plate(a).querySelector('.plate__ed').click();
  await until("A's editor open", () => plate(a).querySelector('.plate__ed').getAttribute('aria-pressed') === 'true');
  const aTrigger = plate(a).querySelector('.unit__name');
  aTrigger.click();
  const aSlider = await until("A's drawer", () => document.getElementById(`unit-${a}-params`)?.querySelector('input[aria-label="Gain"]'));
  const aBefore = Number(aSlider.value);
  for (const id of [a, b]) params.set(id, []);
  await request('click');
  const aRead = await settle(lf, a, A_GAIN, 3000);
  // The same slider element, its drawer never closed: it shows the editor's value without a reopen.
  const aLive = await until(`A's open drawer at ${A_GAIN}`, () => aSlider.isConnected && Number(aSlider.value) === A_GAIN, 3000).catch(() => false);
  await sleep(300); // Any stray event for B lands within this.
  await check(`A reads ${A_GAIN} after the editor click`, aRead === A_GAIN, `A GAIN ${aRead}`);
  await check(`A's drawer, open through the click, moves to ${A_GAIN}`, aLive && aBefore !== A_GAIN,
    `before ${aBefore}, then ${aSlider.isConnected ? aSlider.value : 'unmounted'}`);
  aTrigger.click();
  await until("A's drawer closed", () => !document.getElementById(`unit-${a}-params`));
  const aEvents = params.get(a), bEvents = params.get(b), other = [...params.keys()].filter((id) => id !== a && id !== b);
  await check('chain:param-changed named A only', aEvents.some((e) => e.id === GAIN && e.value === A_GAIN) && bEvents.length === 0 && other.length === 0,
    `A ${JSON.stringify(aEvents)}, B ${JSON.stringify(bEvents)}, others ${JSON.stringify(other)}`);
  const bRead = await gainOf(lf, b);
  await check('B still reads its default 0.5', bRead === 0.5, `B GAIN ${bRead}`);

  // 2. B through its parameter drawer.
  if (!window.__chainSkipDrawer) await setDrawer(b, B_GAIN);
  const bSet = await settle(lf, b, B_GAIN, 3000);
  await check(`B reads ${B_GAIN} after the drawer edit`, bSet === B_GAIN, `B GAIN ${bSet}`);
  const both = [await drawer(a), await drawer(b)];
  await check('Both drawers read back their own values', both[0] === A_GAIN && both[1] === B_GAIN, `drawers A ${both[0]}, B ${both[1]}`);

  // 3. B's editor is refused: the copy loaded second in the same chain (D29).
  plate(b).querySelector('.plate__ed').click();
  const refusal = await until('the slot tag', () => document.querySelector('.slot--a .unit-err')?.textContent, 3000).catch(() => null);
  await check("B's editor refused with the host's text", refusal === `the editor belongs to unit ${a}` &&
    plate(b).querySelector('.plate__ed').getAttribute('aria-pressed') === 'false', `tag ${JSON.stringify(refusal)}`);

  // 4. Sound per instance, then across a rate change and back.
  await levels(lf, a, b, 48000);
  await reopen(lf, 44100);
  await levels(lf, a, b, 44100);
  await reopen(lf, 48000);
  await levels(lf, a, b, 48000);

  // 5. EXPORT, the player's button (`SessionTools.tsx` → `exportLoops`: `takeChainRig`, the v3 rig, the
  // save into Downloads), over a one-bar take of the silent input (the pulse plays only while the runner
  // records). The runner checks the zip it saved and answers its bytes.
  await toggle('Fixed take length', true);
  const fixed = label('Fixed take length');
  while (lf.looper.fixedLengthBars() > 1) {
    const before = lf.looper.fixedLengthBars();
    fixed.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    await until('one less bar', () => lf.looper.fixedLengthBars() < before);
  }
  document.activeElement?.blur();
  label('Track 1 record').click();
  await until('the one-bar take playing', () => lane() === 'play', 20000);
  const exportButton = await until('EXPORT enabled', () => { const el = label('Export loops as a zip of WAV files'); return el && !el.disabled && el; });
  let seen = toastIds();
  exportButton.click();
  await until('EXPORT busy', () => exportButton.getAttribute('aria-busy') === 'true', 2000).catch(() => {});
  await until('EXPORT done', () => exportButton.getAttribute('aria-busy') === 'false', 30000);
  const exportToasts = newToasts(seen);
  const zipName = exportToasts.find((t) => t.kind === 'info' && t.message.startsWith('Exported '))?.message.slice('Exported '.length) ?? null;
  await check('EXPORT confirmed its file and raised no error', zipName && !exportToasts.some((t) => t.kind === 'error'), describe(exportToasts));
  const zip = new Uint8Array(await (await request('archive', { name: zipName })).arrayBuffer());

  // 6. The copies move on: A and B to other gains through their drawers, B ahead of A (the import must find
  // each copy by its id, not its place), the looper cleared for the import.
  await setDrawer(a, A_AWAY);
  await setDrawer(b, B_AWAY);
  const away = [await settle(lf, a, A_AWAY, 3000), await settle(lf, b, B_AWAY, 3000)];
  await check(`A and B read ${A_AWAY} and ${B_AWAY} before the import`, away[0] === A_AWAY && away[1] === B_AWAY, `A ${away[0]}, B ${away[1]}`);
  await lf.platform.chain.move(b, 0);
  await until('B ahead of A', () => row().map((u) => u.id).join() === `${b},${a}`);
  label('Clear all tracks').click();
  (await until('CLEAR ALL to confirm', () => label('Clear all tracks, press again to confirm'))).click();
  await until('an empty looper', () => lf.looper.masterLengthFrames() === 0 && lane() === 'empty');

  // 7. IMPORT, the player's button: its hidden file input fed the exported zip (`SessionTools.tsx`
  // `onImportPick` → `importSession` → `restoreSessionTones`: `chain_tone_import`, `chain_reload` per copy).
  if (zip.length > 0) {
    const importButton = await until('IMPORT enabled', () => { const el = label('Import a session zip'); return el && !el.disabled && el; });
    const picker = document.querySelector('input[type="file"][accept=".zip"]');
    try {
      const transfer = new DataTransfer();
      transfer.items.add(new File([zip], zipName, { type: 'application/zip' }));
      picker.files = transfer.files;
    } catch (error) {
      log(`A scripted file list failed: ${error}`);
    }
    seen = toastIds();
    let path = 'the IMPORT file input';
    if (picker.files?.length === 1) {
      picker.dispatchEvent(new Event('change', { bubbles: true }));
      await until('IMPORT busy', () => importButton.getAttribute('aria-busy') === 'true', 2000).catch(() => {});
      await until('IMPORT done', () => importButton.getAttribute('aria-busy') === 'false', 30000);
    } else {
      // This WebView refused a scripted file list: the same two calls the input's handler makes.
      path = 'importSession and restoreSessionTones (the WebView refused a scripted file list)';
      log(`IMPORT through ${path}`);
      try {
        await restoreSessionTones(await importSession(zip, session));
      } catch (error) {
        await check('the import', false, String(error?.message ?? error));
      }
    }
    await check('IMPORT raised no error or note', newToasts(seen).length === 0, `through ${path}; toasts ${describe(newToasts(seen))}`);
    await until('both copies seated after the import', () => row().length === 2 && row().every((u) => u.state === 'seated' && !u.reloading), 15000)
      .catch(() => {});
    await check("the import kept the player's chain: B then A, the same ids, both seated", row().map((u) => `${u.id} ${u.state}${u.reloading ? ' reloading' : ''}`).join() === `${b} seated,${a} seated`,
      JSON.stringify(row().map((u) => [u.id, u.state, u.reloading ?? false])));
  } else {
    await check('the import', false, 'no exported zip to import');
  }
  const back = [await settle(lf, a, A_GAIN, 5000), await settle(lf, b, B_GAIN, 5000)];
  await check(`A reads its exported ${A_GAIN} after the import`, back[0] === A_GAIN, `A GAIN ${back[0]}`);
  await check(`B reads its exported ${B_GAIN} after the import`, back[1] === B_GAIN, `B GAIN ${back[1]}`);
  const drawers = [await drawer(a), await drawer(b)];
  await check('Both drawers read back their exported values after the import', drawers[0] === A_GAIN && drawers[1] === B_GAIN,
    `drawers A ${drawers[0]}, B ${drawers[1]}`);
  // The imported take plays: stopped, so the monitor hears the copies alone.
  if (lane() === 'play') {
    label('Stop all tracks')?.click();
    await until('the imported take stopped', () => lane() === 'stop');
  }
  await levels(lf, a, b, 48000);
  for (const [unit, which] of [[a, 'A'], [b, 'B']]) {
    let tone = null;
    try {
      const bytes = await lf.platform.chain.takeTone(unit);
      tone = bytes && btoa(String.fromCharCode(...bytes));
    } catch (error) {
      await check(`chain_tone_take of ${which} after the import`, false, String(error));
    }
    await request('tone', { which, tone });
  }

  // A graceful exit, the window's own close (Linux teardown runs on Tauri's exit event).
  await request('exit');
  await window.__TAURI_INTERNALS__.invoke('app_confirm_close');
} catch (error) {
  await request('failed', { message: String(error?.message ?? error) });
}
