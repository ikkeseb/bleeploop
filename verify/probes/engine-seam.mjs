/**
 * Engine mode's UI seam, on the web engine fake (`src/platform/host.web.ts`). An init script sets
 * `window.__lfEngineFake` before the app loads, so it boots in engine mode against the fake host; the
 * probe then drives the real UI and scripts the feed through `__lf.native`:
 *
 * - boot: the saved device opens once (WASAPI in the browser, the saved buffer); the first reset frame
 *   gets what the UI persists and owns (master and click level; the note target, through `input`), not defaults the
 *   engine has; no AudioContext is ever built (the app has no Web Audio path);
 * - gesture → command: a step on the tempo, CLICK (the engine's toggle, shown from the `Toggled` the fake answers), the
 *   lane core (its pointerdown selects), Space (the engine's
 *   hands-free `Action`), a lane volume, no MIC (a slot set to Off goes live instead: `slot-sources.mjs`),
 *   a PC key (its note to native MIDI's router, `__lf.native.inputSent`, by its owner `key:<code>`), the
 *   FIXED key's bars over a committed loop (a bar at a time up to the loop, whole loops past it: F14; its bars
 *   take a step only while FIXED is on) and before one (what a lane holds at the tempo), the take chain
 *   (CHAIN only on an EMPTY lane while FIXED is on, sending `SetChain` and lit by the feed's `chained`,
 *   never its own flip; the chained wells, NEXT on the lane after
 *   the recording one through a scripted handoff; FIXED off: PLAY again, a waiting mark in its title), IN FX
 *   (ECHO, RING MOD and OTT switches and parameters, their persisted values, the engaged pill and an adopted OTT depth clamped on screen),
 *   ⧉ COPY and ↔ WIDE in the lane's EDIT menu (`Copy`, `CopyWide`; the `copyWide` action is the engine's
 *   `CopyWide`, on its own selection or a named track);
 * - frame → DOM: a count-in (ARMED, the numeral, the beat LED, the BPM lock), a beat LED shown when the
 *   beat is heard (its frame and the output latency against the clock anchor), a live take, a committed
 *   loop (PLAYING, the loop readout, a moving progress line from the clock anchor), the record meter, a
 *   refusal on its lane, the selection, a COPY carrying the lane's volume (the copy's `Mix`, which the
 *   fake reports as the engine does), a lane's mix kept when it only goes EMPTY and reset by `Cleared`'s
 *   `Mix`, a multiply take's record head sweeping its window (the canvas),
 *   a later take's wait as the engine's beats tell it (a count-in from stopped loops: its row of beats, the
 *   one lit, inside the well and apart at 960x600 and 1600x900, no head on the canvas; an arm beside a playing loop: WAITING FOR DOWNBEAT with a loop countdown, the
 *   head; a cancelled count leaving no numeral behind, a beat still to be shown included; a
 *   cancel and a re-arm in one frame; the row and no head from the frame the count's first beat
 *   arrives, the numeral when it is heard; a cancelled count's late beat leaving a newer numeral up; a
 *   reset frame restoring the row and its numeral mid-count, keeping the row without a lit beat
 *   after the downbeat, and leaving the next arm uncounted once the take starts),
 *   and a reload's reset frame whose remembered settings are adopted (the input sends it lacks are sent
 *   from what the UI kept).
 *
 * Cannot see the native engine, the Rust mirror of the wire, Tauri IPC or any timing: the fake answers
 * no command by itself but a lane's mix (its `Mix`) and a toggle (its `Toggled`), so every other state the
 * DOM shows here was scripted.
 * Run: pnpm probe engine-seam
 */
import assert from 'node:assert/strict';
import { probe } from '../harness/probe.ts';

const RATE = 48000;
const BAR = 2 * RATE; // one 4/4 bar at 120 BPM

const lane = (state, extra = {}) => ({
  state,
  length: 0,
  armed: false,
  autoArmed: false,
  canUndo: false,
  canReverse: false,
  reversed: false,
  stopAt: null,
  fading: false,
  retakePass: 0,
  ...extra,
});
const laneEvent = (i, info, frame = 0) => ({ Lane: { frame, lane: i, info } });
/** The clock anchor with `frame` rendering now: a beat at that frame is heard at once (heard lag 0). */
const anchorAt = (frame) => ({ frame, atMs: Date.now(), rate: RATE, grid: 0 });
const transport = (master, locked, bpm = 120) => ({ Transport: { frame: 0, master, bpm, locked } });

