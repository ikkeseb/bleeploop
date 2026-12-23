/**
 * Transport keys (Space/Enter/1–5, `src/app/transport-keys.ts`) vs. focus, in engine mode on the web
 * engine fake (`src/platform/host.web.ts`, the `engine-seam` pattern: an init script sets
 * `window.__lfEngineFake`, the probe scripts the feed through `__lf.native` and reads what the UI sends).
 * The transport yields only to controls the user is operating, never to focus the app moved itself
 * (popover panel, trigger focus return after Escape). Drives the rendered Help popover and BPM field
 * through pointer and keyboard events and reads the commands the keys send:
 *
 * - Help opened by pointer and closed by Escape: Space after it sends the engine's REC/DUB action and
 *   does not re-open Help through the returned focus;
 * - Help open: Space still sends REC/DUB with Help left open; 2 selects lane 2 (`SelectTrack`), which the
 *   lane shows once the feed says so;
 * - Help's tabs by keyboard: Tab lands on the selected one, the arrows, Home and End pick and focus a tab
 *   and show its panel (each tab's aria-controls names a tabpanel) without reaching the transport; a
 *   pointer pick of a tab gives Space back to REC/DUB. Space on a focused Manual topic opens it;
 * - real controls keep the key: Space in the BPM field (named BPM) sends nothing; ArrowUp and Enter on the
 *   focused tempo step it (`SetBpm`) and open its field, never a looper action;
 * - Enter commits a typed BPM (`SetBpm`) with an AUTO REC arm on the feed, and drives no looper action
 *   though the field unmounts under the key;
 * - a held Enter on ✕ ALL sends no clear, and on a lane's CLR one engine CLEAR (the press that arms; a key
 *   repeat is not the second press), and a held Tab still moves on past them; a fresh Enter after the
 *   release sends one more (✕ ALL's clear, CLR's confirming CLEAR);
 * - Enter on a focused lane core sends `SelectTrack` then `RecDub` once per press, even when held; a held
 *   Enter on a lane's STOP and on an effect's key in the FX drawer is one press too;
 * - a mouse press on an EMPTY lane core leaves it untransformed on hover and 300 ms after a release over it
 *   or off it, with no focus ring; a Tab onto it draws the ring;
 * - a select the pointer opened (the slot's input, the FX drawer's division) gives the keys back however
 *   its list closed (a new value, the same value, dismissed): Space and ArrowDown send REC/DUB and NEXT
 *   TRACK and leave the value alone, and a letter is no type-ahead in it; so does one a click on its
 *   <label> text focused. One reached by Tab keeps its keys: ArrowDown picks the next value, sends no
 *   NEXT TRACK.
 *
 * Cannot see the native engine (what it does with the press: lf-engine `tests/actions.rs`), MIDI or
 * hardware-key input: the fake answers no command by itself. The list a select opens is Chromium's: the
 * probe works it by key, as no pointer can reach it from here, and WebView2's is unmeasured.
 * Run: pnpm probe transport-focus [--shots=<dir>]
 */
import assert from 'node:assert/strict';
import { arg, probe } from '../harness/probe.ts';

const shots = arg('shots');
const RATE = 48000;

const lane = (state) => ({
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
});

