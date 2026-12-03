// Loaded by the private Vite server in the real Tauri WebView. Only the runner supplies audio.
// `--sources` (`sources` below): every wait is bounded and reports what it found instead of throwing,
// so the runner's checks (`chain-sources.mjs`) fail, not the page; a negative control skips one gesture.
import { engineDevice } from '../../src/ui/state/engine-store';
import { slotLevel } from '../../src/ui/state/instrument';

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
  const units = window.__chainExternal && phase !== 'failed' ? row().map((u) => [u.id, u.plugin?.format, u.state]) : undefined;
  const response = await fetch(window.__chainProbeUrl, { method: 'POST', body: JSON.stringify({ phase, units, ...data }) });
  if (!response.ok) throw new Error(await response.text());
}
async function add(kind, name, format) {
  document.querySelector('.slot--a .unit-add').click();
  (await until(`the ${name} menu item`, () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === name))).click();
  return (await until(`${name} seated`, () => row().find((unit) => unit.kind === kind && unit.state === 'seated' && (!format || unit.plugin?.format === format)))).id;
}
async function order(kinds, ids) {
  const matches = (left, right) => JSON.stringify(left) === JSON.stringify(right);
  await until(kinds.join(' → '), () =>
    row().every((unit) => unit.state === 'seated') && matches(row().map((unit) => unit.kind), kinds) && matches(row().map((unit) => unit.id), ids) &&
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

async function builtins() {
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
}

async function remove(id) {
  const plate = plates().find((el) => Number(el.dataset.unit) === id);
  plate.querySelector('.plate__menu').click();
  const button = await until('the Remove action', () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === 'Remove'));
  button.click();
}

// ── --sources ───────────────────────────────────────────────────────────────────────────────────────
const control = window.__chainControl;
const log2 = (message) => fetch(window.__chainProbeUrl, { method: 'POST', body: JSON.stringify({ phase: 'log', message }) });
/** `until`, bounded: null after `timeout`, logged to the runner. */
async function soft(what, get, timeout = 8000) {
  try {
    return await until(what, get, timeout);
  } catch (error) {
    await log2(String(error.message));
    return null;
  }
}
const lane = () => document.querySelector('.lp-lane')?.dataset.state;
function seen(lf, extra = {}) {
  const live = label('Live input for slot A');
  return {
    units: row().map((u) => ({ id: u.id, kind: u.kind, state: u.state, source: u.source ?? null, params: u.params ?? null, plugin: u.plugin ? u.name : null })),
    plates: plates().map((el) => [el.dataset.kind, Number(el.dataset.unit)]),
    held: [...lf.midi.heldNotes()], liveShown: !!live, live: live?.getAttribute('aria-pressed') === 'true', active: lf.activeSlot(),
    rate: engineDevice()?.sampleRate, lane: lane(), level: slotLevel(0), ...extra,
  };
}
/** A plugin or built-in from slot A's `+` menu; the id of the unit it seated that was not there before. */
async function addNew(name) {
  const before = new Set(row().map((u) => u.id));
  document.querySelector('.slot--a .unit-add').click();
  const item = await soft(`the ${name} menu item`, () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === name));
  if (!item) return null;
  item.click();
  return (await soft(`${name} seated`, () => row().find((u) => u.state === 'seated' && !before.has(u.id)), 15000))?.id ?? null;
}
/** The PC key A (C4) as `Keyboard.tsx` hears it, held until the feed's held set lists a note. */
async function keyDown(lf) {
  if (control === '--no-key') return log2('negative control: no key pressed');
  window.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', code: 'KeyA', bubbles: true }));
  await soft('the key held on the feed', () => lf.midi.heldNotes().size > 0);
  await sleep(300); // past the attack
}
async function keyUp(lf) {
  window.dispatchEvent(new KeyboardEvent('keyup', { key: 'a', code: 'KeyA', bubbles: true }));
  await soft('the key released on the feed', () => lf.midi.heldNotes().size === 0);
}
/** A held note: down, the phase's capture, up; then `tail` ms for a release to ring out. */
async function note(lf, phase, tail = 1500) {
  await keyDown(lf);
  const gains = {};
  for (const u of row()) if (u.kind === 'plugin' && u.state === 'seated') gains[u.id] = (await lf.platform.chain.listParams(u.id)).find((p) => p.id === 7)?.value;
  await request(phase, { seen: seen(lf, { gains }) });
  await keyUp(lf);
  await sleep(tail);
}
const head = () => row()[0];

