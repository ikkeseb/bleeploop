// Loaded by the private Vite server in the real Tauri WebView. Only the runner supplies audio.
import { engineDevice } from '../../src/ui/state/engine-store';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const row = () => window.__lf.chainRow()[0].units;
const label = (text) => document.querySelector(`[aria-label="${text}"]`);
const plates = () => [...document.querySelectorAll('.slot--a .unit')];
const log = (message) => console.log('[chain-probe]', message);
async function until(what, get, timeout = 8000) {
  const end = performance.now() + timeout;
  do {
    const result = get();
    if (result) return result;
    await sleep(25);
  } while (performance.now() < end);
  throw new Error(`Timed out waiting for ${what}; slot A: ${document.querySelector('.slot--a')?.textContent}`);
}
async function request(phase, data = {}) {
  const response = await fetch(window.__chainProbeUrl, { method: 'POST', body: JSON.stringify({ phase, ...data }) });
  if (!response.ok) throw new Error(await response.text());
}
async function add(kind, name) {
  document.querySelector('.slot--a .unit-add').click();
  (await until(`the ${name} menu item`, () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === name))).click();
  return (await until(`${name} seated`, () => row().find((unit) => unit.kind === kind && unit.state === 'seated'))).id;
}
async function order(kinds, ids) {
  const matches = (left, right) => JSON.stringify(left) === JSON.stringify(right);
  await until(kinds.join(' → '), () =>
    matches(row().map((unit) => unit.kind), kinds) && matches(row().map((unit) => unit.id), ids) &&
    matches(plates().map((el) => el.dataset.kind), kinds) && matches(plates().map((el) => Number(el.dataset.unit)), ids));
  log(`Feed and plates: ${kinds.join(' → ')} (ids ${ids.join(', ')})`);
}
async function knob(labelText, key, kind, parameter, value) {
  const el = await until(labelText, () => label(labelText));
  el.focus();
  el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
  await until(`${parameter}=${value} on the native feed`, () => row().find((u) => u.kind === kind)?.params?.[parameter] === value);
}
async function bypass(name, id) {
  label(`${name} on`).click();
  await until(`${name} bypassed`, () => row().find((u) => u.id === id)?.bypass === true && label(`${name} on`).getAttribute('aria-pressed') === 'false');
}
// Drive the same down, move and drop handlers as a pointer in this private WebView.
function moveLastToFront() {
  const [first, last] = plates();
  const from = last.querySelector('.plate__name');
  const box = from.getBoundingClientRect();
  const dest = first.getBoundingClientRect();
  const y = box.top + box.height / 2;
  for (const [type, target, x, buttons] of [
    ['pointerdown', from, box.left + box.width / 2, 1], ['pointermove', window, dest.left + 2, 1], ['pointerup', window, dest.left + 2, 0],
  ]) target.dispatchEvent(new PointerEvent(type, { pointerType: 'mouse', pointerId: 1, isPrimary: true, clientX: x, clientY: y, button: 0, buttons, bubbles: true }));
}

try {
  const lf = await until('the native DEV app', () => window.__lf, 30000);
  if (lf.native || lf.platform.kind !== 'tauri') throw new Error('Expected the real Tauri platform');
  const device = await until('JACK with the fixture source and sink', () => {
    const d = engineDevice();
    return d?.backend === 'Jack' && d.inputName === 'fixture_src' && d.outputName === 'fixture_out' && d;
  }, 30000);
  if (device.sampleRate !== 48000) throw new Error(`Unexpected graph rate ${device.sampleRate}`);
  lf.clock.setBpm(120);
  const live = await until('the slot A LIVE button', () => label('Live input for slot A'));
  live.click();
  await until('input live', () => label('Live input for slot A').getAttribute('aria-pressed') === 'true');
  await request('dry');
  if (!lf.platform.chain.available) {
    // A pre-chain binary can still deliver the dry input. Ask its native command table directly so
    // the baseline distinguishes an absent command from a hidden row on a chain-capable backend.
    let answer;
    try {
      answer = await window.__TAURI_INTERNALS__.invoke('chain_add', { slot: 0, unit: 17, spec: { kind: 'ring' }, at: 0, toneToken: null, frontendEpoch: 1 });
    } catch (error) {
      answer = String(error);
    }
    throw new Error(`Native chain unavailable in the row; direct chain_add answered: ${JSON.stringify(answer)}`);
  }
  const ring = await add('ring', 'RING MOD');
  const echo = await add('echo', 'ECHO');
  await order(['ring', 'echo'], [ring, echo]);
  label('RING MOD: parameters').click();
  await knob('RING MOD frequency', 'End', 'ring', 'ringFreq', 1500);
  label('Close the RING MOD').click();
  label('ECHO: parameters').click();
  await knob('ECHO time', 'Home', 'echo', 'echoTime', 3); // 1/16 at 120 BPM = 125 ms.
  await knob('ECHO feedback', 'Home', 'echo', 'echoFeedback', 0);
  label('Close the ECHO').click();
  await request('ring-echo');
  moveLastToFront();
  await order(['echo', 'ring'], [echo, ring]);
  await request('echo-ring');
  await bypass('RING MOD', ring);
  await request('ring-bypassed');
  await bypass('ECHO', echo);
  await request('both-bypassed');
  await request('done');
} catch (error) {
  await request('failed', { message: String(error?.message ?? error) });
}
