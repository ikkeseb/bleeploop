// Loaded by the private Vite server in the real Tauri WebView. Only the runner supplies audio.
// `--sources` (`sources` below): every wait is bounded and reports what it found instead of throwing,
// so the runner's checks (`chain-sources.mjs`) fail, not the page; a negative control skips one gesture.
// `--reverb-ott` (`fx` below) the same way, its checks in `chain-fx.mjs`.
import { runAction } from '../../src/app/actions';
import { engineDevice } from '../../src/ui/state/engine-store';
import { slotLevel } from '../../src/ui/state/instrument';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const row = (slot = 0) => window.__lf.chainRow()[slot].units;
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
    unitsB: row(1).map((u) => ({ id: u.id, kind: u.kind, state: u.state, source: u.source ?? null })),
    plates: plates().map((el) => [el.dataset.kind, Number(el.dataset.unit)]),
    held: [...lf.midi.heldNotes()], liveShown: !!live, live: live?.getAttribute('aria-pressed') === 'true', active: lf.activeSlot(),
    rate: engineDevice()?.sampleRate, lane: lane(), level: slotLevel(0), ...extra,
  };
}
/** Slot `slot`'s line shown, by the fold's own press if the row folded it (it chooses no slot): its `+` bay. */
async function show(slot) {
  const card = document.querySelector(`.slot--${'ab'[slot]}`);
  card?.querySelector('.slot__fold')?.click();
  return soft(`slot ${'AB'[slot]}'s + bay`, () => card?.querySelector('.unit-add'), 3000);
}
/** A plugin or built-in from slot `slot`'s `+` menu (its line shown first if the row folded it, by the fold's
 * own press, which chooses no slot); the id of the unit it seated that was not there before. */