await probe(async ({ open }) => {
  const { page } = await open({
    viewport: { width: 1600, height: 900 },
    init: (p) =>
      p.addInitScript(() => {
        window.__lfEngineFake = true;
        window.__audioContexts = [];
        const Native = window.AudioContext;
        window.AudioContext = class extends Native {
          constructor(...args) {
            super(...args);
            window.__audioContexts.push(new Error('AudioContext built').stack);
          }
        };
      }),
  });

  let seq = 0;
  const emit = (frame) =>
    page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
  const sent = () => page.evaluate(() => window.__lf.native.sent.slice());
  const clearSent = () => page.evaluate(() => void (window.__lf.native.sent.length = window.__lf.native.inputSent.length = 0));
  /** What the UI sent native MIDI's router (`input`): notes, note targets. */
  const inputSent = () => page.evaluate(() => window.__lf.native.inputSent.slice());
  /** Wait until the sent log holds `count` commands, then return them. */
  const sentAtLeast = async (count) => {
    await page.waitForFunction((n) => window.__lf.native.sent.length >= n, count, { timeout: 5000 });
    return sent();
  };
  // Hand the keys back to the window handlers (a focused field or slider keeps them).
  const blur = () => page.evaluate(() => (document.activeElement instanceof HTMLElement ? document.activeElement.blur() : undefined));
  const lanes = page.locator('.lp-lane');
  const well = (i) => lanes.nth(i).locator('.lp-lane__wellmsg');
  /** The count-in's row on a lane, and the beat lit in it. */
  const counting = async (i) => (await lanes.nth(i).locator('.lp-lane__ahead.is-counting').count()) === 1;
  const count = (i) => lanes.nth(i).locator('.lp-lane__ahead .is-now');

  // ── Boot ──────────────────────────────────────────────────────────────────────────────────────
  await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });
  const opened = await page.evaluate(() => window.__lf.native.opened);
  console.log('opened', JSON.stringify(opened));
  assert.deepEqual(opened, [{ backend: 'Wasapi', input: null, output: null, inputChannels: [null, null], buffer: 256, sampleRate: null }]);
  assert.deepEqual(await sent(), [], 'nothing is sent before the feed says what the engine has');

  // The reset frame a subscribe starts with, from a fresh engine: every lane EMPTY, no master, the device
  // and its clock, and no remembered settings. The UI sends what it persists and what it owns only.
  await emit({
    reset: true,
    settings: [],
    events: [...[0, 1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty'))), transport(0, false), { Selected: { frame: 0, lane: 0 } }],
    anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
  });
  const boot = await sentAtLeast(1);
  console.log('first reset sent', JSON.stringify(boot));
  for (const expected of [
    { SetMasterVolume: 1 }, { SetClickVolume: 0.7 }, { SetInputSend: ['ott', false] },
    { SetInputSendParam: ['ottDepth', 0.5] }, { SetInputSendParam: ['ottTime', 0.5] },
    { SetInputSendParam: ['ottUpward', 1] }, { SetInputSendParam: ['ottDownward', 1] },
  ]) {
    assert.ok(boot.some((c) => JSON.stringify(c) === JSON.stringify(expected)), `the first reset sends ${JSON.stringify(expected)}`);
  }
  const bootInput = await inputSent();
  assert.ok(
    bootInput.some((e) => JSON.stringify(e) === JSON.stringify({ selectTarget: { slot: 0, target: { Builtin: 'lead' } } })),
    `the first reset routes the notes to slot A's Lead: ${JSON.stringify(bootInput)}`,
  );
  assert.ok(!boot.some((c) => c.SetVolume || c.SetMetronome !== undefined), 'defaults the engine already has are not pushed');

  // ── Gestures → commands ───────────────────────────────────────────────────────────────────────
  await clearSent();
  // The tempo on the display steps by the value gesture (`value-drag.ts`): ArrowUp on the focused tempo.
  await page.locator('.transport__bpm-num').press('ArrowUp');
  assert.deepEqual(await sentAtLeast(1), [{ SetBpm: 121 }], 'a step up on the tempo sends SetBpm');
  // The engine echoes the tempo on the feed; nothing changes until it does.
  assert.equal(await page.locator('.transport__bpm-num').textContent(), '120');
  await emit({ events: [transport(0, false, 121)] });
  assert.equal(await page.locator('.transport__bpm-num').textContent(), '121');

  await clearSent();
  await page.getByRole('button', { name: 'Metronome click' }).click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: 'Click' } }], "CLICK sends the engine's toggle");
  assert.equal(await page.getByRole('button', { name: 'Metronome click' }).getAttribute('aria-pressed'), 'true', "CLICK shows the engine's Toggled");

  await clearSent();
  await lanes.nth(0).locator('.lp-core').click();
  assert.deepEqual(await sentAtLeast(2), [{ SelectTrack: 0 }, { RecDub: 0 }], 'the lane core selects, then REC/DUB');

  // ── A count-in, then the take, on the feed ────────────────────────────────────────────────────
  await emit({
    events: [
      laneEvent(0, lane('Recording', { armed: true })),
      transport(0, true, 121),
      { Beat: { frame: 0, beatInBar: 0, countLeft: 4, clicked: true } },
    ],
    anchor: anchorAt(0),
  });
  assert.equal(await lanes.nth(0).getAttribute('data-state'), 'armed');
  assert.equal(await count(0).textContent(), '4');
  assert.ok(await page.locator('.transport__bpm-group--locked').isVisible(), 'the BPM group reads locked');
  assert.ok(await page.locator('.transport__bpm-num').isDisabled(), 'the tempo is disabled while locked');
  assert.ok(await page.locator('.transport__beat').nth(0).evaluate((el) => el.classList.contains('on')), 'beat LED 1 lit');

  await emit({ events: [{ Beat: { frame: 12000, beatInBar: 1, countLeft: 3, clicked: true } }], anchor: anchorAt(12000) });
  assert.equal(await count(0).textContent(), '3');
  assert.ok(await page.locator('.transport__beat').nth(1).evaluate((el) => el.classList.contains('on')), 'beat LED 2 lit');
  assert.equal(await page.locator('.transport__pos-v').textContent(), '—', 'a count-in is no position');

  await emit({ events: [laneEvent(0, lane('Recording')), { Beat: { frame: BAR, beatInBar: 0, countLeft: 0, clicked: true } }], anchor: anchorAt(BAR) });
  assert.equal(await lanes.nth(0).getAttribute('data-state'), 'rec');
  assert.equal(await lanes.nth(0).locator('.lp-lane__state').textContent(), 'REC');
  assert.equal((await lanes.nth(0).locator('.lp-core__word').textContent()).trim(), 'LOOP', 'the big key says what its next press gives, which carries REC past colour (D14)');

  // The take that sets the loop's length counts its bars, in the display's large figure: 5.2 beats in at 121 BPM.
  await emit({ anchor: anchorAt(Math.round((5.2 * RATE * 60) / 121)) });
  await page.waitForFunction(() => /^2\.[2-4]$/.test(document.querySelector('.transport__pos-v').textContent), undefined, { timeout: 1500 });
  assert.ok(await page.locator('.transport__glass').evaluate((el) => el.classList.contains('has-loop')), 'a first take shows its position large');
  assert.equal((await page.locator('.transport__loop-v').textContent()).trim(), '—', 'and promises no loop length');

  // ── The committed loop: state, readout, a playhead from the clock anchor ──────────────────────
  const committed = lane('Playing', { length: BAR, canReverse: true });
  await emit({
    events: [laneEvent(0, committed), transport(BAR, true, 120)],
    anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 },
    peaks: [{ lane: 0, start: 0, count: 3, min: [-0.5, -0.2, -0.1], max: [0.5, 0.2, 0.1] }],
    meter: { peak: [0, 0], clip: [false, false], record: 0.5 },
  });
  assert.equal(await lanes.nth(0).getAttribute('data-state'), 'play');
  assert.equal(await lanes.nth(0).locator('.lp-lane__state').textContent(), 'PLAYING');
  const readout = (await page.locator('.transport__loop-v').textContent()).replace(/\s+/g, ' ').trim();
  console.log('loop readout', readout);
  assert.match(readout, /^1 BAR$/, 'LOOP reads the bars only');
  const loopTitle = await page.locator('.transport__loop').getAttribute('title');
  console.log('loop title', loopTitle);
  assert.equal(loopTitle, 'Master loop length: 1 bar, 2.0 s', "the seconds live in the read-out's title");
  const dial = page.locator('.transport__progress-line line[stroke-dashoffset]');
  const offsetAt = async () => Number(await dial.getAttribute('stroke-dashoffset'));
  const first = await offsetAt();
  await page.waitForTimeout(300);
  const second = await offsetAt();
  console.log('progress line', first, '→', second);
  assert.notEqual(first, second, "the display's progress line moves with the extrapolated clock");
  const lvl = await page.locator('.transport__inmeter').evaluate((el) => Number(el.style.getPropertyValue('--lvl')));
  console.log('meter --lvl', lvl);
  assert.ok(Math.abs(lvl - 0.9) < 0.02, 'record tap reads −6 dBFS with silent device inputs');
  const waitForLevel = (level) => page.waitForFunction((expected) =>
    parseFloat(document.querySelector('.transport__inmeter').style.getPropertyValue('--lvl')) === expected, level, { timeout: 5000 });
  await emit({ meter: { peak: [0, 0], clip: [false, false], record: 0.51 } });
  await waitForLevel(0.903); // A change smaller than one sensitivity step still moves the bar.
  await emit({ meter: { peak: [0.75, 1], clip: [false, true], record: 0 } });
  await waitForLevel(0);

  // ── A refusal names its reason on the lane; the selection follows the feed ───────────────────
  await clearSent();
  await blur();
  await page.keyboard.press('Space');
  assert.deepEqual(await sentAtLeast(1), [{ Action: 'RecDub' }], 'Space sends the engine action');
  await emit({ events: [{ Refused: { frame: BAR, lane: 0, reason: 'PlayFirst' } }] });
  assert.match(await well(0).textContent(), /play first to overdub/);
  assert.ok(await lanes.nth(0).evaluate((el) => el.classList.contains('is-cued')), 'lane 1 carries the cue');
  await emit({ events: [{ Selected: { frame: BAR, lane: 2 } }] });
  assert.equal(await lanes.nth(2).getAttribute('aria-current'), 'true');

  // ── The lane mix is the engine's: a volume, and COPY carrying it as the copy's `Mix` ─────────────
  // The fake reports a lane's mix as the engine does (`Mix`, once it changes); the fader shows its
  // gesture's value until then (`verify/probes/lane-mix.mjs` holds the overlay's rules).
  const volumeOf = (i) => page.getByRole('slider', { name: `Track ${i + 1} volume` }).inputValue();
  const engineVolume = (i) => page.evaluate((l) => window.__lf.looper.trackVolume(l), i);
  await clearSent();
  await page.getByRole('slider', { name: 'Track 1 volume' }).fill('80');
  assert.deepEqual(await sentAtLeast(1), [{ SetVolume: [0, 0.8] }], 'the fader sends SetVolume');
  await page.waitForFunction(() => window.__lf.looper.trackVolume(0) === 0.8, undefined, { timeout: 5000 });
  // ↔ WIDE sits beside ⧉ COPY in the lane's EDIT menu on a committed lane while a lane is free, each
  // sending its own command and closing the menu. A press in a lane selects it first (`SelectTrack`): the
  // edit's own command follows.
  const edit = lanes.nth(0).getByRole('button', { name: 'Edit track 1', exact: true });
  const menu = page.getByRole('dialog', { name: 'Edit track 1' });
  const editOf = async (name) => {
    await edit.click();
    return menu.getByRole('button', { name, exact: true });
  };
  const pillSent = async () => (await sentAtLeast(1)).filter((c) => c.SelectTrack === undefined);
  await clearSent();
  const wide = await editOf('Copy track 1 wide to the first empty track');
  assert.equal((await wide.locator('.edit__word').textContent()).trim(), '↔WIDE');
  await wide.click();
  assert.deepEqual(await pillSent(), [{ CopyWide: 0 }], '↔ WIDE sends CopyWide');
  await menu.waitFor({ state: 'detached' });
  await clearSent();
  await (await editOf('Copy track 1 to the first empty track')).click();
  assert.deepEqual(await pillSent(), [{ Copy: 0 }], '⧉ COPY sends Copy');
  await menu.waitFor({ state: 'detached' });
  await clearSent();
  for (const target of [null, 2]) await page.evaluate((t) => import('/src/app/actions.ts').then((m) => m.runAction('copyWide', t)), target);
  assert.deepEqual(await sentAtLeast(2), [{ Action: 'CopyWide' }, { ActionOn: [2, 'CopyWide'] }], "the copyWide action is the engine's");
  await emit({ events: [{ Copied: { frame: BAR, from: 0, to: 1, feedback: 1 } }, laneEvent(1, committed)] });
  await page.waitForFunction(() => window.__lf.looper.trackVolume(1) === 0.8, undefined, { timeout: 5000 });
  assert.equal(await volumeOf(1), '80', "COPY's Mix carries the volume");
  // A lane going EMPTY keeps its mix (an aborted take); only the engine's CLEAR resets it.
  await clearSent();
  await emit({ events: [laneEvent(1, lane('Empty'))] });
  assert.equal(await volumeOf(1), '80', 'EMPTY alone keeps the mix');
  await emit({ events: [{ Cleared: { frame: BAR, lane: 1 } }] });
  await page.waitForFunction(() => window.__lf.looper.trackVolume(1) === 1, undefined, { timeout: 5000 });
  assert.equal(await volumeOf(1), '100', "Cleared's Mix resets the mix");
  assert.equal(await engineVolume(0), 0.8, 'the source keeps its own');
  assert.deepEqual(await sent(), [], 'the engine reset its own mix: nothing is sent');

  // ── No MIC, and the play path ─────────────────────────────────────────────────────────────────
  assert.equal(await page.getByRole('button', { name: 'Mic / line input' }).count(), 0, 'engine mode has no MIC button');

  await blur();
  await clearSent();
  await page.keyboard.down('a');
  await page.keyboard.up('a');
  await page.waitForFunction(() => window.__lf.native.inputSent.some((e) => e.note && !e.note.on), undefined, { timeout: 5000 });
  const played = (await inputSent()).filter((e) => e.note).map((e) => e.note);
  console.log('play path', JSON.stringify(played));
  const on = played.find((n) => n.on);
  assert.ok(on, 'a PC key sends its note to the router');
  assert.equal(on.owner, 'key:KeyA', 'owned by its physical key');
  assert.ok(Number.isInteger(on.velocity) && on.velocity > 0 && on.velocity <= 127, 'velocity is MIDI 1..127');
  assert.deepEqual(played.at(-1), { owner: 'key:KeyA', note: on.note, velocity: 0, on: false }, 'its release lets go of it');
  assert.ok(!(await sent()).some((c) => c.NoteOn || c.NoteOff !== undefined), 'no note goes past the router (engine_send)');

  // ── IN FX: the input sends, a rig setting the UI keeps ────────────────────────────────────────────
  // Wide, the four are plates in slot A's line: each its power lamp (the send's toggle) and its settings
  // under its chevron, saying what it acts on.
  assert.equal(await page.getByRole('button', { name: 'Input effects' }).count(), 0, 'wide, the input effects show as four plates');
  const echoLamp = page.getByRole('button', { name: 'Input echo', exact: true });
  await clearSent();
  await echoLamp.click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: { Send: 'echo' } } }], "ECHO's lamp sends the engine's toggle");
  assert.equal(await echoLamp.getAttribute('aria-pressed'), 'true', "ECHO's lamp shows the engine's Toggled");
  const echoSettings = page.getByRole('button', { name: 'Settings for input Echo', exact: true });
  await echoSettings.click();
  const echoPop = page.getByRole('dialog', { name: 'Input echo settings' });
  await echoPop.waitFor();
  assert.match(await echoPop.textContent(), /both slots/, 'its settings say it acts on both slots');
  await clearSent();
  await echoPop.getByRole('slider', { name: 'Echo level' }).fill('0.6');
  assert.deepEqual(await sentAtLeast(1), [{ SetInputSendParam: ['echoLevel', 0.6] }], "the plate's level slider sends its value");
  await page.keyboard.press('Escape');
  await echoPop.waitFor({ state: 'detached' });
  assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('aria-label')), 'Settings for input Echo', 'Escape returns focus to its chevron');
  await clearSent();
  await echoLamp.click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: { Send: 'echo' } } }], 'a second press switches it off');
  assert.equal(await echoLamp.getAttribute('aria-pressed'), 'false');
  // Narrow, the four fold into one IN FX plate whose popover holds them, lit while any is on.
  await page.setViewportSize({ width: 1000, height: 900 });
  const infx = page.getByRole('button', { name: 'Input effects' });
  await infx.waitFor();
  const engaged = () => infx.evaluate((el) => el.classList.contains('is-on'));
  const dialog = page.getByRole('dialog', { name: 'Input effects' });
  assert.equal(await engaged(), false, 'IN FX starts off');
  await infx.click();
  await dialog.waitFor();
  const ott = dialog.getByRole('button', { name: 'Input OTT', exact: true });
  const depth = dialog.getByRole('slider', { name: 'OTT depth' });
  await clearSent();
  await ott.click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: { Send: 'ott' } } }], "OTT sends the engine's toggle");
  assert.equal(await ott.getAttribute('aria-pressed'), 'true');
  assert.equal(await engaged(), true, 'OTT alone lights IN FX');
  assert.equal(await page.evaluate(() => localStorage.getItem('lf.inputSend.ott')), '1');
  await clearSent();
  await depth.fill('0.8');
  assert.deepEqual(await sentAtLeast(1), [{ SetInputSendParam: ['ottDepth', 0.8] }]);
  // TIME, UP and DOWN send their own params and are kept, as DEPTH is, so a restart sends all four.
  for (const [name, key, v] of [['OTT time', 'ottTime', '0.2'], ['OTT up', 'ottUpward', '0.3'], ['OTT down', 'ottDownward', '0.6']]) {
    await clearSent();
    await dialog.getByRole('slider', { name }).fill(v);
    assert.deepEqual(await sentAtLeast(1), [{ SetInputSendParam: [key, Number(v)] }], `${name} sends ${key}`);
  }
  assert.deepEqual(
    await page.evaluate(() => ['ottDepth', 'ottTime', 'ottUpward', 'ottDownward'].map((k) => localStorage.getItem(`lf.inputSend.${k}`))),
    ['0.8', '0.2', '0.3', '0.6'],
    'all four OTT controls are kept',
  );
  await clearSent();
  await ott.click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: { Send: 'ott' } } }], 'a second press toggles it off');
  assert.equal(await engaged(), false, 'disabling the only effect clears IN FX');
  await clearSent();
  await page.getByRole('button', { name: 'Input echo' }).click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: { Send: 'echo' } } }], "ECHO sends the engine's toggle");
  assert.equal(await engaged(), true, 'IN FX reads engaged while a send is on');
  await clearSent();
  await page.getByRole('slider', { name: 'Echo level' }).fill('0.8');
  assert.deepEqual(await sentAtLeast(1), [{ SetInputSendParam: ['echoLevel', 0.8] }], 'the level slider sends its value');
  await clearSent();
  await page.getByRole('combobox', { name: 'Echo time' }).selectOption({ label: '1/16' });
  assert.deepEqual(await sentAtLeast(1), [{ SetInputSendParam: ['echoTime', 3] }], 'the division sends its index');
  const kept = await page.evaluate(() => [localStorage.getItem('lf.inputSend.echo'), localStorage.getItem('lf.inputSend.echoLevel')]);
  assert.deepEqual(kept, ['1', '0.8'], 'kept for the next launch');
  // RING MOD: its toggle and its Freq slider, in whole Hz; kept as the echo is, then switched off again.
  const ringToggle = page.getByRole('button', { name: 'Input ring mod' });
  await clearSent();
  await ringToggle.click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: { Send: 'ring' } } }], "RING MOD sends the engine's toggle");
  assert.equal(await ringToggle.getAttribute('aria-pressed'), 'true', "RING MOD shows the engine's Toggled");
  await clearSent();
  const ringFreq = page.getByRole('slider', { name: 'Ring mod freq' });
  await ringFreq.fill('900');
  assert.deepEqual(await sentAtLeast(1), [{ SetInputSendParam: ['ringFreq', 900] }], 'the Freq slider sends its Hz');
  const ringRead = await page.locator('.fxp-param', { has: ringFreq }).locator('.fxp-param__val').textContent();
  assert.equal(ringRead, '900 Hz', 'the Freq reads whole Hz with its unit');
  const keptRing = await page.evaluate(() => [localStorage.getItem('lf.inputSend.ring'), localStorage.getItem('lf.inputSend.ringFreq')]);
  assert.deepEqual(keptRing, ['1', '900'], 'the ring is kept for the next launch');
  await clearSent();
  await ringToggle.click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: { Send: 'ring' } } }], 'RING MOD switches off');
  assert.equal(await ringToggle.getAttribute('aria-pressed'), 'false', "and shows the engine's off");
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'detached' });
  assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('aria-label')), 'Input effects', 'Escape returns focus to IN FX');
  // The stage view (a pedal's press here: B with nothing focused) closes an open IN FX, whose portal it
  // would otherwise leave focusable behind the stage.
  await infx.click();
  await dialog.waitFor();
  await page.evaluate(() => /** @type {HTMLElement | null} */ (document.activeElement)?.blur());
  await clearSent();
  await page.keyboard.press('b');
  await page.locator('.sv').waitFor();
  await dialog.waitFor({ state: 'detached' });
  // The stage opens on SCOPE, the look that draws the engine's live columns, so the view asks for the
  // taps as it opens and lets them go as it closes. Nothing else in the app sends that command, and
  // the ask waits for the feed (the pre-feed assertion at the top of this probe is its other half).
  assert.deepEqual(await sentAtLeast(1), [{ SetScope: true }], 'the stage view opening on SCOPE asks the engine to fold the columns');
  await clearSent();
  await page.keyboard.press('b');
  await page.locator('.sv').waitFor({ state: 'detached' });
  assert.deepEqual(await sentAtLeast(1), [{ SetScope: false }], 'closing the stage view lets the taps go');

  // ── A WebView reload: the reset frame carries what the engine remembers, and the UI adopts it ─────
  await clearSent();
  await emit({
    reset: true,
    settings: [
      { SetMasterVolume: 0.6 },
      { SetInputSend: ['ott', true] },
      { SetInputSend: ['echo', false] },
      { SetMetronome: true },
      { SetVolume: [0, 0.5] },
      { SetFxBypass: [0, 'filter', false] },
    ],
    events: [laneEvent(0, committed), transport(BAR, true, 120), { Selected: { frame: BAR, lane: 0 } }],
    anchor: { frame: BAR, atMs: Date.now(), rate: RATE, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
  });
  const adopted = await sentAtLeast(1);
  console.log('second reset sent', JSON.stringify(adopted));
  assert.equal(await page.getByRole('slider', { name: 'Track 1 volume' }).inputValue(), '50', "the engine's lane volume is adopted");
  assert.equal(await page.getByRole('button', { name: 'Metronome click' }).getAttribute('aria-pressed'), 'true', "the engine's click is adopted");
  assert.equal(await page.getByRole('slider', { name: 'Master volume' }).getAttribute('aria-valuenow'), '60', "the engine's master volume is adopted");
  await infx.click();
  assert.equal(await ott.getAttribute('aria-pressed'), 'true', "the engine's OTT is adopted");
  assert.equal(await page.evaluate(() => localStorage.getItem('lf.inputSend.ott')), '1', "the engine's OTT is kept");
  assert.ok(
    !adopted.some((c) => c.SetVolume || c.SetMasterVolume !== undefined || c.SetInputSend?.[0] === 'ott' || c.SetMetronome !== undefined),
    'adopted settings are not pushed back',
  );
  assert.ok(adopted.some((c) => c.SetInputSendParam?.[0] === 'ottDepth' && c.SetInputSendParam[1] === 0.8), 'the kept OTT depth the engine lacks is sent');
  assert.ok(adopted.some((c) => c.SetClickVolume === 0.7), 'the persisted click volume the engine lacks is sent');
  assert.equal(await engaged(), true, "the adopted OTT lights IN FX");
  assert.equal(await dialog.getByRole('button', { name: 'Input echo' }).getAttribute('aria-pressed'), 'false');
  assert.ok(!adopted.some((c) => c.SetInputSend?.[0] === 'echo'), 'the adopted send is not pushed back');
  assert.ok(adopted.some((c) => JSON.stringify(c) === JSON.stringify({ SetInputSendParam: ['echoLevel', 0.8] })), 'the kept echo level the engine lacks is sent');
  assert.equal(await page.evaluate(() => localStorage.getItem('lf.inputSend.echo')), '0', "the engine's echo is kept");

  // The adopted depth is clamped in the store as well as on the slider.
  await emit({
    reset: true,
    settings: [{ SetInputSendParam: ['ottDepth', 3] }],
    events: [laneEvent(0, committed), transport(BAR, true, 120), { Selected: { frame: BAR, lane: 0 } }],
    anchor: { frame: BAR, atMs: Date.now(), rate: RATE, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
  });
  assert.equal(await page.evaluate(() => localStorage.getItem('lf.inputSend.ottDepth')), '1', 'an adopted OTT depth is clamped to one');
  assert.equal(await depth.inputValue(), '1');
  assert.equal(await depth.getAttribute('aria-valuetext'), '100 %');
  assert.equal(await dialog.locator('.fxp-param', { has: page.getByRole('slider', { name: 'OTT depth' }) }).locator('.fxp-param__val').textContent(), '100 %');
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'detached' });
  await page.setViewportSize({ width: 1600, height: 900 });

  // ── FIXED past the loop (F14 multiply): a bar at a time up to the loop, whole loops above it ─────
  await emit({ events: [laneEvent(0, lane('Playing', { length: 2 * BAR, canReverse: true })), transport(2 * BAR, true, 120)] });
  await clearSent();
  const fixedToggle = page.getByRole('button', { name: 'Fixed take length', exact: true });
  // The bars ride on the key (its value line); off, the key's value takes no gesture.
  const fixedBars = page.locator('.transport__fixed .k-key__v');
  await fixedToggle.press('ArrowUp');
  await page.waitForTimeout(100);
  assert.deepEqual(await sent(), [], 'FIXED off: a step on its bars sends nothing');
  await fixedToggle.click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: 'Fixed' } }]);
  assert.equal(await fixedToggle.getAttribute('aria-pressed'), 'true', "FIXED shows the engine's Toggled");
  assert.equal((await fixedBars.textContent()).trim(), '4 BARS', 'FIXED 4 over a 2-bar loop: two loops');
  assert.match(await fixedToggle.getAttribute('title'), /Longer: the loop grows to it in whole loops/);
  // A step on the key (ArrowUp / ArrowDown on the focused FIXED: the same steps its drag and wheel take).
  const more = () => fixedToggle.press('ArrowUp');
  const fewer = () => fixedToggle.press('ArrowDown');
  await clearSent();
  for (const step of [more, fewer, fewer, fewer]) await step();
  assert.deepEqual(await sentAtLeast(4), [{ SetFixedBars: 6 }, { SetFixedBars: 4 }, { SetFixedBars: 2 }, { SetFixedBars: 1 }]);
  await emit({ events: [laneEvent(0, lane('Playing', { length: 3 * BAR, canReverse: true })), transport(3 * BAR, true, 120)] });
  await clearSent();
  for (const step of [more, more, more, fewer]) await step();
  assert.deepEqual(await sentAtLeast(4), [{ SetFixedBars: 2 }, { SetFixedBars: 3 }, { SetFixedBars: 6 }, { SetFixedBars: 3 }], 'a 3-bar loop steps 1, 2, 3, 6');
  await clearSent();
  await more();
  await emit({ events: [laneEvent(0, committed), transport(BAR, true, 120)] });
  assert.equal((await fixedBars.textContent()).trim(), '6 BARS', 'over a 1-bar loop every bar is a whole loop');
  await fixedToggle.click();
  assert.deepEqual(await sentAtLeast(2), [{ SetFixedBars: 6 }, { Action: { Toggle: 'Fixed' } }]);

  // A multiply take's record head sweeps its window, not the old loop: FIXED 6 over the 1-bar loop,
  // three bars into the take, the head (the rec-red column on the canvas's top row) is halfway across.
  await clearSent();
  await fixedToggle.click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: 'Fixed' } }]);
  await emit({ events: [laneEvent(1, lane('Recording'), 0)], anchor: anchorAt(3 * BAR) });
  const recHeadAt = () =>
    lanes.nth(1).locator('canvas').evaluate((c) => {
      const row = c.getContext('2d').getImageData(0, 0, c.width, 1).data;
      const hits = [];
      for (let x = 0; x < c.width; x++) {
        const [r, g, b, a] = row.slice(4 * x, 4 * x + 4);
        if (a > 200 && r > 200 && g < 120 && b < 140) hits.push(x);
      }
      return hits.length ? hits[hits.length >> 1] / c.width : -1;
    });
  let headAt = -1;
  for (let tries = 0; tries < 40 && headAt < 0; tries++) {
    await page.waitForTimeout(50);
    headAt = await recHeadAt();
  }
  console.log('multiply take record head at', headAt.toFixed(3), 'of the lane');
  assert.ok(Math.abs(headAt - 0.5) < 0.05, `three bars into a 6-bar multiply the head is halfway (${headAt})`);
  assert.equal(await lanes.nth(1).locator('.lp-lane__remaining b').textContent(), '3', 'half a six-bar take remains');
  await emit({ events: [laneEvent(1, lane('Empty'))] });
  await clearSent();
  await fixedToggle.click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: 'Fixed' } }]);
  assert.equal(await fixedToggle.getAttribute('aria-pressed'), 'false', "FIXED shows the engine's off");
  // Off, the key still carries the bars it would take (its value line, hidden until it is on), and they take no step.
  assert.equal((await fixedBars.textContent()).trim(), '6 BARS', 'FIXED off keeps its bars on the key');
  await clearSent();
  await fixedToggle.press('ArrowDown');
  await page.waitForTimeout(100);
  assert.deepEqual(await sent(), [], 'FIXED off: its bars take no step');

  // Before a loop the key says what a 60-second lane holds at the tempo, and keeps the player's choice.
  await emit({ events: [laneEvent(0, lane('Empty')), transport(0, false, 120)] });
  await fixedToggle.click();
  for (let bars = 7; bars <= 16; bars++) await more();
  assert.equal((await fixedBars.textContent()).trim(), '16 BARS');
  await emit({ events: [transport(0, false, 60)] });
  assert.equal((await fixedBars.textContent()).trim(), '15 BARS', 'FIXED 16 at 60 BPM records 15 bars');
  await clearSent();
  await more();
  await page.waitForTimeout(100);
  assert.deepEqual(await sent(), [], 'a step up at the most a lane holds leaves the choice alone');
  await emit({ events: [transport(0, false, 120)] });
  assert.equal((await fixedBars.textContent()).trim(), '16 BARS', 'a faster tempo gives the 16 back');
  await fixedToggle.click();
  await emit({ events: [laneEvent(0, committed), transport(BAR, true, 120)] });
  await page.evaluate(() => document.activeElement?.blur());

  // ── The take chain: CHAIN on an EMPTY lane while FIXED is on, the engine's mark, NEXT in a running chain ──
  const chainKey = (i) => page.getByRole('button', { name: `Track ${i + 1} take chain`, exact: true });
  const chainKeys = () => page.locator('.lp-pb--chain').count();
  const wellText = async (i) => ((await well(i).count()) ? (await well(i).textContent()).trim() : '');
  assert.equal(await chainKeys(), 0, 'FIXED off: no lane shows CHAIN');
  await fixedToggle.click();
  await page.waitForFunction(() => document.querySelectorAll('.lp-pb--chain').length === 4, undefined, { timeout: 5000 });
  assert.equal(await chainKey(0).count(), 0, 'a lane holding a loop keeps its PLAY/STOP');
  // The key shows the feed's mark, never its own flip: held in the fake, the press changes nothing yet.
  await clearSent();
  await page.evaluate(() => void (window.__lf.native.holdApply = true));
  await chainKey(1).click();
  // Before a take, pointerdown selects the lane first.
  assert.deepEqual(await sentAtLeast(2), [{ SelectTrack: 1 }, { SetChain: [1, true] }], 'CHAIN sends the engine its mark');
  await page.waitForTimeout(100);
  assert.equal(await chainKey(1).getAttribute('aria-pressed'), 'false', 'CHAIN waits for the feed');
  await page.evaluate(() => void (window.__lf.native.holdApply = false));
  await page.waitForFunction(() => document.querySelector('button[aria-label="Track 2 take chain"]')?.getAttribute('aria-pressed') === 'true', undefined, { timeout: 5000 });
  await chainKey(2).click();
  await chainKey(3).click();
  await page.waitForFunction(() => document.querySelector('button[aria-label="Track 4 take chain"]')?.getAttribute('aria-pressed') === 'true', undefined, { timeout: 5000 });
  const chainedWells = await Promise.all([1, 2, 3, 4].map(wellText));
  console.log('chained wells', JSON.stringify(chainedWells));
  for (const i of [0, 1, 2]) assert.match(chainedWells[i], /^CHAIN\b/, `lane ${i + 2}'s well says it is in the chain`);
  assert.equal(chainedWells[3], '', 'an unchained EMPTY lane says nothing');
  // A running chain, scripted as the engine reports it: lane 2's chain take records (still chained), lanes
  // 3 and 4 wait; then lane 2 plays and lane 3 records, and the engine selects it.
  const chainedLane = (state, extra = {}) => lane(state, { chained: true, ...extra });
  await emit({ events: [laneEvent(1, chainedLane('Recording', { armed: true })), { Selected: { frame: 0, lane: 1 } }] });
  await clearSent();
  await chainKey(4).click();
  assert.deepEqual(await sentAtLeast(1), [{ SetChain: [4, true] }], 'arming: adding to CHAIN leaves REC/DUB on the take');
  await page.waitForFunction(() => document.querySelector('button[aria-label="Track 5 take chain"]')?.getAttribute('aria-pressed') === 'true', undefined, { timeout: 5000 });
  await emit({ events: [laneEvent(1, chainedLane('Recording')), laneEvent(2, chainedLane('Empty')), laneEvent(3, chainedLane('Empty'))] });
  await clearSent();
  await chainKey(4).click();
  assert.deepEqual(await sentAtLeast(1), [{ SetChain: [4, false] }], 'recording: removing from CHAIN leaves REC/DUB on the take');
  assert.equal(await wellText(2), 'NEXT', 'the lane after the recording one reads NEXT');
  assert.equal(await well(2).evaluate((el) => el.classList.contains('is-next')), true, 'NEXT wears its cue');
  assert.match(await wellText(3), /^CHAIN\b/, 'the lane after it still reads CHAIN');
  assert.equal(await wellText(1), '', 'the recording lane looks as any take does');
  await emit({ events: [laneEvent(1, lane('Playing', { length: BAR, canReverse: true })), laneEvent(2, chainedLane('Recording')), { Selected: { frame: 0, lane: 2 } }] });
  assert.equal(await wellText(3), 'NEXT', 'the handoff moves NEXT to the lane after');
  assert.equal(await lanes.nth(2).getAttribute('aria-current'), 'true', "the selection follows the engine's");
  // FIXED off: CHAIN is PLAY again and a mark left on a lane waits, said in PLAY's title, the well quiet.
  await emit({ events: [laneEvent(2, lane('Playing', { length: BAR, canReverse: true }))] });
  await clearSent();
  await fixedToggle.click();
  await page.waitForFunction(() => document.querySelectorAll('.lp-pb--chain').length === 0, undefined, { timeout: 5000 });
  assert.match(await lanes.nth(3).locator('.lp-pb--play').getAttribute('title'), /take chain/, 'a waiting mark is said on PLAY');
  assert.equal(await wellText(3), '', 'FIXED off: no chain in the well');
  await emit({ events: [1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty'))) });
  await emit({ events: [{ Selected: { frame: 0, lane: 0 } }] });

  // ── A later take's wait: counted in or not is the engine's to say (its beats' `countLeft`) ─────────
  const armed = lane('Recording', { armed: true });
  const stopped = lane('Stopped', { length: BAR, canReverse: true });
  const beat = (frame, countLeft) => ({ Beat: { frame, beatInBar: (4 - countLeft) % 4, countLeft, clicked: countLeft > 0 } });
  /** The armed lane's warm white head (--engaged) on the canvas's top row, 0..1 across it; -1: none drawn. */
  const armedHeadAt = (i) =>
    lanes.nth(i).locator('canvas').evaluate((c) => {
      const row = c.getContext('2d').getImageData(0, 0, c.width, 1).data;
      const hits = [];
      for (let x = 0; x < c.width; x++) {
        const [r, g, b, a] = row.slice(4 * x, 4 * x + 4);
        if (a > 200 && r > 230 && g > 220 && b > 200) hits.push(x);
      }
      return hits.length ? hits[hits.length >> 1] / c.width : -1;
    });
  /** Whether lane `i` draws a head in any of a few animation frames. */
  const armedHeadSeen = async (i) => {
    let seen = false;
    for (let tries = 0; tries < 8; tries++) {
      await page.waitForTimeout(40);
      seen ||= (await armedHeadAt(i)) >= 0;
    }
    return seen;
  };

  // (a) Every loop stopped, REC on an empty lane: the engine counts in (the count's first beat precedes
  // the lane's own event, as the engine emits them), and the lane reads as a first take's count-in does.
  let at = 20 * BAR + 1000;
  await emit({ events: [laneEvent(0, stopped, at)], anchor: anchorAt(at) });
  await emit({ events: [beat(at, 4), laneEvent(1, armed, at)], anchor: anchorAt(at) });
  assert.equal(await lanes.nth(1).getAttribute('data-state'), 'armed');
  assert.ok(await counting(1), 'a later take the engine counts in shows the count-in');
  assert.equal(await count(1).textContent(), '4');
  // The whole row, its lit beat and the record symbol it runs to, fits the well down to the native minimum window.
  for (const size of [{ width: 960, height: 600 }, { width: 1600, height: 900 }]) {
    await page.setViewportSize(size);
    const fit = await lanes.nth(1).locator('.lp-lane__well').evaluate((w) => {
      const r = (el) => el.getBoundingClientRect();
      const well = r(w), parts = [...w.querySelectorAll('.lp-lane__ahead > *')].map(r);
      return { parts: parts.length, inside: parts.every((b) => b.top >= well.top && b.bottom <= well.bottom && b.left >= well.left && b.right <= well.right),
        apart: parts.every((b, k) => k === 0 || b.left >= parts[k - 1].right) };
    });
    console.log(`count-in at ${size.width}x${size.height}:`, JSON.stringify(fit));
    assert.ok(fit.parts === 5 && fit.inside && fit.apart, `the count-in's four beats and record symbol fit the well, apart, at ${size.width}x${size.height}`);
  }
  assert.equal(await armedHeadSeen(1), false, 'no head rides the stopped loop during the count');
  for (const left of [3, 2, 1]) {
    at += BAR / 4;
    await emit({ events: [beat(at, left)], anchor: anchorAt(at) });
    assert.equal(await count(1).textContent(), String(left), `the count shows ${left}`);
    assert.ok(await counting(1), 'still counted in');
  }
  // The downbeat: the loops restart and the count is over; the lane, still armed for its alignment,
  // keeps the word it had and shows no numeral.
  at += BAR / 4;
  await emit({ events: [laneEvent(0, committed, at), beat(at, 0)], anchor: anchorAt(at) });
  assert.ok(await counting(1), 'counted in until the lane leaves ARMED');
  assert.equal(await count(1).count(), 0, 'no numeral past the count');
  await emit({ events: [laneEvent(1, lane('Empty'), at)] });

  // (b) A loop plays, REC on an empty lane: the engine arms it for the loop boundary and counts nothing.
  await emit({ events: [laneEvent(1, armed, at), beat(at + BAR / 4, 0)], anchor: anchorAt(at + BAR / 4) });
  console.log('armed beside a playing loop:', JSON.stringify(await well(1).textContent()));
  assert.equal(await lanes.nth(1).getAttribute('data-state'), 'armed');
  assert.match(await well(1).textContent(), /WAITING FOR DOWNBEAT/, 'an arm beside a playing loop waits for the boundary');
  assert.equal(await count(1).count(), 0, 'no forced count while waiting for a loop');
  const remaining = lanes.nth(1).locator('.lp-lane__remaining');
  await remaining.waitFor({ state: 'visible', timeout: 2000 });
  assert.equal(await remaining.locator('b').textContent(), '3', 'one beat into the last bar leaves three');
  assert.equal(await remaining.locator('span').textContent(), 'COUNT-\nIN');
  assert.equal(await armedHeadSeen(1), true, 'the head rides the loop phase while it waits');
  await emit({ events: [laneEvent(0, committed, at), laneEvent(1, lane('Empty'), at)] });

  // (c) A count cancelled mid-way, then, before any new beat, an ordinary arm beside a playing loop:
  // the cancelled count's numeral is gone, so nothing reads as counted in.
  at += 4 * BAR;
  await emit({ events: [laneEvent(0, stopped, at)], anchor: anchorAt(at) });
  await emit({ events: [beat(at, 4), laneEvent(1, armed, at)], anchor: anchorAt(at) });
  await emit({ events: [beat(at + BAR / 4, 3)], anchor: anchorAt(at + BAR / 4) });
  assert.equal(await count(1).textContent(), '3');
  await emit({ events: [laneEvent(1, lane('Empty'), at + BAR / 4 + 100)] });
  await emit({ events: [laneEvent(0, committed, at + BAR / 4 + 200), laneEvent(1, armed, at + BAR / 4 + 300)] });
  console.log('armed after a cancelled count:', JSON.stringify(await well(1).textContent()));
  assert.match(await well(1).textContent(), /WAITING FOR DOWNBEAT/, 'a cancelled count does not make the next arm read counted in');
  assert.equal(await count(1).count(), 0, 'a cancelled count leaves no numeral behind');
  assert.equal(await armedHeadSeen(1), true, 'the head rides the phase again once the count is cancelled');
  await emit({ events: [laneEvent(1, lane('Empty'), at)] });

  // (d) A counted arm cancelled and an ordinary arm beside a playing loop, all in ONE feed frame: the
  // lane is ARMED before and after the frame, and still nothing of the cancelled count is left on it.
  at += 4 * BAR;
  await emit({ events: [laneEvent(0, stopped, at)], anchor: anchorAt(at) });
  await emit({ events: [beat(at, 4), laneEvent(1, armed, at)], anchor: anchorAt(at) });
  assert.equal(await count(1).textContent(), '4');
  await emit({ events: [laneEvent(1, lane('Empty'), at + 100), laneEvent(0, committed, at + 200), laneEvent(1, armed, at + 300)] });
  console.log('cancelled and re-armed in one frame:', JSON.stringify(await well(1).textContent()));
  assert.equal(await lanes.nth(1).getAttribute('data-state'), 'armed');
  assert.match(await well(1).textContent(), /WAITING FOR DOWNBEAT/, 'a cancel and a re-arm in one frame leave no count on the lane');
  assert.equal(await count(1).count(), 0, 'a cancel and a re-arm in one frame leave no numeral');
  await emit({ events: [laneEvent(1, lane('Empty'), at)] });

  // ── A beat is shown when it is heard: 0.3 s of frames ahead of the render clock, plus 0.1 s of output
  // latency, keeps the beat LED waiting ~0.4 s ───────────────────────────────────────────────────────
  const led = (k) => page.locator('.transport__beat').nth(k).evaluate((el) => el.classList.contains('on'));
  await emit({
    status: { backend: 'Wasapi', sampleRate: RATE, block: 256, inputName: 'Fake input', outputName: 'Fake output', alignFrames: 4800, inputFrames: 0, inputOpen: true },
    anchor: anchorAt(10 * BAR),
    events: [{ Beat: { frame: 10 * BAR + 14400, beatInBar: 2, countLeft: 0, clicked: true } }],
  });
  const t0 = Date.now();
  assert.equal(await led(2), false, 'the beat is not shown before it is heard');
  await page.waitForFunction(() => document.querySelectorAll('.transport__beat')[2].classList.contains('on'), undefined, { timeout: 2000, polling: 10 });
  const shownAfter = Date.now() - t0;
  console.log(`beat shown ${shownAfter} ms after its frame arrived (heard 400 ms later)`);
  assert.ok(shownAfter > 250 && shownAfter < 700, `the beat LED waited for the heard time (${shownAfter} ms)`);

  // A count beat still waiting to be heard when its count is cancelled shows no numeral afterwards: the
  // arm that follows, beside a playing loop, never reads as counted in (0.4 s until the beat is shown).
  at = 40 * BAR;
  await emit({ events: [laneEvent(0, stopped, at), beat(at + 14400, 3), laneEvent(1, armed, at)], anchor: anchorAt(at) });
  await emit({ events: [laneEvent(1, lane('Empty'), at + 100)] });
  await emit({ events: [laneEvent(0, committed, at + 200), laneEvent(1, armed, at + 300)] });
  await page.waitForTimeout(700);
  console.log('armed after a cancelled count whose beat was still to be shown:', JSON.stringify(await well(1).textContent()));
  assert.match(await well(1).textContent(), /WAITING FOR DOWNBEAT/, 'a cancelled count beat shown late starts no count');
  assert.equal(await count(1).count(), 0, 'a cancelled count beat shown late shows no numeral');
  await emit({ events: [laneEvent(1, lane('Empty'), at)] });

  // (e) The count is known from the frame its first beat ARRIVES, 0.6 s before that beat is heard: the
  // lane shows the row and draws no head at once, and the lit beat follows when the beat is heard.
  at = 44 * BAR;
  await emit({ events: [laneEvent(0, stopped, at), beat(at + 24000, 4), laneEvent(1, armed, at)], anchor: anchorAt(at) });
  const e0 = Date.now();
  const countingAtOnce = await counting(1);
  const numeralsAtOnce = await count(1).count();
  const headBeforeNumeral = await armedHeadSeen(1);
  console.log(`count beat received, not yet heard: counting ${countingAtOnce}, ${numeralsAtOnce} numeral(s), head ${headBeforeNumeral} (${Date.now() - e0} ms in)`);
  assert.ok(countingAtOnce, 'the count-in row from the frame the count beat arrives');
  assert.equal(numeralsAtOnce, 0, 'no numeral before the count beat is heard');
  assert.equal(headBeforeNumeral, false, 'no head from the frame the count beat arrives');
  await count(1).waitFor({ timeout: 2000 });
  console.log(`numeral shown ${Date.now() - e0} ms after its beat arrived (heard 600 ms later)`);
  assert.equal(await count(1).textContent(), '4', 'the numeral shows when the beat is heard');
  await emit({ events: [laneEvent(1, lane('Empty'), at)] });

  // (f) A cancelled count's beat, shown late, leaves a newer count's numeral alone: count A's beat is
  // heard 0.6 s on, the arm is cancelled, and count B's first beat (already heard: its frame is one
  // output latency behind the new anchor) puts up its numeral before A's beat is shown.
  at = 48 * BAR;
  await emit({ events: [beat(at + 24000, 3), laneEvent(1, armed, at)], anchor: anchorAt(at) });
  await emit({ events: [laneEvent(1, lane('Empty'), at + 100)] });
  await emit({ events: [beat(at, 4), laneEvent(1, armed, at + 4800)], anchor: anchorAt(at + 4800) });
  assert.equal(await count(1).textContent(), '4', "the newer count's numeral is up before the cancelled beat is shown");
  await page.waitForTimeout(900);
  const numeralAfter = (await count(1).count()) ? await count(1).textContent() : '';
  console.log("the newer count's numeral after the cancelled count's beat was shown:", JSON.stringify(numeralAfter));
  assert.equal(numeralAfter, '4', "a cancelled count's late beat does not clear a newer count's numeral");
  assert.ok(await counting(1), 'still counted in');
  await emit({ events: [laneEvent(1, lane('Empty'), at)] });

  // (g) A reload's reset frame replays the lanes as they are and the drained beats after them: a count's
  // last beats arrive with its lane already recording, so no lane ends that count, and the ordinary arm
  // that follows beside the playing loop must not read as counted in.
  at = 52 * BAR;
  await emit({
    reset: true,
    settings: [],
    events: [laneEvent(1, lane('Recording'), at), laneEvent(0, committed, at), transport(BAR, true, 120), beat(at - BAR / 4, 1), beat(at, 0)],
    anchor: anchorAt(at),
    meter: { peak: [0, 0], clip: [false, false] },
  });
  assert.equal(await lanes.nth(1).getAttribute('data-state'), 'rec');
  await emit({ events: [laneEvent(2, armed, at + 4800)], anchor: anchorAt(at + 4800) });
  console.log("armed after a reset frame carrying a count's last beats:", JSON.stringify(await well(2).textContent()));
  assert.equal(await lanes.nth(2).getAttribute('data-state'), 'armed');
  assert.match(await well(2).textContent(), /WAITING FOR DOWNBEAT/, "a reset frame's replayed count does not make the next arm read counted in");
  assert.equal(await count(2).count(), 0, "no numeral after a reset frame's replayed count");
  assert.equal(await armedHeadSeen(2), true, "the head rides the loop phase after a reset frame's replayed count");
  await emit({ events: [laneEvent(1, lane('Empty'), at), laneEvent(2, lane('Empty'), at)] });

  // (h) A reset between count beats replays the mirror's latest beat after the lanes and selection.
  // The beats are already heard (the anchor is beyond the output latency): no next live beat is needed.
  at = 56 * BAR;
  await emit({ events: [laneEvent(0, stopped, at), beat(at, 4), laneEvent(1, armed, at)], anchor: anchorAt(at + 9600) });
  assert.equal(await count(1).textContent(), '4');
  at += BAR / 4;
  await emit({
    reset: true,
    settings: [],
    events: [
      transport(BAR, true, 120),
      laneEvent(0, stopped, at),
      laneEvent(1, armed, at),
      ...[2, 3, 4].map((i) => laneEvent(i, lane('Empty'), at)),
      { Selected: { frame: at, lane: 1 } },
      beat(at, 3),
    ],
    anchor: anchorAt(at + 9600),
    meter: { peak: [0, 0], clip: [false, false] },
  });
  assert.equal(await lanes.nth(1).getAttribute('data-state'), 'armed');
  assert.ok(await counting(1), 'a reset restores the counted arm');
  assert.equal(await count(1).textContent(), '3', 'a reset restores the latest numeral without another beat');

  // The count has ended but alignment still holds the arm: replay its latest positive beat and downbeat.
  at += 3 * BAR / 4;
  await emit({
    reset: true,
    settings: [],
    events: [
      transport(BAR, true, 120),
      laneEvent(0, committed, at),
      laneEvent(1, armed, at),
      ...[2, 3, 4].map((i) => laneEvent(i, lane('Empty'), at)),
      { Selected: { frame: at, lane: 1 } },
      beat(at - BAR / 4, 1),
      beat(at, 0),
    ],
    anchor: anchorAt(at + 9600),
    meter: { peak: [0, 0], clip: [false, false] },
  });
  assert.equal(await lanes.nth(1).getAttribute('data-state'), 'armed');
  assert.ok(await counting(1), 'a reset keeps the count-in through alignment');
  assert.equal(await count(1).count(), 0, 'a reset after the downbeat restores no numeral');
  await emit({ events: [laneEvent(1, lane('Recording'), at + 9600)] });
  assert.equal(await lanes.nth(1).getAttribute('data-state'), 'rec');
  await emit({ events: [laneEvent(2, armed, at + 10000)] });
  assert.match(await well(2).textContent(), /WAITING FOR DOWNBEAT/, 'the next ordinary arm is uncounted after the restored count ends');
  assert.equal(await count(2).count(), 0, 'the restored count leaves no numeral on the next arm');
  await emit({ events: [laneEvent(1, lane('Empty'), at + 11000), laneEvent(2, lane('Empty'), at + 11000)] });

  // The app never builds an AudioContext: the engine plays everything.
  const contexts = await page.evaluate(() => window.__audioContexts);
  for (const stack of contexts) console.log(stack);
  assert.equal(contexts.length, 0, 'no AudioContext was constructed');
});
