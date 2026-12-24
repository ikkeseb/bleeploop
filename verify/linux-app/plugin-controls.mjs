// Loaded only by plugin-probe.mjs's private Vite server, in the actual Tauri WebView: add the test
// plugins through each slot's own `+` menu and read what the chain shows back; with Surge XT in the
// plugin folders (`window.__lfEditorProbe`), open its editors from its plate in slot A.
import { engineDevice } from '../../src/ui/state/engine-store';
import { platform } from '../../src/platform';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const report = (kind, data) => console.error('[linux-plugin-probe]', JSON.stringify({ kind, ...data }));

async function until(what, read, timeout = 30000) {
  const end = performance.now() + timeout;
  do {
    const value = read();
    if (value) return value;
    await sleep(50);
  } while (performance.now() < end);
  throw new Error(`Timed out waiting for ${what}`);
}

const row = (letter) => window.__lf.chainRow()[letter === 'A' ? 0 : 1].units;
/** The slot's card, its line shown if the row folded it. */
function card(letter) {
  const el = document.querySelector(`.slot--${letter.toLowerCase()}`);
  el?.querySelector('.slot__fold')?.click();
  return el;
}

/** Add `name` in `format` from the slot's `+`, and answer its unit once it is seated. */
async function add(letter, format, name = 'LF Test Gain') {
  const before = new Set(row(letter).map((u) => u.id));
  const item = `${name} (${format.toUpperCase()})`;
  (await until(`slot ${letter}'s + bay`, () => card(letter)?.querySelector('.unit-add'))).click();
  (await until(`${item} in the menu`, () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === item))).click();
  const unit = await until(`${item} seated in slot ${letter}`, () => row(letter).find((u) => u.state === 'seated' && !before.has(u.id)));
  if (unit.plugin?.format !== format) throw new Error(`slot ${letter} holds ${JSON.stringify(unit)}`);
  return unit.id;
}

async function addGain(letter, format) {
  const id = await add(letter, format);
  const gain = (await platform.chain.listParams(id)).find((p) => p.name === 'Gain');
  if (!gain || gain.id !== 7) throw new Error(`slot ${letter}'s Gain: ${JSON.stringify(gain)}`);
  report('loaded', { slot: letter, format, gain });
  return id;
}

async function remove(letter, id) {
  await platform.chain.remove(id);
  await until(`unit ${id} to leave slot ${letter}`, () => !row(letter).some((u) => u.id === id), 15000);
}

/** Surge XT's editor control on its plate in slot A, and whether it shows the editor open. */
const editorButton = () => card('A')?.querySelector('.plate__ed');
const editorShown = () => editorButton()?.getAttribute('aria-pressed') === 'true';

/** An editor is open: tell the runner (which screenshots the display) and hold still while it does. */
async function editorOpened(format) {
  await until(`slot A's ${format} editor to open`, editorShown, 20000);
  report('editor', { slot: 'A', format, name: 'Surge XT' });
  await sleep(5000);
}

/** An editor closed: tell the runner (which checks its window is gone) and hold still meanwhile, so no
 * reopen can take the window's id first. */
async function editorClosed(format, by) {
  report('editor-closed', { slot: 'A', format, by });
  await sleep(3000);
}

/** Open the seated plugin's editor by its plate's control, unless adding it opened it. */
async function openEditor(format) {
  await until(`slot A's ${format} editor control`, () => editorButton() && !editorButton().disabled);
  await sleep(1000);
  if (!editorShown()) editorButton().click();
  await editorOpened(format);
}

async function surgeEditors() {
  const clap = await add('A', 'clap', 'Surge XT');
  await openEditor('clap');
  editorButton().click();
  await until("slot A's editor to close by its control", () => editorButton() && !editorShown() && !editorButton().disabled, 10000);
  await editorClosed('clap', 'its control');
  await openEditor('clap');
  await remove('A', clap);
  await editorClosed('clap', 'the removal');
  await add('A', 'vst3', 'Surge XT');
  await openEditor('vst3');
}

(async () => {
  try {
    await until('the JACK device', () => window.__lf && engineDevice()?.backend === 'Jack');
    report('device', { device: engineDevice() });
    const clap = await addGain('A', 'clap');
    await addGain('B', 'vst3');
    await remove('A', clap);
    report('removed', { slot: 'A', left: [...row('A'), ...row('B')].map((u) => u.plugin?.format) });
    if (window.__lfEditorProbe) await surgeEditors();
    report('done', {});
  } catch (error) {
    report('failed', { error: String(error?.message ?? error) });
  }
})();
