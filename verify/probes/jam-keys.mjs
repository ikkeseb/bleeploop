/**
 * The golden jam's UI half, in engine mode on the web engine fake (`src/platform/host.web.ts`, the
 * `engine-seam` pattern: an init script sets `window.__lfEngineFake`, the probe scripts the feed through
 * `__lf.native` and reads what the UI sends). The jam itself (grid, takes, overdub, RETAKE, AUTO REC,
 * short takes, COPY/CLEAR, the gates and the CLEAR double press as the engine judges them) is lf-engine
 * `tests/golden_jam.rs`; what stays here is what the browser shows and sends:
 *
 * - KEYS, real key presses through the window handler (`src/app/transport-keys.ts` → `actions.ts`): a digit
 *   sends `SelectTrack`, Space `Action RecDub`, Backspace `Action Undo`, the arrows and PageUp/PageDown
 *   `Action PrevTrack`/`NextTrack`, Delete `Action Clear`, each once; the selection the UI shows is the
 *   feed's `Selected` (5,1,5,1,2,1,2,3 as the engine wraps it). An engine refusal shows its reason on its
 *   lane only and leaves by itself (1.6 s).
 * - CLEAR, ONE ARM FOR EVERY HAND, the engine's (`LaneInfo.clearArmed` on the feed): the lane's CLR pill, the
 *   Delete key and a learned pedal (native MIDI's `pressed`, its CLEAR sent natively) each press the
 *   engine's CLEAR and never send an outright `Clear`; one press leaves the loop in place; the pill reads
 *   CLR? and the well "press again to clear" exactly while the feed's lane says `clearArmed`, whichever
 *   hand armed it: no UI timer ends it early (it outlasts 2.5 s while the engine still says armed), a
 *   pedal's `pressed` does not take it down, a `ConfirmClear` alone (a late answer) raises nothing, and it
 *   goes when the lane says so; the engine's `Cleared` empties the lane. Either hand confirms what the
 *   other armed (mouse then key, key then mouse, pedal then mouse, mouse then pedal); CLR's confirming
 *   click sends no `SelectTrack` before it (a selection disarms the engine), while REC/DUB on an armed
 *   lane still selects it first.
 * - FEED → DOM: an AUTO REC arm reads LISTENING, "WAITING FOR INPUT", with the sensitivity on the AUTO REC
 *   key still live: the focused key steps it by keys (`SetAutoSensitivity`) and drives no looper action (AUTO
 *   sends the engine's AUTO REC toggle, and the button shows the `Toggled` the fake answers); a rolling RETAKE first take reads TAKE 3, and an EMPTY lane's core stays
 *   pressable as the approve gesture (while a plain take records, it is refused); the approved pass counts
 *   its bars on as it finishes while the next lane reads NEXT; `TakeRejected` and
 *   `PassDropped` each reach the player (a toast naming the lane) and the release log (one console.error).
 * - A TAKE THAT HEARS NOTHING says so on its lane while it runs: with nothing live and no instrument to play,
 *   from the REC press on, beside the count-in's numeral, gone at once when the slot goes live; with an input
 *   live, after a silent bar of the record tap, naming the input as the slot's control does, gone with the
 *   first sound for the rest of the take, an overdub judged apart. A take with sound, a synth nobody has
 *   played yet and an AUTO REC listen never show it. Played before any take, the word stands under LIVE. The lines fit the well at 1440, 1366 and 960.
 * - EXPORT (`src/session/export.ts`): while a lane overdubs, the Export button is disabled and the export
 *   refuses ("Finish the active recording"); the recovery's saves during a dub: `engine-dub-save`.
 *
 * Cannot see the native engine, Tauri IPC or any timing: the fake answers no command by itself but a
 * lane's mix and a toggle, so every state, selection, refusal and rejection the DOM shows was scripted; whether the engine wraps, confirms,
 * clears or rejects as scripted is lf-engine's (`tests/golden_jam.rs`, `tests/actions.rs`).
 * Run: pnpm probe jam-keys
 */
import assert from 'node:assert/strict';
import { isDeepStrictEqual } from 'node:util';
import { probe } from '../harness/probe.ts';

const RATE = 48000;
const BAR = 2 * RATE; // one 4/4 bar at 120 BPM
const MASTER = 2 * BAR;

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
const looping = (state, extra = {}) => lane(state, { length: MASTER, canReverse: true, ...extra });
const laneEvent = (i, info, frame = 0) => ({ Lane: { frame, lane: i, info } });
const transport = (master, locked) => ({ Transport: { frame: 0, master, bpm: 120, locked } });
const anchorAt = (frame) => ({ frame, atMs: Date.now(), rate: RATE, grid: 0 });