async function sources(lf) {
  const scanned = await lf.platform.pluginHost.scanPlugins(false);
  const names = scanned.map((p) => `${p.name} (${p.format.toUpperCase()})`).sort();
  if (JSON.stringify(names) !== JSON.stringify(['LF Test Gain (CLAP)', 'LF Test Tone (CLAP)'])) {
    throw new Error(`Unexpected private scan: ${JSON.stringify(scanned)}`);
  }
  log(`Private scan: ${names.join(', ')}`);
  lf.layoutStore.setKeyboardPlacement('bottom');
  await until('the on-screen keyboard (its PC keys)', () => document.querySelector('.kb__keys'));
  const gain = await add('plugin', names[0], 'clap');
  await order(['plugin'], [gain]);
  await request('gain', { seen: seen(lf) });

  // 3-5: SYNTH (Lead) asked at the chain's end lands at its head.
  const synth = await addNew('Lead');
  await soft('[synth, gain] on the feed and the plates', () => row().map((u) => u.id).join() === [synth, gain].join() &&
    plates().map((el) => Number(el.dataset.unit)).join() === [synth, gain].join());
  await request('synth-silent', { seen: seen(lf) });
  await note(lf, 'synth-note');
  await request('synth-released', { seen: seen(lf) });

  // 6: a pick on the seated SYNTH.
  if (control === '--no-pick') await log2('negative control: no Organ pick');
  else {
    document.querySelector('.slot--a .unit-add').click();
    (await soft('the Organ menu item', () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === 'Organ')))?.click();
    await soft('Organ on the feed', () => head()?.params?.instrument === 4);
  }
  await note(lf, 'organ-note');

  // 7: Organ's level from the SYNTH's popover.
  if (control === '--no-level') await log2("negative control: Organ's level untouched");
  else {
    const plate = plates().find((el) => el.dataset.kind === 'synth');
    plate?.querySelector('.unit__name')?.click();
    const range = await soft("the SYNTH's Organ level", () => document.querySelector('input[data-param="gainOrgan"]'));
    if (range) {
      range.value = '0.5';
      range.dispatchEvent(new Event('input', { bubbles: true }));
      await soft('gainOrgan 0.5 on the feed', () => head()?.params?.gainOrgan === 0.5);
      range.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
      await soft('the popover closed', () => !document.querySelector('input[data-param="gainOrgan"]'), 3000);
      document.activeElement?.blur();
    }
  }
  await note(lf, 'organ-half');

  // 7b: the SYNTH that plays Organ removed, a fresh Lead added, Organ picked again.
  const first = head();
  if (first?.kind === 'synth') {
    await remove(first.id);
    await soft('the SYNTH gone', () => !row().some((u) => u.id === first.id));
  }
  const fresh = await addNew('Lead');
  await soft('[fresh synth, gain]', () => row().map((u) => u.id).join() === [fresh, gain].join());
  document.querySelector('.slot--a .unit-add').click();
  (await soft('the Organ menu item', () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === 'Organ')))?.click();
  await soft('Organ on the fresh SYNTH', () => head()?.id === fresh && head()?.params?.instrument === 4);
  await note(lf, 'organ-again');

  // 8: LF Test Tone replaces the SYNTH at the head.
  const tone = await addNew(names[1]);
  await soft('[tone, gain] on the feed and the plates', () => row().map((u) => u.id).join() === [tone, gain].join() &&
    plates().map((el) => Number(el.dataset.unit)).join() === [tone, gain].join());
  await note(lf, 'tone-note', 200);
  await request('tone-released', { seen: seen(lf) });

  // 9: 44.1 kHz and a reopen.
  await lf.platform.engine.close();
  await request('change-rate', { seen: seen(lf) });
  const device = await lf.platform.engine.open({ backend: 'Jack', input: null, output: null, inputChannels: [0, 1], buffer: 512, sampleRate: 44100 });
  if (device.sampleRate !== 44100 || device.inputName !== 'fixture_src' || device.outputName !== 'fixture_out') {
    throw new Error(`Unexpected reopened device: ${JSON.stringify(device)}`);
  }
  await soft('the feed at 44.1 kHz', () => engineDevice()?.sampleRate === 44100);
  await soft('[tone, gain] seated after the reopen', () => row().map((u) => u.id).join() === [tone, gain].join() && row().every((u) => u.state === 'seated'));
  // A key pressed right after a rate change's reopen answers is held on the feed but the re-activated
  // tone never hears it, in most tries (src-tauri/OPEN-THREADS.md, a key within ~30 ms of a rate-change
  // reopen; `LF_CHAIN_REOPEN_KEYS` below reproduces it). Nothing on the feed tells when the re-activation
  // is done, so the phase waits a bound that held in every try (12 of 12 at 1.5 s).
  await sleep(1500);
  await note(lf, 'tone-44k', 200);
  // `LF_CHAIN_REOPEN_KEYS=N`: N rate changes (48 ↔ 44.1 kHz), each a key at once after the reopen and one
  // 1.5 s later; the runner prints each capture's level (`REOPEN-KEY`), and checks nothing.
  for (let i = 0; i < (window.__chainReopenKeys ?? 0); i++) {
    const to = i % 2 ? 44100 : 48000;
    await lf.platform.engine.close();
    await request('diag-rate', { to });
    const t0 = performance.now();
    await lf.platform.engine.open({ backend: 'Jack', input: null, output: null, inputChannels: [0, 1], buffer: 512, sampleRate: to });
    const t1 = performance.now();
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', code: 'KeyA', bubbles: true }));
    await soft('held', () => lf.midi.heldNotes().size > 0);
    await request('diag-at-once', { i, to, openMs: Math.round(t1 - t0), heldAfter: Math.round(performance.now() - t1), feedRate: engineDevice()?.sampleRate });
    await keyUp(lf);
    await sleep(1500);
    await keyDown(lf);
    await request('diag-late', { i, to });
    await keyUp(lf);
  }

  // 10: the tone removed, the input heard again.
  await remove(tone);
  await soft('[gain] on the feed and the plates', () => row().map((u) => u.id).join() === String(gain) && plates().length === 1);
  const live = await soft('GO LIVE shown again', () => label('Live input for slot A'), 3000);
  await sleep(300);
  const relive = live && live.getAttribute('aria-pressed') !== 'true';
  const back = seen(lf, { relive });
  if (relive) {
    // Recorded as a failed check; pressed again so the gain's level is still measured.
    live.click();
    await soft('input live', () => live.getAttribute('aria-pressed') === 'true');
  }
  await request('input-back', { seen: back });

  // 11: a one-bar FIXED take of a held SYNTH note on lane 1, then its replay with no key held.
  const again = await addNew('Lead');
  await soft('[synth, gain] again', () => row().map((u) => u.id).join() === [again, gain].join());
  const fixed = label('Fixed take length');
  if (fixed?.getAttribute('aria-pressed') !== 'true') fixed?.click();
  await soft('FIXED on', () => label('Fixed take length')?.getAttribute('aria-pressed') === 'true');
  while (lf.looper.fixedLengthBars() > 1) {
    const before = lf.looper.fixedLengthBars();
    label('Fixed take length').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    if (!(await soft('one bar less', () => lf.looper.fixedLengthBars() < before, 3000))) break;
  }
  document.activeElement?.blur();
  label('Track 1 record')?.click();
  await soft('lane 1 recording', () => lane() === 'rec', 10000);
  await keyDown(lf);
  await request('take-live', { seen: seen(lf) });
  await soft('lane 1 playing its take', () => lane() === 'play', 10000);
  await keyUp(lf);
  await sleep(1500);
  await request('loop-replay', { seen: seen(lf, { bars: lf.looper.fixedLengthBars(), loopFrames: lf.looper.masterLengthFrames() }) });
  label('Stop all tracks')?.click();
  await soft('lane 1 stopped', () => lane() === 'stop', 5000);
  await sleep(1500);
  await request('loop-stopped', { seen: seen(lf) });
}

