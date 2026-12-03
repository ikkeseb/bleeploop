// Loaded by rig-restart.mjs's private Vite server in the real Tauri WebView, on every page of every
// launch. The page asks the runner for its next step (`next`), does it and reports what it sees; the
// runner holds the scenario, the expected values and the checks. A wait that never comes (a negative
// control) ends after its bound and reports what it found, so the runner's checks fail, not the page.
import { engineDevice } from '../../src/ui/state/engine-store';
import { setSlotLevel, slotLevel } from '../../src/ui/state/instrument';
import { toasts } from '../../src/notify';
import { platform } from '../../src/platform';

const GAIN = 7; // The CLAP fixture's GAIN parameter id.
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const row = (slot = 0) => window.__lf.chainRow()[slot].units;
const letter = (slot) => 'AB'[slot];
const label = (text) => document.querySelector(`[aria-label="${text}"]`);
async function until(what, get, timeout = 8000) {
  const end = performance.now() + timeout;
  do {
    const result = await get();
    if (result) return result;
    await sleep(25);
  } while (performance.now() < end);
  throw new Error(`Timed out waiting for ${what}; slot A: ${document.querySelector('.slot--a')?.textContent?.slice(0, 300)}`);
}
async function post(data) {
  const response = await fetch(window.__rigProbeUrl, { method: 'POST', body: JSON.stringify(data) });
  if (!response.ok) throw new Error(await response.text());
  return response.json();
}
const log = (message) => post({ phase: 'log', message });

/** Every toast this page showed, kept past its auto-dismiss, with its repeat count (a repeat of the same message
 * counts on the one toast). */
const seen = new Map();
setInterval(() => {
  for (const t of toasts()) seen.set(t.id, { kind: t.kind, message: t.message, detail: t.detail, count: t.count });
}, 50);

const device = () => until('JACK with the fixture source and sink', () => {
  const d = engineDevice();
  return d?.backend === 'Jack' && d.inputName === 'fixture_src' && d.outputName === 'fixture_out' && d;
}, 30000);
const busy = (u) => u.state === 'loading' || u.state === 'waiting' || u.state === 'leaving';
/** `count` units seated, none on its way, for 500 ms; after 20 s, whatever the row holds. */
async function settle(count) {
  let since = null;
  let shape = '';
  try {
    await until(`${count} seated units`, () => {
      const units = row();
      const now = JSON.stringify(units.map((u) => [u.id, u.state]));
      const ok = !units.some(busy) && units.filter((u) => u.state === 'seated').length === count;
      if (!ok || now !== shape) {
        shape = now;
        since = ok ? performance.now() : null;
        return false;
      }
      return performance.now() - since >= 500;
    }, 20000);
    return { settled: true };
  } catch (error) {
    await log(String(error.message));
    return { settled: false };
  }
}
async function snapshot(lf) {
  const units = [];
  for (const u of row()) {
    const unit = { id: u.id, kind: u.kind, state: u.state, bypass: u.bypass, params: u.params ?? null,
      plugin: u.plugin ? { format: u.plugin.format, name: u.plugin.name, path: u.plugin.path } : null };
    if (u.plugin?.format === 'clap' && u.state === 'seated') {
      unit.gain = (await lf.platform.chain.listParams(u.id)).find((p) => p.id === GAIN)?.value ?? null;
    }
    units.push(unit);
  }
  const plates = [...document.querySelectorAll('.slot--a .unit')].map((el) => ({ id: Number(el.dataset.unit), state: el.dataset.state }));
  const unitsB = row(1).map((u) => ({ id: u.id, kind: u.kind, state: u.state, params: u.params ?? null }));
  return { units, unitsB, plates, levels: [slotLevel(0), slotLevel(1)], active: lf.activeSlot(), toasts: [...seen.values()], answers: window.__rigAnswers,
    calls: window.__rigCalls };
}
/** The slot's line shown, if the row folded it. */
function shown(slot) {
  const el = document.querySelector(`.slot--${letter(slot).toLowerCase()}`);
  el?.querySelector('.slot__fold')?.click();
  return el;
}
async function add(name, slot = 0) {
  const before = new Set(row(slot).map((u) => u.id));
  const card = shown(slot);
  (await until(`slot ${letter(slot)}'s + bay`, () => card.querySelector('.unit-add'))).click();
  (await until(`the ${name} menu item`, () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === name))).click();
  return (await until(`${name} seated`, () => row(slot).find((u) => u.state === 'seated' && !before.has(u.id)), 15000)).id;
}
/** A range in a unit's own popover (its name opens it), as the player drags it; Escape closes it. */
async function popoverRange(slot, id, selector, value) {
  const card = shown(slot);
  const plate = await until(`unit ${id}'s plate`, () => card.querySelector(`.unit[data-unit="${id}"]`));
  plate.querySelector('.unit__name').click();
  const range = await until(`unit ${id}'s ${selector}`, () => document.querySelector(selector));
  range.value = String(value);
  range.dispatchEvent(new Event('input', { bubbles: true }));
  return range;
}
async function closePopover(range) {
  range.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  await until('the popover closed', () => !range.isConnected, 3000).catch(() => {});
  document.activeElement?.blur();
}