await probe(async ({ open }) => {
  const { page, consumeConsoleErrors } = await open({
    viewport: { width: 1600, height: 900 },
    init: (p) => p.addInitScript(() => void (window.__lfEngineFake = true)),
  });
  let seq = 0;
  const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
  const sent = () => page.evaluate(() => window.__lf.native.sent.slice());
  const clearSent = () => page.evaluate(() => void (window.__lf.native.sent.length = 0));
  const sentAtLeast = async (count) => {
    await page.waitForFunction((n) => window.__lf.native.sent.length >= n, count, { timeout: 5000 });
    return sent();
  };
  /** Press `key` on a page with nothing focused and return exactly what it sent. */
  const press = async (key, count = 1) => {
    await clearSent();
    await page.keyboard.press(key);
    const out = await sentAtLeast(count);
    await page.waitForTimeout(50);
    assert.deepEqual(await sent(), out, `${key} sends nothing more`);
    return out;
  };
  const blur = () => page.evaluate(() => (document.activeElement instanceof HTMLElement ? document.activeElement.blur() : undefined));
  const lanes = page.locator('.lp-lane');
  const cues = () =>
    page.evaluate(() => [...document.querySelectorAll('.lp-lane')].map((l) => l.querySelector('.lp-lane__wellmsg.is-cue')?.textContent?.trim() ?? ''));
  const selected = () => page.evaluate(() => [...document.querySelectorAll('.lp-lane')].findIndex((l) => l.getAttribute('aria-current') === 'true') + 1);
  /** Emit `frame` and return, in page time, how long the lane cue it raises stays up. */
  const cueLife = (frame) =>
    page.evaluate(
      (f) =>
        new Promise((resolve, reject) => {
          window.__lf.native.emit(f);
          const t0 = performance.now();
          if (!document.querySelector('.lp-lane__wellmsg.is-cue')) return void reject(new Error('no cue raised'));
          const poll = () => {
            if (!document.querySelector('.lp-lane__wellmsg.is-cue')) return void resolve(performance.now() - t0);
            if (performance.now() - t0 > 8000) return void reject(new Error('the cue never went away'));
            setTimeout(poll, 10);
          };
          poll();
        }),
      { seq: ++seq, reset: false, events: [], ...frame },
    );

  await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });
  await emit({
    reset: true,
    settings: [],
    events: [...[0, 1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty'))), transport(0, false), { Selected: { frame: 0, lane: 0 } }],
    anchor: anchorAt(0),
    meter: { peak: [0, 0], clip: [false, false] },
  });

  // ── FEED → DOM: AUTO REC listening, then a rolling RETAKE ────────────────────────────────────────
  await clearSent();
  await page.getByRole('button', { name: 'Auto record', exact: true }).click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: 'AutoRec' } }], "AUTO sends the engine's toggle");
  assert.equal(await page.getByRole('button', { name: 'Auto record', exact: true }).getAttribute('aria-pressed'), 'true', "AUTO shows the engine's Toggled");
  await emit({ events: [laneEvent(0, lane('Recording', { autoArmed: true }))] });
  const listening = await page.evaluate(() => {
    const l = document.querySelector('.lp-lane');
    return {
      state: l.getAttribute('data-state'),
      well: l.querySelector('.lp-lane__wellmsg')?.textContent?.trim(),
      // The AUTO REC key carries the sensitivity: its value stays live while LISTENING (`ValueKey.tsx`).
      sens: document.querySelector('button[aria-label="Auto record"]')?.getAttribute('aria-description')?.includes('arrow keys') === true,
    };
  });
  console.log('AUTO arm', JSON.stringify(listening));
  assert.deepEqual(listening, { state: 'listening', well: 'WAITING FOR INPUT', sens: true }, 'an AUTO arm reads LISTENING beside its sensitivity');
  // The sensitivity stays tunable while LISTENING: by keyboard on the focused key, which keeps the keys.
  const auto = page.getByRole('button', { name: 'Auto record', exact: true });
  await clearSent();
  for (let k = 0; k < 6; k++) await auto.press('PageUp');
  assert.equal(await auto.locator('.k-key__v').textContent(), '100', 'the key shows the sensitivity, set by keys while LISTENING');
  const sensSent = (await sent()).filter((c) => c.SetAutoSensitivity !== undefined).map((c) => c.SetAutoSensitivity);
  assert.equal(sensSent.at(-1), 100, `the steps send SetAutoSensitivity (${sensSent})`);
  assert.ok(!(await sent()).some((c) => c.Action !== undefined || c.SelectTrack !== undefined), 'a key on the focused AUTO REC drove the looper');
  assert.equal(await auto.getAttribute('aria-pressed'), 'true', 'stepping the value is no press: AUTO stays on');
  await page.evaluate(() => document.activeElement?.blur());
  await emit({ events: [laneEvent(0, lane('Empty'))] });
  await clearSent();
  await page.getByRole('button', { name: 'Auto record', exact: true }).click();
  assert.deepEqual(await sentAtLeast(1), [{ Action: { Toggle: 'AutoRec' } }]);
  assert.equal(await page.getByRole('button', { name: 'Auto record', exact: true }).getAttribute('aria-pressed'), 'false');

  const core = (i) => lanes.nth(i).locator('.lp-core');
  await emit({ events: [laneEvent(0, lane('Recording'))] });
  assert.equal(await core(1).isDisabled(), true, 'while a plain take records, an EMPTY lane refuses REC');
  await emit({ events: [laneEvent(0, lane('Recording', { retakePass: 3 }))] });
  assert.equal((await lanes.nth(0).locator('.lp-lane__state').textContent()).trim(), 'TAKE 3', 'a rolling first take shows its pass');
  assert.equal(await core(1).isDisabled(), false, 'an EMPTY lane offers REC as the approve gesture while a take rolls');

  // Approved by REC on lane 2 in pass 3 of a 4-bar loop: the lane records on with its pass number gone.
  // The count goes on from where it was, lane 2 says it is next, and another EMPTY lane may take over.
  const well = (i) => lanes.nth(i).locator('.lp-lane__wellmsg');
  const remaining = async () => (await lanes.nth(0).locator('.lp-lane__remaining b').textContent()).trim();
  const inPass = 2.1 * BAR;
  const retake = (on) => ({ Toggled: { frame: 0, toggle: 'Retake', on } });
  await emit({ events: [transport(4 * BAR, true), retake(true), laneEvent(0, lane('Recording', { retakePass: 2 }), 4 * BAR), laneEvent(0, lane('Recording', { retakePass: 3 }), 8 * BAR)], anchor: anchorAt(8 * BAR + inPass) });
  await page.waitForFunction(() => document.querySelector('.lp-lane .lp-lane__remaining b')?.textContent?.trim() === '2', undefined, { timeout: 1500 });
  await emit({ events: [laneEvent(0, lane('Recording'), 8 * BAR + inPass), laneEvent(1, lane('Empty', { next: true }))], anchor: anchorAt(8 * BAR + inPass) });
  await page.waitForTimeout(200);
  assert.equal(await remaining(), '2', 'the finishing pass counts on, it does not start over');
  assert.equal((await well(1).textContent()).trim(), 'NEXT', 'the lane that records next says so');
  assert.equal(await well(1).evaluate((el) => el.classList.contains('is-next')), true, 'NEXT wears its cue');
  assert.equal(await core(2).isDisabled(), false, 'another EMPTY lane can take the turn over');
  await emit({ events: [laneEvent(1, lane('Empty'))] });
  assert.equal(await page.locator('.lp-lane__wellmsg.is-next').count(), 0, 'NEXT goes with the turn');
  assert.equal(await core(1).isDisabled(), true, 'with nothing handed on, the take is a plain one');
  await emit({ events: [laneEvent(0, lane('Empty')), retake(false), transport(0, false)] });

  // ── FEED → DOM: a rejected take and a dropped pass reach the player and the release log ────────────
  await emit({
    events: [
      { TakeRejected: { frame: BAR, lane: 0, overdub: true } },
      { TakeRejected: { frame: BAR, lane: 2, overdub: false } },
      { PassDropped: { frame: BAR, lane: 3, pass: 1 } },
    ],
  });
  const toasts = await page.evaluate(() => window.__lf.notify.toasts().map((t) => t.message));
  console.log('toasts', JSON.stringify(toasts));
  for (const message of ['Could not keep the overdub on track 1. Overdub it again.', 'Could not keep the take on track 3. Record it again.', 'Could not keep take 1 on track 4. Record it again.']) {
    assert.ok(toasts.includes(message), `the player hears "${message}"`);
  }
  const rejected = consumeConsoleErrors('rejected: input gap');
  const dropped = consumeConsoleErrors('dropped: input gap');
  console.log('release log', JSON.stringify([...rejected, ...dropped]));
  assert.equal(rejected.length, 2, 'each rejected take reaches the release log once');
  assert.equal(dropped.length, 1, 'the dropped pass reaches the release log once');
  await page.evaluate(() => {
    for (const t of window.__lf.notify.toasts()) window.__lf.notify.dismissToast(t.id);
  });

  // ── EXPORT: blocked while a lane overdubs ──────────────────────────────────────────────────────────
  await page.evaluate(async (master) => {
    const { encodeSessionBytes } = await import('/src/platform/engine-wire.ts');
    const pcm = Float32Array.from({ length: master }, (_, i) => (i % 24000 === 0 ? 0.9 : 0));
    window.__lf.native.snapshotBytes = encodeSessionBytes(
      { rate: 48000, masterLengthFrames: master, bpm: 120, tracks: [{ index: 0, frames: master, reversed: false, state: 'Playing' }] },
      [pcm],
    ).buffer;
  }, MASTER);
  await emit({ events: [transport(MASTER, true), laneEvent(0, looping('Playing', { canUndo: true })), laneEvent(1, looping('Playing'))] });
  const exportBtn = page.getByRole('button', { name: 'Export loops as a zip of WAV files' });
  assert.equal(await exportBtn.isDisabled(), false, 'a committed loop can export');
  await emit({ events: [laneEvent(0, looping('Overdubbing', { canUndo: true }))] });
  const blocked = await page.evaluate(async () => {
    const { session } = await import('/src/ui/state/audio.ts');
    let error = '';
    try {
      await window.__lf.buildExportBundle(session);
    } catch (e) {
      error = String(e);
    }
    return { error };
  });
  console.log('export during a dub', JSON.stringify(blocked));
  assert.equal(await exportBtn.isDisabled(), true, 'Export is disabled while a lane overdubs');
  assert.match(blocked.error, /Finish the active recording/, 'the export refuses during capture');

  // ── KEYS: a refused Space shows its reason on its lane only, and leaves by itself ──────────────────
  await emit({ events: [laneEvent(0, looping('Stopped', { canUndo: true })), laneEvent(1, looping('Playing'))] });
  await blur();
  assert.deepEqual(await press('2'), [{ SelectTrack: 1 }], 'a digit selects its track');
  assert.equal(await selected(), 1, 'the selection waits for the feed');
  await emit({ events: [{ Selected: { frame: BAR, lane: 1 } }] });
  assert.equal(await selected(), 2, "the feed's selection shows");
  assert.deepEqual(await press('Space'), [{ Action: 'RecDub' }], "Space sends the engine's REC/DUB");
  assert.deepEqual(await press('1'), [{ SelectTrack: 0 }]);
  await emit({ events: [{ Selected: { frame: BAR, lane: 0 } }] });
  assert.deepEqual(await press('Space'), [{ Action: 'RecDub' }], 'Space on a STOPPED lane still goes to the engine, which judges it');
  await emit({ events: [{ Refused: { frame: BAR, lane: 0, reason: 'PlayFirst' } }] });
  const refused = await cues();
  console.log('cues after a refused Space', JSON.stringify(refused));
  assert.deepEqual(refused, ['play first to overdub', '', '', '', ''], 'a refused Space shows its reason on the selected lane, and only there');
  await press('1'); // a press takes the cue down; raise it again to time it
  const playFirstLife = await cueLife({ events: [{ Refused: { frame: BAR, lane: 0, reason: 'PlayFirst' } }] });
  console.log(`the refusal cue lived ${playFirstLife.toFixed(0)} ms`);
  assert.ok(playFirstLife > 1500 && playFirstLife < 4500, `the refusal cue went away by itself after a moment (${playFirstLife.toFixed(0)} ms)`);

  // ── KEYS: UNDO is Backspace, and a second Backspace redoes ────────────────────────────────────────
  assert.deepEqual(await press('Backspace'), [{ Action: 'Undo' }], "Backspace sends the engine's UNDO");
  assert.deepEqual(await press('Backspace'), [{ Action: 'Undo' }], 'a second Backspace is the same action: the engine redoes');

  // ── KEYS: next / prev, and the selection the engine wraps ────────────────────────────────────────
  const navKeys = ['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'PageDown', 'ArrowLeft', 'ArrowRight', 'ArrowRight'];
  const engineSelects = [4, 0, 4, 0, 1, 0, 1, 2]; // what the engine answers (golden_jam.rs: 5,1,5,1,2,1,2,3)
  const navSent = [];
  const navSeen = [];
  for (const [k, key] of navKeys.entries()) {
    navSent.push(...(await press(key)).map((c) => c.Action));
    await emit({ events: [{ Selected: { frame: BAR, lane: engineSelects[k] } }] });
    navSeen.push(await selected());
  }
  console.log('nav sent', navSent.join(','), 'seen', navSeen.join(','));
  assert.deepEqual(navSent, ['PrevTrack', 'NextTrack', 'PrevTrack', 'NextTrack', 'NextTrack', 'PrevTrack', 'NextTrack', 'NextTrack'], 'the arrow and page keys step the selection');
  assert.deepEqual(navSeen, [5, 1, 5, 1, 2, 1, 2, 3], 'the selection shown is the one the engine wrapped to');

  // ── CLEAR: one arm for the pill, the key and a pedal, the engine's; one press never clears ─────────
  // The fake judges no CLEAR: each step scripts the engine's answer (a first press's `ConfirmClear` and
  // the lane's `clearArmed`, a confirming one's `Cleared`), as lf-engine's tests have the engine give it
  // (`tests/actions.rs`: `a_pedals_clear_confirms_per_lane`, and the feed's flag following the arm, its
  // window, a press and a device stop). What is proved here is the UI's half: what each hand sends, and
  // that the lane shows the feed's arm and nothing else.
  const L = 3;
  const pill = lanes.nth(L).locator('.lp-pb--clr');
  const midi = (ev) => page.evaluate((e) => window.__lf.native.midiEmit(e), ev);
  const playingLane = (clearArmed) => laneEvent(L, looping('Playing', { clearArmed }));
  const armAnswer = { events: [{ Refused: { frame: BAR, lane: L, reason: 'ConfirmClear' } }, playingLane(true)] };
  const disarmAnswer = { events: [playingLane(false)] };
  const clearedAnswer = { events: [{ Cleared: { frame: BAR, lane: L } }, laneEvent(L, lane('Empty'))] };
  const clearPress = (c) => c.Action === 'Clear' || (c.ActionOn?.[0] === L && c.ActionOn[1] === 'Clear');
  const shown = async () => ({
    state: await lanes.nth(L).getAttribute('data-state'),
    pill: (await pill.textContent()).trim(),
    cue: (await cues())[L],
  });
  const IDLE = { state: 'play', pill: 'CLR', cue: '' };
  const ARMED = { state: 'play', pill: 'CLR?', cue: 'press again to clear' };
  const CLEARED = { state: 'empty', pill: 'CLR', cue: '' };
  /** Wait until the lane shows `want`, or fail with what it shows. */
  const shows = async (want, what) => {
    const t0 = Date.now();
    let now = await shown();
    while (!isDeepStrictEqual(now, want) && Date.now() - t0 < 2000) {
      await page.waitForTimeout(20);
      now = await shown();
    }
    assert.deepEqual(now, want, what);
  };
  /** One press by `hand`: what it sent the engine. */
  const hands = {
    mouse: async () => {
      await clearSent();
      await pill.click();
      await sentAtLeast(1);
      await page.waitForTimeout(50);
      return sent();
    },
    key: async () => press('Delete'),
    pedal: async () => {
      await clearSent();
      await midi('pressed');
      await page.waitForTimeout(50);
      return sent();
    },
  };
  /** Press with `hand` and check it sent one engine CLEAR (a pedal's is native: none) and no outright one. */
  const pressClear = async (hand) => {
    const out = await hands[hand]();
    assert.ok(!out.some((c) => c.Clear !== undefined || c === 'ClearAll'), `${hand}: an outright clear went out (${JSON.stringify(out)})`);
    assert.equal(out.filter(clearPress).length, hand === 'pedal' ? 0 : 1, `${hand}: one press is one engine CLEAR (${JSON.stringify(out)})`);
    return out;
  };
  const holdLoop = async () => {
    await emit({ events: [playingLane(false)] });
    await shows(IDLE, 'the lane holds its loop, CLR unarmed');
  };
  await holdLoop();
  assert.deepEqual(await press('4'), [{ SelectTrack: L }]);
  await emit({ events: [{ Selected: { frame: BAR, lane: L } }] });

  // Each hand alone: one press arms and never clears; the arm lasts as long as the engine says (no UI
  // timer, no pedal `pressed`, no late answer moves it); a second press clears.
  for (const hand of ['mouse', 'key', 'pedal']) {
    await pressClear(hand);
    await shows(IDLE, `${hand}: one press, before the engine answers, leaves the loop and shows no arm`);
    await emit(armAnswer);
    await shows(ARMED, `${hand}: the engine's arm shows (CLR?, "press again to clear") and the loop stays`);
    await page.waitForTimeout(2700);
    await shows(ARMED, `${hand}: no UI timer ends the arm while the engine still holds it`);
    await midi('pressed');
    await page.waitForTimeout(50);
    await shows(ARMED, `${hand}: a pedal's pressed notice does not take the engine's arm down`);
    await emit(disarmAnswer);
    await shows(IDLE, `${hand}: the arm goes when the engine says (its window ended), the loop still there`);
    await emit({ events: [{ Refused: { frame: BAR, lane: L, reason: 'ConfirmClear' } }] });
    await page.waitForTimeout(50);
    await shows(IDLE, `${hand}: a ConfirmClear alone (a late answer) raises no arm`);
    await pressClear(hand);
    await emit(armAnswer);
    await shows(ARMED, `${hand}: the next press is the engine's to arm again`);
    await pressClear(hand);
    await shows(ARMED, `${hand}: the confirming press guesses nothing before the engine answers`);
    await emit(clearedAnswer);
    await shows(CLEARED, `${hand}: two presses clear the lane`);
    await holdLoop();
    console.log(`CLEAR by ${hand}: one press armed, the arm followed the feed only, two presses cleared`);
  }

  // Cross hands: the arm is the engine's one, so either confirms what the other armed.
  for (const [first, second] of [
    ['mouse', 'key'],
    ['key', 'mouse'],
    ['pedal', 'mouse'],
    ['mouse', 'pedal'],
  ]) {
    await pressClear(first);
    await emit(armAnswer);
    await shows(ARMED, `${first} arms`);
    const out = await pressClear(second);
    if (second === 'mouse') assert.deepEqual(out, [{ ActionOn: [L, 'Clear'] }], 'a confirming click sends no SelectTrack first, which would disarm the engine');
    await emit(clearedAnswer);
    await shows(CLEARED, `armed by ${first}, confirmed by ${second}: the lane clears`);
    await holdLoop();
    console.log(`CLEAR armed by ${first}, confirmed by ${second}`);
  }

  // REC/DUB on an armed lane still selects it, so the keys follow the take there; only CLR's confirming
  // click skips the selection.
  await emit(armAnswer);
  await shows(ARMED, 'armed again');
  await clearSent();
  await lanes.nth(L).locator('.lp-core').click();
  assert.deepEqual(await sentAtLeast(2), [{ SelectTrack: L }, { RecDub: L }], 'REC/DUB on the armed lane selects it before its press');
  await emit(disarmAnswer);
  await shows(IDLE, "the engine's answer to that press drops the arm");

  // ── A TAKE THAT HEARS NOTHING ─────────────────────────────────────────────────────────────────────
  const said = (i) => page.evaluate((l) => document.querySelectorAll('.lp-lane')[l].querySelector('.lp-lane__cue')?.textContent ?? '', i);
  const spoken = () => page.locator('.lp__sr-status').textContent();
  const tap = (record) => ({ meter: { peak: [0, 0], clip: [false, false], record } });
  /** A beat at `at` with the record tap at `record` since the frame before. */
  const beat = (at, record, countLeft = 0, beatInBar = 0) =>
    emit({ events: [{ Beat: { frame: at, beatInBar, countLeft, clicked: false } }], anchor: anchorAt(at), ...tap(record) });
  const fresh = (...events) =>
    emit({
      reset: true,
      settings: [],
      events: [...[0, 1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty'))), transport(0, false), { Selected: { frame: 0, lane: 0 } }, ...events],
      anchor: anchorAt(0),
      ...tap(0),
    });
  /** The visible line lies inside its well, on one row, clear of the count beside it. */
  const fits = async (i, what) => {
    for (const [width, height] of [[960, 600], [1366, 768], [1440, 900]]) {
      await page.setViewportSize({ width, height });
      await page.waitForTimeout(150);
      const g = await page.evaluate((l) => {
        const el = document.querySelectorAll('.lp-lane')[l];
        const r = (q) => el.querySelector(q)?.getBoundingClientRect();
        const [well, cue] = [r('.lp-lane__well'), r('.lp-lane__cue')];
        const nums = [r('.lp-lane__count'), r('.lp-lane__remaining:not([hidden]) b')].filter(Boolean);
        return {
          inside: cue.left >= well.left && cue.right <= well.right && cue.top >= well.top && cue.bottom <= well.bottom,
          oneRow: cue.height < 40,
          shown: getComputedStyle(el.querySelector('.lp-lane__wellmsg')).clipPath === 'none',
          nums: nums.length,
          clear: nums.every((n) => n.right <= cue.left + 1 || n.left >= cue.right - 1),
        };
      }, i);
      console.log('silence line', what, width, JSON.stringify(g));
      if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/${what}-${width}.png` });
      assert.ok(g.inside && g.oneRow && g.shown && g.clear, `${what} fits the well at ${width}: ${JSON.stringify(g)}`);
      if (what !== 'unheard') assert.equal(g.nums, 1, `${what}: the count stays beside it at ${width}`);
    }
  };

  // A synth in the slot that gets the notes, nothing live: silent bars are nobody's fault.
  await fresh();
  await emit({ events: [laneEvent(0, lane('Recording'))], anchor: anchorAt(0) });
  for (const at of [BAR, 2 * BAR, 3 * BAR]) await beat(at, 0);
  assert.equal(await said(0), '', 'a synth not played yet is no silent take');

  // Slot A Off takes the input dry: nothing live, so nothing can reach the take.
  await page.getByRole('combobox', { name: 'Source for slot A', exact: true }).selectOption('off');
  await fresh();
  await emit({ events: [laneEvent(0, lane('Recording', { autoArmed: true }))] });
  assert.equal(await said(0), 'WAITING FOR INPUT', 'AUTO REC keeps its own words');
  await fresh();
  assert.equal(await said(0), '', 'an idle lane says nothing');

  // He plays before any take, and LIVE is off: the word stands under LIVE. A pickup's hum is no playing.
  const hint = page.locator('.slot--a .pc__err.is-hint');
  const strum = async (peak) => { for (let n = 0; n < 14; n++) await emit({ meter: { peak: [peak, 0], clip: [false, false] } }); };
  await strum(0.005);
  assert.equal(await hint.count(), 0, 'hum says nothing');
  await strum(0.1);
  assert.equal(await hint.innerText(), 'You are playing, but LIVE is off', 'played with LIVE off');
  if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/live-off.png` });
  const liveKey = page.getByRole('button', { name: 'Live input for slot A', exact: true });
  await liveKey.click();
  await hint.waitFor({ state: 'detached', timeout: 1000 });
  await liveKey.click();
  await page.waitForFunction(() => document.querySelector('.slot--a .slot__live').getAttribute('aria-pressed') === 'false');
  await emit({ events: [laneEvent(0, lane('Recording', { armed: true })), { Beat: { frame: 0, beatInBar: 0, countLeft: 4, clicked: true } }], anchor: anchorAt(0) });
  const NOTHING_LIVE = 'NOTHING LIVE · PRESS LIVE ON A';
  assert.equal(await said(0), NOTHING_LIVE, 'nothing live says so from the REC press');
  assert.equal(await spoken(), `Track 1: ${NOTHING_LIVE}`, 'a screen reader hears it');
  assert.equal(await lanes.nth(0).locator('.lp-lane__count').textContent(), '4', 'the count-in keeps its numeral');
  await fits(0, 'count-in');
  await blur();
  await page.keyboard.press('b');
  await page.waitForFunction(() => document.querySelector('.sv-msg')?.textContent !== '' && document.querySelector('.sv-count')?.textContent === '4', undefined, { timeout: 5000 });
  const stage = await page.locator('.sv-msg').evaluate((el) => ({ text: el.textContent, whole: el.scrollWidth <= el.clientWidth }));
  assert.deepEqual(stage, { text: `1 · ${NOTHING_LIVE}`, whole: true }, 'the stage view says it whole, under its numeral');
  await page.keyboard.press('Escape');
  await emit({ events: [{ Refused: { frame: 0, lane: 0, reason: 'PlayFirst' } }] });
  assert.match(await said(0), /play first/, 'a refusal outranks it');
  await page.waitForFunction(() => !document.querySelector('.lp-lane__wellmsg.is-cue'), undefined, { timeout: 5000 });
  await emit({ events: [laneEvent(0, lane('Recording'), BAR)], anchor: anchorAt(BAR), ...tap(0) });
  assert.equal(await said(0), NOTHING_LIVE, 'and it stands while the take records');
  await beat(4 * BAR, 0);
  await page.getByRole('button', { name: 'Live input for slot A', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('.lp-lane__cue'), undefined, { timeout: 1000 });

  // Live, and still silent: a whole bar from there, then the line, naming the input as its control does.
  await beat(4 * BAR + RATE, 0);
  assert.equal(await said(0), '', 'less than a bar live is not judged yet');
  await beat(5 * BAR + RATE, 0.0005);
  const input = (await page.locator('.slot__inval').first().textContent()).split('·').at(-1).trim().toUpperCase();
  assert.equal(await said(0), `NOTHING HEARD · CHECK ${input} ON A`, 'a silent bar says so, and where to look');
  await fits(0, 'unheard');
  await emit(tap(0.004)); // a soft guitar, -48 dBFS
  assert.equal(await said(0), '', 'the first sound takes it away');
  for (const at of [7, 8, 9]) await beat(at * BAR, 0);
  assert.equal(await said(0), '', 'and it never comes back in that take');

  // An overdub is judged by what goes into it, not by the loop under it; a played one shows nothing.
  await emit({ events: [transport(MASTER, true), laneEvent(0, looping('Playing'))], anchor: anchorAt(10 * BAR), ...tap(0.5) });
  await emit({ events: [laneEvent(0, looping('Overdubbing'), 10 * BAR)], anchor: anchorAt(10 * BAR), ...tap(0), peaks: [{ lane: 0, start: 0, count: 1, min: [-0.5], max: [0.5] }] });
  await beat(11 * BAR + 100, 0);
  assert.match(await said(0), /^NOTHING HEARD/, 'a silent overdub over a sounding loop says so');
  await emit({ events: [laneEvent(0, looping('Playing'))], ...tap(0) });
  assert.equal(await said(0), '', 'the closed overdub says nothing');
  await emit({ events: [laneEvent(1, lane('Recording'), 12 * BAR)], anchor: anchorAt(12 * BAR), ...tap(0) });
  await emit(tap(0.2));
  for (const at of [13, 14, 15]) await beat(at * BAR + 100, 0);
  assert.equal(await said(1), '', 'a normal take never shows it');

  // Each RETAKE round is judged by itself: a cable that falls out in round 2 is told in round 2.
  await emit({ events: [laneEvent(1, lane('Empty')), laneEvent(2, lane('Recording', { retakePass: 1 }), 16 * BAR)], anchor: anchorAt(16 * BAR), ...tap(0.2) });
  for (const at of [17, 18]) await beat(at * BAR + 100, 0);
  assert.equal(await said(2), '', 'round 1 was heard');
  await emit({ events: [laneEvent(2, lane('Recording', { retakePass: 2 }), 20 * BAR)], anchor: anchorAt(20 * BAR), ...tap(0) });
  await beat(21 * BAR + 100, 0);
  assert.match(await said(2), /^NOTHING HEARD/, 'a silent round after a heard one says so');

  // A take of one bar (here a RETAKE round over a loop of one) has no beat after it: it is told on its last beat.
  await emit({ events: [laneEvent(2, lane('Empty')), transport(BAR, true), retake(true)], anchor: anchorAt(24 * BAR), ...tap(0) });
  await emit({ events: [laneEvent(2, lane('Recording', { retakePass: 1 }), 24 * BAR)], anchor: anchorAt(24 * BAR), ...tap(0) });
  await beat(24 * BAR + BAR / 2, 0);
  assert.equal(await said(2), '', 'half a bar is no silence');
  await beat(24 * BAR + (3 * BAR) / 4, 0, 0, 3);
  assert.match(await said(2), /^NOTHING HEARD/, 'a one-bar take says so before it closes');
  await emit({ events: [transport(MASTER, true), retake(false)], anchor: anchorAt(25 * BAR), ...tap(0) });

  // The keys play the synth in slot B, slot A's input stays live and silent: a rest is nobody's fault.
  const activate = (slot) => page.getByRole('button', { name: `Activate slot ${slot}`, exact: true }).click();
  await activate('B');
  assert.equal(await said(2), '', 'a synth player beside a live input is not sent to the guitar');
  await activate('A');
  await emit({ events: [laneEvent(2, lane('Empty'))], anchor: anchorAt(22 * BAR), ...tap(0) });

  // On the first FIXED bar, capture opens just after the downbeat (input and output latency).
  // A silent take must warn on beat four, while there is still time to stop it.
  await emit({ reset: true, settings: [{ SetFixedLength: true }, { SetFixedBars: 1 }],
    events: [transport(0, true), laneEvent(0, lane('Recording', { armed: true }))], anchor: anchorAt(0), live: [true, false], ...tap(0) });
  await beat(BAR, 0);
  await emit({ events: [laneEvent(0, lane('Recording'), BAR + 960)], anchor: anchorAt(BAR + 960), ...tap(0) });
  await beat(BAR + BAR / 2, 0, 0, 2);
  assert.equal(await said(0), '', 'the first take still has another beat');
  await beat(BAR + (3 * BAR) / 4, 0, 0, 3);
  assert.match(await said(0), /^NOTHING HEARD/, 'the first silent FIXED bar warns before it closes');
  await emit({ events: [laneEvent(0, lane('Empty')), transport(MASTER, true)] });

  // A later take waiting for the loop: the line shows beside the loop's own countdown.
  await emit({ events: [laneEvent(1, lane('Empty')), laneEvent(2, lane('Recording', { armed: true }))], anchor: anchorAt(16 * BAR) });
  await page.getByRole('button', { name: 'Live input for slot A', exact: true }).click();
  await page.waitForFunction(() => document.querySelectorAll('.lp-lane')[2].querySelector('.lp-lane__cue')?.textContent.startsWith('NOTHING LIVE'), undefined, { timeout: 1000 });
  await fits(2, 'waiting');

  // Heard on slot B's input while A is the active slot: both lines name B.
  await page.getByRole('combobox', { name: 'Source for slot B', exact: true }).selectOption('off');
  await activate('A');
  await page.waitForTimeout(6500); // slot A's own playing is forgotten by then
  for (let n = 0; n < 14; n++) await emit({ meter: { peak: [0, 0.1], clip: [false, false] } });
  assert.deepEqual([await hint.count(), await page.locator('.slot--b .pc__err.is-hint').count()], [0, 1], 'the line stands under the LIVE of the input that is played');
  assert.equal(await said(2), 'NOTHING LIVE · PRESS LIVE ON B', 'and the lane names the same slot');
});