async function addNew(name, slot = 0) {
  const before = new Set(row(slot).map((u) => u.id));
  const bay = await show(slot);
  if (!bay) return null;
  bay.click();
  const item = await soft(`the ${name} menu item`, () => [...document.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.trim() === name));
  if (!item) return null;
  item.click();
  return (await soft(`${name} seated`, () => row(slot).find((u) => u.state === 'seated' && !before.has(u.id)), 15000))?.id ?? null;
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
async function note(lf, phase, tail = 1500, extra = {}) {
  await keyDown(lf);
  const gains = {};
  for (const u of row()) if (u.kind === 'plugin' && u.state === 'seated') gains[u.id] = (await lf.platform.chain.listParams(u.id)).find((p) => p.id === 7)?.value;
  await request(phase, { seen: seen(lf, { gains, ...extra }) });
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
  // 1.5 s later; the runner prints each capture's level (`REOPEN-KEY`), and checks nothing. An odd N ends at
  // 48 kHz: one more reopen brings the graph back to the 44.1 kHz the phases after expect.
  const reopens = window.__chainReopenKeys ?? 0;
  for (let i = 0; i < reopens + (reopens % 2); i++) {
    const to = i % 2 ? 44100 : 48000;
    await lf.platform.engine.close();
    await request('diag-rate', { to });
    const t0 = performance.now();
    await lf.platform.engine.open({ backend: 'Jack', input: null, output: null, inputChannels: [0, 1], buffer: 512, sampleRate: to });
    const t1 = performance.now();
    if (i === reopens) {
      await soft(`the feed at ${to} Hz`, () => engineDevice()?.sampleRate === to);
      await sleep(1500); // the settle phase 9 waits (a key at once is lost, above)
      break;
    }
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', code: 'KeyA', bubbles: true }));
    await soft('held', () => lf.midi.heldNotes().size > 0);
    await request('diag-at-once', { i, to, openMs: Math.round(t1 - t0), heldAfter: Math.round(performance.now() - t1), feedRate: engineDevice()?.sampleRate });
    await keyUp(lf);
    await sleep(1500);
    await keyDown(lf);
    await request('diag-late', { i, to });
    await keyUp(lf);
  }

  // 9b: the keys follow the player's add. Slot A (still [tone, gain]) is the keys slot; a SYNTH from slot B's
  // `+` menu, slot B never clicked (the `+` and its menu stop their clicks short of the slot card's own
  // choice), makes slot B the keys slot; the key then plays B's note, not A's tone.
  const activeBefore = lf.activeSlot();
  const synthB = await addNew('Lead', 1);
  await soft("the SYNTH seated at slot B's head", () => row(1)[0]?.id === synthB && row(1)[0]?.state === 'seated');
  await soft('the keys slot B', () => lf.activeSlot() === 1, 3000);
  await note(lf, 'keys-follow', 1500, { activeBefore });
  if (synthB !== null) {
    await lf.platform.chain.remove(synthB);
    await soft("slot B's SYNTH gone", () => !row(1).some((u) => u.id === synthB));
  }
  await show(0);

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
  await request('loop-replay', { seen: seen(lf, { bars: lf.looper.fixedLengthBars(), loopFrames: lf.looper.masterLengthFrames(),
    laneFrames: lf.looper.trackInfo(0).lengthFrames, bpm: lf.clock.bpm(), beats: lf.clock.meter().beats }) });
  label('Stop all tracks')?.click();
  await soft('lane 1 stopped', () => lane() === 'stop', 5000);
  await sleep(1500);
  await request('loop-stopped', { seen: seen(lf) });
}

// ── --reverb-ott ────────────────────────────────────────────────────────────────────────────────────
/** The convolver goes silent once the IR's 2.62 s (decay 2.6 s, pre-delay 0.02 s) pass with no input: a
 * capture after this wait (the last pulse ended 0.7 s before the last capture's answer) hears no older tail. */
const RING_OUT = 3000;
/** Each unit and plate as the runner checks it: plates carry their lamp (pressed: seated and on). A narrow row
 * folds one slot's line (`row-fit.ts`), so each slot is shown by its fold's own press (it chooses no slot) before
 * its plates are read. */
async function fxSeen(lf, extra = {}) {
  const units = (slot) => row(slot).map((u) => ({ id: u.id, kind: u.kind, state: u.state, bypass: u.bypass, source: u.source ?? null, params: u.params ?? null }));
  const platesOf = async (slot) => {
    await show(slot);
    return [...document.querySelectorAll(`.slot--${'ab'[slot]} .unit`)].map((el) =>
      [el.dataset.kind, Number(el.dataset.unit), el.querySelector('.plate__lamp')?.getAttribute('aria-pressed') === 'true']);
  };
  return { units: units(0), unitsB: units(1), plates: await platesOf(0), platesB: await platesOf(1), held: [...lf.midi.heldNotes()], active: lf.activeSlot(),
    rate: engineDevice()?.sampleRate, levelB: slotLevel(1), ...extra };
}
/** A face knob (`UnitFace.tsx` FaceKnob) as the keyboard turns it: its face opened by the plate's name, the key on
 * the knob, the value on the feed, the face closed by its own close button. Skipped under `--no-knob`. */
async function faceKnob(slot, name, id, knob, key, param, value) {
  if (control === '--no-knob') return log2(`negative control: ${name} ${knob} not turned`);
  await show(slot);
  if (!label(`${name} ${knob}`)) label(`${name}: parameters`)?.click();
  const el = await soft(`the ${name} face's ${knob} knob`, () => label(`${name} ${knob}`), 3000);
  if (!el) return;
  el.focus();
  el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
  await soft(`${param} ${value} on the feed`, () => row(slot).find((u) => u.id === id)?.params?.[param] === value);
  label(`Close the ${name}`)?.click();
  await soft(`the ${name} face closed`, () => !label(`${name} ${knob}`), 3000);
  document.activeElement?.blur();
}
/** A plate's lamp (`ChainLine.tsx`), then its bypass on the feed. Skipped under `--no-lamp`. */
async function lamp(slot, name, id, bypass) {
  if (control === '--no-lamp') return log2(`negative control: the ${name} lamp not pressed`);
  await show(slot);
  label(`${name} on`)?.click();
  await soft(`${name} bypass ${bypass} on the feed`, () => row(slot).find((u) => u.id === id)?.bypass === bypass);
}
/** An IN FX kind toggle: in chain mode the page draws no IN FX row (`engine-store.ts` `engineInputSends`,
 * `InstrumentSlot.tsx`), so the probe runs the action a learned pedal or key runs (`actions.ts` `runAction`,
 * `Toggle.Units` of the kind in both chains); no on-screen control is pressed. Skipped under `--no-row`. */
async function inFxRow(id, kind, slot, unit, bypass) {
  if (control === '--no-row') return log2(`negative control: ${id} not run`);
  runAction(id);
  await soft(`${kind} bypass ${bypass} on the feed`, () => row(slot).find((u) => u.id === unit)?.bypass === bypass);
}
/** A held key (C4, PC key A) over the phase's capture, then up. */
async function heldFx(lf, phase) {
  await keyDown(lf);
  await request(phase, { seen: await fxSeen(lf) });
  await keyUp(lf);
}

async function fx(lf) {
  const scanned = await lf.platform.pluginHost.scanPlugins(false);
  const names = scanned.map((p) => `${p.name} (${p.format.toUpperCase()})`).sort();
  if (JSON.stringify(names) !== JSON.stringify(['LF Test Tone (CLAP)'])) throw new Error(`Unexpected private scan: ${JSON.stringify(scanned)}`);
  log(`Private scan: ${names.join(', ')}`);
  lf.layoutStore.setKeyboardPlacement('bottom');
  await until('the on-screen keyboard (its PC keys)', () => document.querySelector('.kb__keys'));

  // 2-4: REVERB from slot A's + on the live input; its face's LEVEL to 1, then 0.
  const reverb = await addNew('REVERB', 0);
  await request('reverb-added', { seen: await fxSeen(lf) });
  await faceKnob(0, 'REVERB', reverb, 'level', 'End', 'reverbLevel', 1);
  await sleep(RING_OUT);
  await request('reverb-level-1', { seen: await fxSeen(lf) });
  await faceKnob(0, 'REVERB', reverb, 'level', 'Home', 'reverbLevel', 0);
  await sleep(RING_OUT);
  await request('reverb-level-0', { seen: await fxSeen(lf) });

  // 5: back to 1; a capture, the lamp at once (its tail still ringing), a capture, and one after the ring-out.
  await faceKnob(0, 'REVERB', reverb, 'level', 'End', 'reverbLevel', 1);
  await sleep(RING_OUT);
  await request('reverb-lamp-before', { seen: await fxSeen(lf) });
  await lamp(0, 'REVERB', reverb, true);
  await request('reverb-lamp', { seen: await fxSeen(lf) });
  await sleep(RING_OUT);
  await request('reverb-lamp-rung', { seen: await fxSeen(lf) });
  await lamp(0, 'REVERB', reverb, false);

  // 6: LF Test Tone, then OTT, from slot B's + (the keys follow the tone's add to slot B); on, then its lamp.
  const tone = await addNew(names[0], 1);
  await soft('the keys slot B', () => lf.activeSlot() === 1, 3000);
  let ott = null;
  if (control === '--no-add') await log2("negative control: OTT's + item not pressed");
  else ott = await addNew('OTT', 1);
  await soft('[tone, ott] seated in slot B', () => row(1).map((u) => u.id).join() === [tone, ott].join() && row(1).every((u) => u.state === 'seated'));
  await sleep(RING_OUT);
  await heldFx(lf, 'ott-on');
  await lamp(1, 'OTT', ott, true);
  await sleep(RING_OUT);
  await heldFx(lf, 'ott-lamp');
  await lamp(1, 'OTT', ott, false);

  // 7: the face's DEPTH to 0; then DEPTH 1, TIME 1, UP 0, DOWN 0.
  await faceKnob(1, 'OTT', ott, 'depth', 'Home', 'ottDepth', 0);
  await sleep(RING_OUT);
  await heldFx(lf, 'ott-depth-0');
  for (const [knob, key, param] of [['depth', 'End', 'ottDepth'], ['time', 'End', 'ottTime'], ['upward', 'Home', 'ottUpward'], ['downward', 'Home', 'ottDownward']]) {
    await faceKnob(1, 'OTT', ott, knob, key, param, key === 'End' ? 1 : 0);
  }
  await sleep(RING_OUT);
  await heldFx(lf, 'ott-set');

  // 8, 9: the IN FX kind toggles (the learned pedal/key actions): REVERB off, the pulse dry, then the held tone
  // (the OTT still processing); back on; OTT off under the held tone, the pulse ringing; back on.
  await inFxRow('inFxReverb', 'REVERB', 0, reverb, true);
  await sleep(RING_OUT);
  await request('row-reverb', { seen: await fxSeen(lf) });
  await heldFx(lf, 'row-reverb-ott');
  await inFxRow('inFxReverb', 'REVERB', 0, reverb, false);
  await inFxRow('inFxOtt', 'OTT', 1, ott, true);
  await sleep(RING_OUT);
  await heldFx(lf, 'row-ott');
  await inFxRow('inFxOtt', 'OTT', 1, ott, false);

  // 10: 44.1 kHz and a reopen; the REVERB's tail, then the OTT's level.
  await lf.platform.engine.close();
  await request('change-rate', { seen: await fxSeen(lf) });
  const device = await lf.platform.engine.open({ backend: 'Jack', input: null, output: null, inputChannels: [0, 1], buffer: 512, sampleRate: 44100 });
  if (device.sampleRate !== 44100 || device.inputName !== 'fixture_src' || device.outputName !== 'fixture_out') {
    throw new Error(`Unexpected reopened device: ${JSON.stringify(device)}`);
  }
  await soft('the feed at 44.1 kHz', () => engineDevice()?.sampleRate === 44100);
  await soft('both chains seated after the reopen', () => row(0).length === 1 && row(1).length === 2 && [...row(0), ...row(1)].every((u) => u.state === 'seated'));
  await sleep(1500); // a key at once after a rate-change reopen is lost (`src-tauri/OPEN-THREADS.md`; phase 9 of --sources)
  await request('reopen-reverb', { seen: await fxSeen(lf) });
  await sleep(RING_OUT);
  await heldFx(lf, 'reopen-ott');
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
  else if (window.__chainFx) await fx(lf);
  else if (window.__chainExternal) await external(lf);
  else await builtins();
  await request('done');
} catch (error) {
  await request('failed', { message: String(error?.message ?? error) });
}