/** Every lf.* key as it is now. */
const storage = () => ({ storage: Object.fromEntries(Object.keys(localStorage).filter((k) => k.startsWith('lf.')).map((k) => [k, localStorage.getItem(k)])) });

/** Launch 0: G into slot A of the ordinary profile through the slot's own picker, its GAIN and level. */
async function legacy(gain, level) {
  const select = () => document.querySelector('select[aria-label="Source for slot A"]');
  const option = await until("slot A's LF Test Gain (CLAP) in the picker", () =>
    [...(select()?.options ?? [])].find((o) => {
      try {
        const [format, , id] = JSON.parse(o.value);
        return format === 'clap' && id === 'dev.bleeploop.test-gain';
      } catch {
        return false;
      }
    }), 30000);
  select().value = option.value;
  select().dispatchEvent(new Event('change', { bubbles: true }));
  await until('G loaded in slot A', async () => (await platform.pluginHost.listLoaded()).some((p) => p.slot === 0), 15000);
  await platform.pluginHost.setParameter(0, GAIN, gain);
  await until(`G at GAIN ${gain}`, async () => (await platform.pluginHost.listParams(0)).find((p) => p.id === GAIN)?.value === gain);
  await until('the slot level to take', () => slotLevel(0) !== null);
  setSlotLevel(0, level);
  await until(`the slot level ${level} stored`, () =>
    Object.keys(localStorage).some((k) => k.startsWith('lf.pluginGain.0.') && Number(localStorage.getItem(k)) === level) &&
    localStorage.getItem('lf.rigRecall'));
  return storage();
}

/** A legacy launch after chain launches: what slot A's own recall brought back (no picker, no change), its plugin,
 * GAIN and level; a recall that never comes reports what is there after its bound. */
async function legacyCheck(level) {
  const loaded = await until('a plugin recalled into slot A', async () => (await platform.pluginHost.listLoaded()).find((p) => p.slot === 0), 15000).catch(() => null);
  const gain = loaded ? (await platform.pluginHost.listParams(0)).find((p) => p.id === GAIN)?.value ?? null : null;
  await until(`the slot level ${level}`, () => slotLevel(0) === level, 5000).catch(() => {});
  const d = loaded?.descriptor;
  return { plugin: d ? { format: d.format, id: d.id, path: d.path } : null, tone: loaded?.tone ?? null, gain, level: slotLevel(0) };
}

