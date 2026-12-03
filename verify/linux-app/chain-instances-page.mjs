// Loaded by chain-instances.mjs's private Vite server in the real Tauri WebView. Two copies of LF Test
// Gain in slot A: the first set through its editor (the runner's XTEST click), the second through its
// parameter drawer. A value that does not arrive is reported and the run goes on, so a negative control
// shows every check it fails, not only the first.
import { listen } from '@tauri-apps/api/event';
import { engineDevice } from '../../src/ui/state/engine-store';

const GAIN = 7; // The fixture's GAIN parameter id.
const A_GAIN = 1.5; // The editor click at 75 % of its width.
const B_GAIN = 0.25; // Set in the drawer; not 1.0, which is passthrough.
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const row = () => window.__lf.chainRow()[0].units;
const plate = (id) => document.querySelector(`.slot--a .unit[data-unit="${id}"]`);
const label = (text) => document.querySelector(`[aria-label="${text}"]`);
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
async function add(name) {
  document.querySelector('.slot--a .unit-add').click();
  (await until(`the ${name} menu item`, () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === name))).click();
  const before = new Set(row().map((u) => u.id));
  return (await until(`${name} seated`, () => row().find((u) => u.kind === 'plugin' && u.state === 'seated' && !before.has(u.id)))).id;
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
  if (!lf.platform.chain.caps.editor || !lf.platform.chain.caps.params) throw new Error('The JACK chain profile offers no editor or parameters');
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

  // 1. A through its editor: the plate's editor button, A's drawer opened before the click (a drawer
  // opened after it would list the new value afresh, so only the open drawer's live subscription can
  // move this one), then the runner's click at 75 %.
  plate(a).querySelector('.plate__ed').click();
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
  if (!window.__chainSkipDrawer) {
    plate(b).querySelector('.unit__name').click();
    const slider = await until("B's drawer", () => document.getElementById(`unit-${b}-params`)?.querySelector('input[aria-label="Gain"]'));
    slider.value = String(B_GAIN);
    slider.dispatchEvent(new Event('input', { bubbles: true }));
    plate(b).querySelector('.unit__name').click();
    await until("B's drawer closed", () => !document.getElementById(`unit-${b}-params`));
  }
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

  // 5. The tone per id (`caps.exportTones` is off on JACK, so the command is called as the host would).
  const epoch = window.__chainProbeEpoch;
  if (!epoch) throw new Error('The page never saw host_init answer');
  for (const [unit, which] of [[a, 'A'], [b, 'B']]) {
    let tone = null;
    try {
      const bytes = await window.__TAURI_INTERNALS__.invoke('chain_tone_take', { unit, frontendEpoch: epoch });
      tone = btoa(String.fromCharCode(...new Uint8Array(bytes)));
    } catch (error) {
      await check(`chain_tone_take of ${which}`, false, String(error));
    }
    await request('tone', { which, tone });
  }

  // A graceful exit, the window's own close (Linux teardown runs on Tauri's exit event).
  await request('exit');
  await window.__TAURI_INTERNALS__.invoke('app_confirm_close');
} catch (error) {
  await request('failed', { message: String(error?.message ?? error) });
}