await probe(async ({ open }) => {
  const { page, consoleErrors } = await open({
    viewport: { width: 1280, height: 820 },
    init: (p) => p.addInitScript(() => void (window.__lfEngineFake = true)),
  });
  await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });
  await page.evaluate((f) => window.__lf.native.emit(f), {
    seq: 1,
    reset: true,
    settings: [],
    events: [
      ...[0, 1, 2, 3, 4].map((i) => ({ Lane: { frame: 0, lane: i, info: lane('Empty') } })),
      { Transport: { frame: 0, master: 0, bpm: 120, locked: false } },
      { Selected: { frame: 0, lane: 0 } },
    ],
    anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
  });

  const sent = () => page.evaluate(() => window.__lf.native.sent.slice());
  const clearSent = () => page.evaluate(() => void (window.__lf.native.sent.length = 0));
  const recDubs = async () => (await sent()).filter((c) => c.Action === 'RecDub').length;
  const helpBtn = page.getByRole('button', { name: 'Help', exact: true });
  const helpPanel = page.locator('#lf-help-popover');

  // 1. Pointer-open Help, Escape closes it, Space arms REC (not a popover re-open via the returned focus).
  await clearSent();
  await helpBtn.click();
  await helpPanel.waitFor();
  await page.keyboard.press('Escape');
  await helpPanel.waitFor({ state: 'detached' });
  await page.keyboard.press('Space');
  await page.waitForTimeout(150);
  assert.equal(await helpPanel.count(), 0, 'Space after Escape re-opened Help');
  assert.equal(await recDubs(), 1, 'Space after Escape did not send REC/DUB');

  // 2. Help open (pointer): Space arms lane 1 with Help still open; 2 selects lane 2.
  await clearSent();
  await helpBtn.click();
  await helpPanel.waitFor();
  await page.keyboard.press('Space');
  await page.waitForTimeout(150);
  assert.equal(await helpPanel.count(), 1, 'Help closed on Space');
  assert.equal(await recDubs(), 1, 'Space with Help open did not send REC/DUB');
  await page.keyboard.press('2');
  await page.waitForTimeout(100);
  assert.ok((await sent()).some((c) => c.SelectTrack === 1), '2 with Help open did not select lane 2');
  await page.evaluate(() => window.__lf.native.emit({ seq: 2, reset: false, events: [{ Selected: { frame: 0, lane: 1 } }] }));
  assert.equal(await page.locator('.lp-lane').nth(1).getAttribute('aria-current'), 'true', 'lane 2 shows the selection the feed reports');
  if (shots) await page.screenshot({ path: `${shots}/help-open-armed.png` });

  // 2b. Help's tabs by keyboard: Tab from the panel lands on the selected tab (Reference, which `?` opens
  //     on); the arrows (wrapping), Home and End pick and focus a tab and show only its panel, and none of
  //     them reaches the transport; Tab from a tab skips the other one and lands on its own panel, before
  //     any control in it, and the arrows there scroll it, not the looper. A pointer pick of a tab, or a
  //     click on a panel's text, gives the keys back.
  const tabState = () => page.evaluate(() => {
    const tabs = [...document.querySelectorAll('#lf-help-popover [role="tab"]')];
    return {
      focused: document.activeElement?.id ?? null,
      selected: tabs.filter((t) => t.getAttribute('aria-selected') === 'true').map((t) => t.id),
      tabbable: tabs.filter((t) => t.tabIndex === 0).map((t) => t.id),
      // Each tab's panel by its aria-controls, so a dangling id reads as no panel; the other tab's panel is
      // laid out but unseen (Help keeps one height), so the check reads `visibility` too.
      shown: tabs.filter((t) => document.getElementById(t.getAttribute('aria-controls'))?.checkVisibility({ visibilityProperty: true })).map((t) => t.id),
      panels: tabs.map((t) => document.getElementById(t.getAttribute('aria-controls'))?.getAttribute('role') ?? null),
    };
  });
  const onTab = (id) => {
    const tab = `lf-help-tab-${id}`;
    return { focused: tab, selected: [tab], tabbable: [tab], shown: [tab], panels: ['tabpanel', 'tabpanel'] };
  };
  await clearSent();
  await page.keyboard.press('Tab');
  assert.deepEqual(await tabState(), onTab('reference'), 'Tab from the Help panel did not land on the Reference tab');
  for (const [key, id] of [['ArrowRight', 'manual'], ['ArrowRight', 'reference'], ['ArrowLeft', 'manual'], ['Home', 'reference'], ['End', 'manual']]) {
    await page.keyboard.press(key);
    assert.deepEqual(await tabState(), onTab(id), `${key} on Help's tabs did not pick and focus ${id}`);
  }
  await page.waitForTimeout(100);
  assert.deepEqual(await sent(), [], 'a key on Help\'s tabs reached the transport');
  await page.keyboard.press('Shift+Tab');
  await page.keyboard.press('Tab');
  assert.equal((await tabState()).focused, 'lf-help-tab-manual', 'Shift+Tab then Tab did not come back to the selected tab');
  await page.keyboard.press('Home');
  await page.keyboard.press('Tab');
  assert.equal((await tabState()).focused, 'lf-help-reference', 'Tab from the Reference tab did not land on its panel');
  await page.keyboard.press('Shift+Tab');
  await page.keyboard.press('End');
  await page.keyboard.press('Tab');
  assert.equal((await tabState()).focused, 'lf-help-manual', 'Tab from the Manual tab did not land on its panel');
  // The panel scrolls under Help's tabs (help.css), never Help itself.
  // The quick start can fit without scrolling. Open a long topic by keyboard first.
  const manual = page.locator('#lf-help-manual');
  const tracks = manual.getByRole('button', { name: /Track controls/i });
  const feedback = manual.getByText('DUB FEEDBACK', { exact: true });
  assert.equal(await feedback.isVisible(), false);
  await tracks.focus();
  await page.keyboard.press('Space');
  assert.equal(await tracks.getAttribute('aria-expanded'), 'true');
  assert.ok(await feedback.isVisible(), 'Space did not reveal the track details');
  await manual.focus();
  const helpScroll = () => page.evaluate(() => document.getElementById('lf-help-manual').scrollTop);
  const beforePageDown = await helpScroll();
  await page.keyboard.press('PageDown');
  await page.waitForTimeout(250);
  assert.ok((await helpScroll()) > beforePageDown, 'PageDown on the Manual panel did not scroll it');
  await page.waitForTimeout(100);
  assert.deepEqual(await sent(), [], 'a key on a Help panel reached the transport');
  await page.getByRole('tab', { name: 'Manual', exact: true }).click();
  assert.deepEqual((await tabState()).selected, ['lf-help-tab-manual'], 'a click on Manual did not pick it');
  await page.keyboard.press('Space');
  await page.waitForTimeout(100);
  assert.equal(await recDubs(), 1, 'Space after a pointer pick of a Help tab did not send REC/DUB');
  await page.locator('#lf-help-manual .help__h').first().click();
  await page.keyboard.press('Space');
  await page.waitForTimeout(100);
  assert.equal(await recDubs(), 2, 'Space after a click on Help\'s text did not send REC/DUB');

  await page.keyboard.press('Escape');
  await helpPanel.waitFor({ state: 'detached' });

  // 3. Real controls keep the key: Space in the BPM field does not arm; the focused tempo keeps the arrow
  //    and Enter.
  await clearSent();
  await page.getByRole('button', { name: /^\d+ BPM$/ }).click();
  // The field takes focus one task after it mounts (Transport.tsx startEditFocused): wait for the
  // focus, not the element, or Space lands on <body> and arms lane 1 — a race no hand can win.
  await page.locator('.transport__bpm-input').waitFor();
  assert.equal(await page.getByRole('spinbutton', { name: 'BPM', exact: true }).count(), 1, 'the BPM field has a name');
  await page.waitForFunction(() => document.activeElement?.classList.contains('transport__bpm-input'));
  await page.keyboard.press('Space');
  await page.waitForTimeout(150);
  assert.equal(await recDubs(), 0, 'Space in the BPM input armed the looper');
  await page.keyboard.press('Escape');
  await page.locator('.transport__bpm-input').waitFor({ state: 'detached' });
  // The focused tempo keeps the arrows (its value gesture, `value-drag.ts`), though they are the lane keys
  // elsewhere; Enter on it opens its field, not PLAY/STOP.
  await page.locator('.transport__bpm-num').focus();
  const bpmBefore = await page.evaluate(() => window.__lf.clock.bpm());
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(150);
  const afterEnter = await sent();
  console.log('sent after ArrowUp + Enter on the focused tempo', JSON.stringify(afterEnter));
  assert.ok(afterEnter.some((c) => c.SetBpm === bpmBefore + 1), 'ArrowUp on the focused tempo did not step BPM');
  assert.ok(!afterEnter.some((c) => c.Action !== undefined || c.ActionOn !== undefined || c.SelectTrack !== undefined), 'a key on the focused tempo drove the looper');
  assert.ok(await page.locator('.transport__bpm-input').isVisible(), 'Enter on the focused tempo did not open its field');
  await page.keyboard.press('Escape');

  // 4. Enter commits a typed BPM and nothing else: the field unmounts under the key, and the window's
  //    transport keys must not read that Enter as PLAY/STOP (with AUTO REC armed it would end the arm).
  await page.evaluate((info) => window.__lf.native.emit({ seq: 3, reset: false, events: [{ Lane: { frame: 0, lane: 0, info } }] }),
    { ...lane('Empty'), armed: true, autoArmed: true });
  await clearSent();
  await page.getByRole('button', { name: /^\d+ BPM$/ }).click();
  await page.waitForFunction(() => document.activeElement?.classList.contains('transport__bpm-input'));
  await page.keyboard.type('97');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(150);
  const afterCommit = await sent();
  console.log('sent after typing 97 + Enter in the BPM field', JSON.stringify(afterCommit));
  assert.ok(afterCommit.some((c) => c.SetBpm === 97), 'Enter in the BPM field did not set the typed BPM');
  assert.ok(!afterCommit.some((c) => c.Action !== undefined || c.ActionOn !== undefined), 'Enter in the BPM field also drove the looper');

  const holdEnter = async () => {
    await page.keyboard.down('Enter');
    await page.keyboard.down('Enter'); // repeat: true
    await page.keyboard.down('Enter');
    await page.keyboard.up('Enter');
  };

  // 5. A held Enter on a CLEAR control confirms nothing: a key repeat is not a second press. A release
  //    and a fresh press is. ✕ ALL arms in the UI, so its held Enter sends nothing and the fresh one the
  //    clear; a lane's CLR is the engine's CLEAR (it arms and confirms: `LaneInfo.clearArmed`), so each
  //    press sends one, never an outright `Clear`.
  const playing = { ...lane('Playing'), length: 96000, canReverse: true };
  const holdsLoop = () => page.evaluate((info) => window.__lf.native.emit({
    seq: 4, reset: false,
    events: [{ Lane: { frame: 0, lane: 0, info } }, { Transport: { frame: 0, master: 96000, bpm: 120, locked: true } }],
  }), playing);
  await holdsLoop();
  const laneClear = (c) => c.ActionOn?.[0] === 0 && c.ActionOn[1] === 'Clear';
  for (const [name, isClear, onHold] of [
    ['Track 1 clear', laneClear, 1],
    ['Clear all tracks', (c) => c === 'ClearAll', 0],
  ]) {
    const control = page.getByRole('button', { name, exact: true });
    await control.focus();
    await clearSent();
    await holdEnter();
    await page.waitForTimeout(100);
    const held = await sent();
    console.log(`sent after a held Enter on ${name}`, JSON.stringify(held));
    assert.equal(held.filter(isClear).length, onHold, `a held Enter on ${name} was not one press`);
    await page.keyboard.press('Enter');
    await page.waitForTimeout(100);
    assert.equal((await sent()).filter(isClear).length, onHold + 1, `a second Enter on ${name} was not one more press`);
    assert.ok(!(await sent()).some((c) => c.Clear !== undefined), `${name} sent an outright clear`);
    // A held Tab that reaches it moves on past it (the guard is Enter's only): from the control before
    // it, the first Tab lands on it and the repeat must leave.
    await control.focus();
    await page.keyboard.press('Shift+Tab');
    await page.keyboard.down('Tab');
    const landed = await control.evaluate((el) => document.activeElement === el);
    await page.keyboard.down('Tab'); // repeat: true
    await page.keyboard.up('Tab');
    const left = await control.evaluate((el) => document.activeElement !== el);
    assert.ok(landed && left, `a held Tab ${landed ? 'stays on' : 'never reached'} ${name}`);
  }

  // 6. A keyboard-activated lane core selects its lane before its REC/DUB, as a pointer press does, so a
  //    later Space (the selected track's REC/DUB) ends that lane's take.
  await page.evaluate(() => window.__lf.native.emit({ seq: 5, reset: false, events: [{ Selected: { frame: 0, lane: 0 } }] }));
  await page.locator('.lp-lane').nth(1).locator('.lp-core').focus();
  await clearSent();
  const corePress = [{ SelectTrack: 1 }, { RecDub: 1 }];
  await holdEnter();
  await page.waitForTimeout(100);
  assert.deepEqual(await sent(), corePress, 'holding Enter should select lane 2 then REC/DUB exactly once');
  await clearSent();
  await page.keyboard.press('Enter');
  await page.waitForTimeout(100);
  assert.deepEqual(await sent(), corePress, 'a fresh Enter should select lane 2 then REC/DUB again');

  await page.locator('.lp-lane').first().locator('.lp-pb--play').focus();
  await clearSent();
  await holdEnter();
  await page.waitForTimeout(100);
  assert.deepEqual(await sent(), [{ PlayStop: 0 }], 'a held Enter must not stop twice or restart the loop');
  // An effect's key in the FX drawer too; a fresh Enter puts the effect back, and the drawer is shut again.
  const fxKey = page.getByRole('button', { name: 'Track 1 FX', exact: true });
  await fxKey.click();
  await page.getByRole('button', { name: 'Stutter, track 1', exact: true }).focus();
  await clearSent();
  await holdEnter();
  await page.keyboard.press('Enter');
  await page.waitForTimeout(100);
  assert.deepEqual((await sent()).map((c) => c.SetFxBypass?.[2]), [false, true], 'a held Enter must switch an effect once');
  await fxKey.click();

  // 6b. A mouse press on an EMPTY lane core is a hardware button's: no size change on hover or after the
  //     release (a scale() on that face drew seams through its centre while it animated), and no focus
  //     ring after a release over the core or off it; a Tab onto the core draws the ring.
  const emptyCore = page.locator('.lp-lane').nth(4).locator('.lp-core');
  assert.equal(await page.locator('.lp-lane').nth(4).getAttribute('data-state'), 'empty', 'lane 5 is not EMPTY');
  const coreLook = () => emptyCore.evaluate((el) => {
    const cs = getComputedStyle(el);
    return { transform: cs.transform, outline: `${cs.outlineStyle} ${cs.outlineWidth}` };
  });
  const flat = (t) => t === 'none' || t === 'matrix(1, 0, 0, 1, 0, 0)';
  const noRing = (o) => o.startsWith('none') || o.endsWith(' 0px');
  await page.evaluate(() => document.activeElement?.blur());
  const coreBox = await emptyCore.boundingBox();
  const cx = coreBox.x + coreBox.width / 2;
  const cy = coreBox.y + coreBox.height / 2;
  await page.mouse.move(cx, cy);
  await page.waitForTimeout(300);
  const hovered = await coreLook();
  for (const offCore of [false, true]) {
    await page.mouse.move(cx, cy);
    await page.mouse.down();
    await page.waitForTimeout(150);
    if (offCore) await page.mouse.move(cx + coreBox.width * 3, cy);
    await page.mouse.up();
    await page.waitForTimeout(300);
    const released = await coreLook();
    console.log(`lane 5 core: hovered ${JSON.stringify(hovered)}; 300 ms after a release ${offCore ? 'off' : 'over'} it ${JSON.stringify(released)}`);
    assert.ok(flat(hovered.transform), `a hovered core is transformed: ${hovered.transform}`);
    assert.ok(flat(released.transform), `the core is still transformed 300 ms after a release ${offCore ? 'off' : 'over'} it: ${released.transform}`);
    assert.ok(noRing(released.outline), `the core draws a focus ring after a mouse release ${offCore ? 'off' : 'over'} it: ${released.outline}`);
  }
  await emptyCore.focus();
  await page.keyboard.press('Shift+Tab');
  await page.keyboard.press('Tab');
  const tabbed = await coreLook();
  console.log('lane 5 core after Tab', JSON.stringify(tabbed));
  assert.ok(await emptyCore.evaluate((el) => document.activeElement === el), 'Tab did not land back on the lane 5 core');
  assert.ok(!noRing(tabbed.outline), `a Tab-focused core draws no focus ring: ${tabbed.outline}`);
  await page.evaluate(() => document.activeElement?.blur());

  // 7. A select the pointer opened gives the keys back however its list closed: Space and ArrowDown reach
  //    the looper and leave the value alone. The slot's input select (slot 1 Off, on a four-input device),
  //    then the FX drawer's division select (Stutter's rate on track 1, which holds a loop since case 5).
  await page.evaluate(async () => {
    const { platform } = await import('/src/platform/index.ts');
    const devices = await import('/src/ui/state/audio-devices.ts');
    // The browser build lists no inputs (its plugin host is not there): list four, for this read only.
    const host = platform.pluginHost;
    host.listInputDevices = async () => [{ id: 'fake-in', name: 'Fake input', channels: 4 }];
    host.available = true;
    await devices.refreshInputDevices();
    host.available = false;
  });
  await page.getByRole('combobox', { name: 'Source for slot A', exact: true }).selectOption('off');
  const inputPick = page.getByRole('combobox', { name: 'Input for slot A', exact: true });
  const divisionPick = page.locator('.lp-drawer .fxp-param__select').first();
  const revealDivision = async () => {
    await page.getByRole('button', { name: 'Track 1 FX', exact: true }).click();
    await page.getByRole('button', { name: 'Stutter, track 1', exact: true }).click();
  };
  // The pointer opens the list (a click); the keys then go to the list, not the page: ArrowDown + Enter
  // picks the next value, Enter alone the value it had, Escape dismisses it.
  for (const [name, select, listKeys, reveal] of [
    ['a pointer pick of a new value in the slot input select', inputPick, ['ArrowDown', 'Enter'], async () => {}],
    ['a pointer pick of the same value in the slot input select', inputPick, ['Enter'], async () => {}],
    ['a dismissed slot input list', inputPick, ['Escape'], async () => {}],
    ['a pointer pick of a new value in the FX division select', divisionPick, ['ArrowDown', 'Enter'], revealDivision],
  ]) {
    if (process.platform === 'darwin' && listKeys.length === 1) {
      console.log('Mac native popup skipped (covered on Linux):', name);
      continue;
    }
    await reveal();
    await select.waitFor();
    await page.evaluate(() => document.activeElement?.blur());
    const before = await select.inputValue();
    await select.click();
    await page.waitForTimeout(150);
    // On macOS the native popup opens, but Playwright's keys reach the page instead.
    // Exercise pointer focus and the value change there. Windows/Linux drive the list itself.
    if (process.platform === 'darwin') {
      assert.ok(await select.evaluate((el) => el.matches(':open')), 'pointer opened the native list');
      await select.selectOption({ index: await select.evaluate((el) => el.selectedIndex + 1) });
    } else {
      for (const key of listKeys) await page.keyboard.press(key);
    }
    await page.waitForTimeout(100);
    const picked = await select.inputValue();
    await clearSent();
    await page.keyboard.press('Space');
    await page.keyboard.press('ArrowDown');
    await page.waitForTimeout(150);
    const afterPick = await sent();
    const focused = await page.evaluate(() => document.activeElement?.tagName);
    console.log(`after ${name}: ${before} -> ${picked}; Space + ArrowDown sent (focus on ${focused})`, JSON.stringify(afterPick));
    if (listKeys.length === 2) assert.notEqual(picked, before, `${name} picked nothing`);
    else assert.equal(picked, before, `${name} changed the value`);
    assert.ok(afterPick.some((c) => c.Action === 'RecDub'), `Space after ${name} did not send REC/DUB`);
    assert.ok(afterPick.some((c) => c.Action === 'NextTrack'), `ArrowDown after ${name} did not send NEXT TRACK`);
    assert.equal(await select.inputValue(), picked, `the keys after ${name} changed the select`);
  }
  // A letter after a dismissed list is no type-ahead in it ('a' would pick Auto over In 2).
  await inputPick.selectOption('1');
  await page.evaluate(() => document.activeElement?.blur());
  await inputPick.click();
  await page.waitForTimeout(150);
  await page.keyboard.press('Escape');
  const beforeLetter = await inputPick.inputValue();
  await page.keyboard.press('a');
  await page.waitForTimeout(100);
  console.log(`a letter after a dismissed list: ${beforeLetter} -> ${await inputPick.inputValue()}`);
  assert.equal(await inputPick.inputValue(), beforeLetter, 'a letter after a dismissed list picked in it');
  // A keyboard user keeps the select: from a known value, Tab onto it and an arrow there picks the next
  // one, no NEXT TRACK goes out, and the focus stays for the next.
  await inputPick.selectOption('0');
  // (the slot's line reads letter · input · LIVE · source: the input is the stop after the letter)
  await page.getByRole('button', { name: 'Activate slot A', exact: true }).focus();
  for (let i = 0; i < 6 && !(await inputPick.evaluate((el) => document.activeElement === el)); i++) await page.keyboard.press('Tab');
  assert.ok(await inputPick.evaluate((el) => document.activeElement === el), 'Tab from the slot letter did not reach the slot input select');
  await clearSent();
  if (process.platform === 'darwin') assert.ok(await inputPick.evaluate((el) => !el.matches(':open')), 'focused input starts closed');
  await page.keyboard.press('ArrowDown');
  await page.waitForTimeout(100);
  const kept = await inputPick.evaluate((el) => [document.activeElement === el, el.value]);
  console.log('focus and value after ArrowDown in the Tab-focused slot input select', JSON.stringify(kept), JSON.stringify(await sent()));
  if (process.platform === 'darwin') {
    assert.ok(kept[0] && await inputPick.evaluate((el) => el.matches(':open')), 'ArrowDown opened the focused native list');
  } else {
    assert.deepEqual(kept, [true, '1'], 'a keyboard pick in the slot input select lost its focus or did not pick');
  }
  assert.ok(!(await sent()).some((c) => c.Action === 'NextTrack'), 'ArrowDown in a keyboard-focused select went to the transport');
  // A select a click on its <label> text focused is a pointer's too: the FX drawer wraps the division
  // select in a label, and that click focuses the select without a pointerdown on it.
  if (!(await divisionPick.isVisible())) await revealDivision();
  await page.evaluate(() => document.activeElement?.blur());
  const labelBefore = await divisionPick.inputValue();
  await page.locator('.lp-drawer label.fxp-param').filter({ has: page.locator('select.fxp-param__select') }).locator('.fxp-param__label').click();
  assert.ok(await divisionPick.evaluate((el) => document.activeElement === el), 'a click on the division label did not focus its select');
  await clearSent();
  await page.keyboard.press('Space');
  await page.keyboard.press('ArrowDown');
  await page.waitForTimeout(150);
  const labelSent = await sent();
  console.log(`after a click on the division label: ${labelBefore} -> ${await divisionPick.inputValue()}; Space + ArrowDown sent`, JSON.stringify(labelSent));
  assert.ok(labelSent.some((c) => c.Action === 'RecDub'), 'Space after a label click did not send REC/DUB');
  assert.ok(labelSent.some((c) => c.Action === 'NextTrack'), 'ArrowDown after a label click did not send NEXT TRACK');
  assert.equal(await divisionPick.inputValue(), labelBefore, 'the keys after a label click changed the division');
  assert.deepEqual(consoleErrors, [], 'no console errors');
});