async function step(lf, action) {
  switch (action.do) {
    case 'legacy':
      await device();
      return legacy(action.gain, action.level);
    case 'legacyCheck':
      await device();
      return legacyCheck(action.level);
    case 'settle':
      await device();
      return settle(action.count);
    case 'snap':
      return snapshot(lf);
    case 'storage':
      return storage();
    case 'hold':
      return {};
    case 'live': {
      shown(0); // a narrow row may fold slot A's line, its GO LIVE with it
      const live = await until('the slot A LIVE button', () => label('Live input for slot A'));
      if (live.getAttribute('aria-pressed') !== 'true') live.click();
      await until('input live', () => label('Live input for slot A').getAttribute('aria-pressed') === 'true');
      return {};
    }
    case 'scan':
      return { scanned: (await lf.platform.pluginHost.scanPlugins(false)).map((p) => `${p.name} (${p.format})`) };
    case 'add':
      return { id: await add(action.name, action.slot) };
    case 'drawer': {
      // A plugin's GAIN through its parameter drawer (the row's popover), as the player sets it.
      const range = await popoverRange(action.slot ?? 0, action.id, 'input[aria-label="Gain"]', action.value);
      await until(`unit ${action.id} GAIN ${action.value}`, async () =>
        (await lf.platform.chain.listParams(action.id)).find((p) => p.id === GAIN)?.value === action.value);
      await closePopover(range);
      return {};
    }
    case 'synthLevel': {
      const range = await popoverRange(action.slot, action.id, `input[data-param="${action.param}"]`, action.value);
      await until(`${action.param} ${action.value} on the feed`, () => row(action.slot).find((u) => u.id === action.id)?.params?.[action.param] === action.value);
      await closePopover(range);
      return {};
    }
    case 'keys':
      // The PC keys play while the keyboard is shown (`Keyboard.tsx`; this profile starts guitar-first).
      lf.layoutStore.setKeyboardPlacement('bottom');
      await until('the on-screen keyboard', () => document.querySelector('.kb__keys'));
      return {};
    case 'activate': {
      // The slot card's letter, as the player chooses the slot the keys play.
      const card = shown(action.slot);
      (card.querySelector('.slot__id') ?? card).click();
      await until(`slot ${letter(action.slot)} active`, () => lf.activeSlot() === action.slot, 3000).catch(() => {});
      return { active: lf.activeSlot() };
    }
    case 'key': {
      window.dispatchEvent(new KeyboardEvent(action.down ? 'keydown' : 'keyup', { key: 'a', code: 'KeyA', bubbles: true }));
      await until(`the key ${action.down ? 'held' : 'released'} on the feed`, () => (lf.midi.heldNotes().size > 0) === action.down, 3000).catch(() => {});
      if (action.down) await sleep(300); // past the attack
      return { held: [...lf.midi.heldNotes()] };
    }
    case 'settleB':
      await until(`slot B: at least ${action.count} seated`, () => row(1).filter((u) => u.state === 'seated').length >= action.count && !row(1).some(busy), 20000).catch(() => {});
      return {};
    case 'knob': {
      // A built-in's face knob (`UnitFace.tsx` FaceKnob) as the keyboard turns it: the face opened by the plate's
      // name, the key on the knob (End or Home: an exact value), the value on the feed, the face closed.
      shown(action.slot);
      if (!label(`${action.name} ${action.knob}`)) label(`${action.name}: parameters`).click();
      const knob = await until(`the ${action.name} face's ${action.knob} knob`, () => label(`${action.name} ${action.knob}`), 3000);
      knob.focus();
      knob.dispatchEvent(new KeyboardEvent('keydown', { key: action.key, bubbles: true }));
      await until(`${action.param} ${action.value} on the feed`, () => row(action.slot).find((u) => u.id === action.id)?.params?.[action.param] === action.value);
      label(`Close the ${action.name}`).click();
      await until(`the ${action.name} face closed`, () => !label(`${action.name} ${action.knob}`), 3000);
      document.activeElement?.blur();
      return {};
    }
    case 'param':
      await lf.platform.chain.setParameter(action.id, GAIN, action.value);
      await until(`unit ${action.id} GAIN ${action.value}`, async () =>
        (await lf.platform.chain.listParams(action.id)).find((p) => p.id === GAIN)?.value === action.value);
      return {};
    case 'move':
      await lf.platform.chain.move(action.id, action.to);
      await until(`unit ${action.id} at ${action.to}`, () => row()[action.to]?.id === action.id && !row().some(busy));
      return {};
    case 'level':
      setSlotLevel(action.slot, action.value);
      await until(`slot ${action.slot} level ${action.value}`, () => slotLevel(action.slot) === action.value);
      return {};
    case 'remove':
      await lf.platform.chain.remove(action.id);
      await until(`unit ${action.id} gone`, () => !row().some((u) => u.id === action.id));
      return {};
    case 'close':
      await lf.platform.engine.close();
      return {};
    case 'open': {
      const d = await lf.platform.engine.open({ backend: 'Jack', input: null, output: null, inputChannels: [0, 1], buffer: 512, sampleRate: action.rate });
      if (d.sampleRate !== action.rate || d.inputName !== 'fixture_src' || d.outputName !== 'fixture_out') {
        throw new Error(`Unexpected reopened device: ${JSON.stringify(d)}`);
      }
      return settle(action.count);
    }
    case 'reload':
      location.reload();
      return new Promise(() => {});
    case 'exit':
      // A graceful exit, the window's own close (Linux teardown runs on Tauri's exit event).
      await window.__TAURI_INTERNALS__.invoke('app_confirm_close');
      return new Promise(() => {});
    case 'idle':
      return new Promise(() => {});
    default:
      throw new Error(`Unknown step ${JSON.stringify(action)}`);
  }
}

try {
  const lf = await until('the native DEV app', () => window.__lf, 30000);
  if (lf.native || lf.platform.kind !== 'tauri') throw new Error('Expected the real Tauri platform');
  // The head script's snapshot of every lf.* key as this page found it (rig-restart.mjs).
  let action = await post({ phase: 'next', page: 'new', storage: window.__rigProbeStorage ?? null });
  for (;;) {
    const result = await step(lf, action);
    action = await post({ phase: 'next', result });
  }
} catch (error) {
  await post({ phase: 'failed', message: String(error?.message ?? error) }).catch(() => {});
}