async function external(lf) {
  const scanned = await lf.platform.pluginHost.scanPlugins(false);
  const names = scanned.map((p) => `${p.name} (${p.format.toUpperCase()})`).sort();
  if (JSON.stringify(names) !== JSON.stringify(['LF Test Gain (CLAP)', 'LF Test Square (VST3)'])) {
    throw new Error(`Unexpected private scan: ${JSON.stringify(scanned)}`);
  }
  log(`Private scan: ${names.join(', ')}`);
  const gain = await add('plugin', names[0], 'clap');
  await order(['plugin'], [gain]);
  await request('gain');
  const square = await add('plugin', names[1], 'vst3');
  await order(['plugin', 'plugin'], [gain, square]);
  await request('gain-square');
  moveLastToFront();
  await order(['plugin', 'plugin'], [square, gain]);
  await request('square-gain');

  await lf.platform.engine.close();
  await request('change-rate');
  const device = await lf.platform.engine.open({ backend: 'Jack', input: null, output: null,
    inputChannels: [0, 1], buffer: 512, sampleRate: 44100 });
  if (device.sampleRate !== 44100 || device.inputName !== 'fixture_src' || device.outputName !== 'fixture_out') {
    throw new Error(`Unexpected reopened device: ${JSON.stringify(device)}`);
  }
  await order(['plugin', 'plugin'], [square, gain]);
  await request('restored');
  await remove(square);
  await order(['plugin'], [gain]);
  await request('survivor');
  await remove(gain);
  await order([], []);
  await request('empty');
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
  if (window.__chainSources) await sources(lf);
  else if (window.__chainExternal) await external(lf);
  else await builtins();
  await request('done');
} catch (error) {
  await request('failed', { message: String(error?.message ?? error) });
}
