/**
 * Drives the rendered command bar and lane through AUTO REC's toggle and its sensitivity (carried on the
 * AUTO REC key, `ValueKey.tsx`, stepped end to end by key) at seven desktop widths (960..1920 px), in
 * engine mode on the web engine fake (`window.__lfEngineFake` set before the app loads, a reset frame with
 * five EMPTY lanes), and asserts the command-bar height and lane top never move: AUTO must not reflow the
 * stage when switched on/off or set from 1 to 100, and its value is live only while AUTO is on, its scale
 * window showing while it changes and gone after.
 * At each width the BPM editor opens in the numeral's box (the bar and stage do not move while typing).
 * At 1000x700 and 1440x900, with every input send on (a reset frame from an engine that remembers them), the
 * IN FX popover's sliders are real controls: each at least 160 px long (side by side, the sends left each
 * about 40), and the popover's bottom edge inside the window; each input effect's popover (or the folded
 * IN FX one) hangs from its anchor (18 px inside its trigger, on the left edge or, flipped, the right),
 * both its edges inside the window, under its plate and over none of the slot row's controls.
 * At 1440x900 with a stopped one-bar loop it holds the disabled tone: TAP (the tempo is locked), IMPORT
 * (a loop is in), lane 1's core (STOPPED) and AUTO REC's value (locked with the tempo) fade by tone,
 * never by opacity: each at an effective opacity of 1 in the --faint legend a disabled key wears, an
 * enabled tool (EXPORT) a brighter one. It saves that tool cluster (the native chrome on) at a
 * device-pixel ratio of 2 as `logs/transport-auto-layout/tools-loop.png`.
 * Screenshots the 1730 px case before and after enabling. Proves layout and tone
 * (in Chromium, not WebView2 on the rig's display scale); it says nothing
 * about auto-record detection itself (the engine's: lf-engine `tests/auto_record.rs`) or anything below
 * the DOM. Run: pnpm probe transport-auto-layout
 */
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { probe } from '../harness/probe.ts';

const BAR = 2 * 48000; // one 4/4 bar at 120 BPM
const EMPTY = { state: 'Empty', length: 0, armed: false, autoArmed: false, canUndo: false, canReverse: false, reversed: false, stopAt: null, fading: false, retakePass: 0 };

await probe(async ({ browser, open }) => {
  await mkdir('logs/layout', { recursive: true });
  const failures = [];
  for (const width of [960, 1280, 1400, 1500, 1600, 1730, 1920]) {
    const { page } = await open({
      viewport: { width, height: 900 },
      init: (p) => p.addInitScript(() => void (window.__lfEngineFake = true)),
    });
    await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });
    await page.evaluate((f) => window.__lf.native.emit(f), {
      seq: 1,
      reset: true,
      settings: [],
      events: [
        ...[0, 1, 2, 3, 4].map((lane) => ({ Lane: { frame: 0, lane, info: EMPTY } })),
        { Transport: { frame: 0, master: 0, bpm: 120, locked: false } },
        { Selected: { frame: 0, lane: 0 } },
      ],
      anchor: { frame: 0, atMs: Date.now(), rate: 48000, grid: 0 },
      meter: { peak: [0, 0], clip: [false, false] },
    });
    await page.evaluate(() => window.__lf.looper.setAutoRecordEnabled(false));
    await page.waitForTimeout(150);
    const bounds = () => page.evaluate(() => ({
      bar: document.querySelector('.cmd').getBoundingClientRect().height,
      lane: document.querySelector('.lp-lane').getBoundingClientRect().top,
    }));
    const before = await bounds();
    if (width === 1730) await page.screenshot({ path: 'logs/layout/auto-off.png' });

    // The BPM editor opens in the numeral's box: nothing in the bar or the stage moves while typing.
    const numBox = await page.locator('.transport__bpm-num').boundingBox();
    await page.locator('.transport__bpm-num').click();
    const editor = page.locator('.transport__bpm-input');
    await editor.waitFor();
    await editor.fill('300');
    await page.waitForTimeout(150);
    const editBox = await editor.boundingBox();
    const editing = await bounds();
    await page.keyboard.press('Escape');
    await editor.waitFor({ state: 'detached' });
    assert.ok(Math.abs(editBox.width - numBox.width) < 0.5 && Math.abs(editBox.height - numBox.height) < 0.5,
      `${width}: the BPM editor ${editBox.width}x${editBox.height} is not the numeral's ${numBox.width}x${numBox.height}`);
    assert.ok(Math.abs(editing.bar - before.bar) < 0.5 && Math.abs(editing.lane - before.lane) < 0.5,
      `${width}: typing a tempo moved the bar (${before.bar} -> ${editing.bar}) or the stage`);

    // AUTO REC carries its sensitivity on the key (`ValueKey.tsx`): dead while AUTO is off, stepped by key
    // while it is on (PageUp/PageDown ten at a time, the arrows one), its scale window over the slot row.
    const auto = page.getByRole('button', { name: 'Auto record', exact: true });
    const sens = () => page.evaluate(() => window.__lf.looper.autoRecordSensitivity());
    assert.equal(await auto.getAttribute('aria-pressed'), 'false');
    const sensBefore = await sens();
    await auto.press('ArrowUp');
    assert.equal(await sens(), sensBefore, 'the sensitivity is dead while AUTO is off');
    await auto.click();
    assert.equal(await auto.getAttribute('aria-pressed'), 'true');
    for (let k = 0; k < 11; k++) await auto.press('PageUp');
    assert.equal(await sens(), 100);
    assert.match(await auto.locator('.k-key__v').textContent(), /^100$/, 'the key shows the sensitivity');
    assert.ok(await auto.locator('.transport__scale').isVisible(), 'the scale window shows while it changes');
    await page.waitForTimeout(150);
    const enabled = await bounds();
    if (width === 1730) await page.screenshot({ path: 'logs/layout/auto-on.png' });
    for (let k = 0; k < 11; k++) await auto.press('PageDown');
    assert.equal(await sens(), 1);
    await page.waitForTimeout(900);
    assert.equal(await auto.locator('.transport__scale').count(), 0, 'the scale window goes when the change ends');
    const adjusted = await bounds();
    await auto.click();
    await page.waitForTimeout(150);
    assert.equal(await auto.getAttribute('aria-pressed'), 'false');
    const disabled = await bounds();
    const pass = [enabled, adjusted, disabled].every(value =>
      Math.abs(value.bar - before.bar) < 0.5 && Math.abs(value.lane - before.lane) < 0.5);
    console.log(JSON.stringify({ width, before, enabled, adjusted, disabled, pass }));
    if (!pass) failures.push(width);
    await page.close();
  }
  assert.deepEqual(failures, [], 'AUTO moved the stage at these viewport widths');

  // The input effects' settings with every send on: each slider a real control, each popover inside the window.
  const MIN_SLIDER = 160;
  for (const [width, height] of [[1000, 700], [1440, 900]]) {
    const { page } = await open({ viewport: { width, height }, init: (p) => p.addInitScript(() => void (window.__lfEngineFake = true)) });
    await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });
    await page.evaluate((f) => window.__lf.native.emit(f), {
      seq: 1,
      reset: true,
      settings: ['echo', 'reverb', 'ring', 'ott'].map((id) => ({ SetInputSend: [id, true] })),
      events: [
        ...[0, 1, 2, 3, 4].map((lane) => ({ Lane: { frame: 0, lane, info: EMPTY } })),
        { Transport: { frame: 0, master: 0, bpm: 120, locked: false } },
        { Selected: { frame: 0, lane: 0 } },
      ],
      anchor: { frame: 0, atMs: Date.now(), rate: 48000, grid: 0 },
      meter: { peak: [0, 0], clip: [false, false] },
    });
    // Narrow, the four fold into one IN FX plate whose popover lists them; wide, each is a plate in slot A's
    // line with its own settings popover: every popover is read, and each must hold inside the window.
    const folded = (await page.getByRole('button', { name: 'Input effects', exact: true }).count()) > 0;
    const opens = folded
      ? [['Input effects', 'Input effects']]
      : ['Echo', 'Reverb', 'Ring mod', 'OTT'].map((l) => [`Settings for input ${l}`, `Input ${l.toLowerCase()} settings`]);
    const sends = { on: [], sliders: [], bottom: 0, panel: null, placed: [] };
    for (const [trigger, dialog] of opens) {
      await page.getByRole('button', { name: trigger, exact: true }).click();
      await page.getByRole('dialog', { name: dialog, exact: true }).waitFor();
      const read = await page.evaluate((trigger) => {
        const pop = document.querySelector('.infx-pop');
        // Where the popover hangs (slot.css `.slot-pop`): under its plate, its left edge 18 px short of the
        // trigger's right edge, or flipped near the window's right edge, its right edge 18 px past the
        // trigger's left edge; both its edges inside the window, under its plate and covering none of the
        // slot row's controls (the plates, LIVE, the meters and volumes the player is looking at).
        const t = document.querySelector(`[aria-label="${trigger}"]`), plate = t.closest('.plate');
        const p = pop.getBoundingClientRect(), tr = t.getBoundingClientRect(), pl = plate.getBoundingClientRect();
        const over = (r) => p.right > r.left + 0.5 && r.right > p.left + 0.5 && p.bottom > r.top + 0.5 && r.bottom > p.top + 0.5;
        return {
          on: [...document.querySelectorAll('.plate__lamp[aria-label^="Input "]')].map((b) => b.getAttribute('aria-pressed')),
          sliders: [...pop.querySelectorAll('.fxp-param__range')].map((r) => [r.getAttribute('aria-label'), r.getBoundingClientRect().width]),
          bottom: pop.getBoundingClientRect().bottom,
          panel: (({ width, height }) => ({ width, height }))(pop.querySelector('.infx').getBoundingClientRect()),
          placed: {
            trigger,
            aligned: Math.min(Math.abs(p.left - (tr.right - 18)), Math.abs(p.right - (tr.left + 18))),
            left: p.left,
            right: p.right,
            gap: p.top - pl.bottom,
            covers: [...document.querySelectorAll('.slot__line .plate, .slot__line button, .slot__line select, .slot__line input, .slot__vol, .slot__meter')]
              .filter((el) => !pop.contains(el) && el.getBoundingClientRect().width > 0 && over(el.getBoundingClientRect()))
              .map((el) => el.getAttribute('aria-label') ?? el.className),
          },
        };
      }, trigger);
      sends.on = read.on;
      sends.sliders.push(...read.sliders);
      sends.bottom = Math.max(sends.bottom, read.bottom);
      sends.panel = read.panel;
      sends.placed.push(read.placed);
      await page.keyboard.press('Escape');
    }
    console.log(JSON.stringify({ infxSends: `${width}x${height}`, ...sends }));
    await page.close();
    assert.deepEqual(sends.on, ['true', 'true', 'true', 'true'], `${width}x${height}: not every send shows on`);
    assert.equal(sends.sliders.length, 9, `${width}x${height}: the sends' sliders`);
    for (const [name, w] of sends.sliders) assert.ok(w >= MIN_SLIDER, `${width}x${height}: the IN FX slider "${name}" is ${w.toFixed(1)} px long (at least ${MIN_SLIDER})`);
    assert.ok(sends.bottom <= height, `${width}x${height}: the IN FX popover's bottom edge ${sends.bottom} is below the window`);
    for (const q of sends.placed) {
      const at = `${width}x${height}: the popover of "${q.trigger}"`;
      assert.ok(q.aligned < 1, `${at} is ${q.aligned.toFixed(1)} px off its anchor (18 px inside its trigger, either edge)`);
      assert.ok(q.left >= 0 && q.right <= width, `${at} spans ${q.left.toFixed(1)}..${q.right.toFixed(1)}, past the window's edge`);
      assert.ok(q.gap >= 0, `${at} starts ${(-q.gap).toFixed(1)} px above its plate's bottom edge`);
      assert.deepEqual(q.covers, [], `${at} covers controls of the slot row`);
    }
  }

  // Disabled by tone, never by opacity (the recipe's .k-key:disabled and the lane pills state): with a
  // stopped one-bar loop TAP is locked, IMPORT waits for an empty looper and lane 1's core says play
  // first; AUTO REC (and its value) is locked with the tempo. Each keeps an effective opacity of 1 and the
  // --faint legend.
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  const { page } = await open({
    context,
    viewport: { width: 1440, height: 900 },
    init: async (p) => {
      // The native chrome on (host.web.ts served with `available: true`), so the cluster holds all seven
      // tools, as the walk's crop does.
      await p.route('**/src/platform/host.web.ts', async (route) => {
        const response = await route.fetch();
        const body = (await response.text()).replace('available: false', 'available: true');
        await route.fulfill({ response, body });
      });
      await p.addInitScript(() => void (window.__lfEngineFake = true));
    },
  });
  await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });
  await page.evaluate((f) => window.__lf.native.emit(f), {
    seq: 1,
    reset: true,
    settings: [],
    events: [
      { Lane: { frame: 0, lane: 0, info: { ...EMPTY, state: 'Stopped', length: BAR } } },
      ...[1, 2, 3, 4].map((lane) => ({ Lane: { frame: 0, lane, info: EMPTY } })),
      { Transport: { frame: 0, master: BAR, bpm: 120, locked: true } },
      { Selected: { frame: 0, lane: 0 } },
    ],
    anchor: { frame: 0, atMs: Date.now(), rate: 48000, grid: 0 },
    meter: { peak: [0, 0], clip: [false, false] },
  });
  await page.locator('.lp-lane[data-state="stop"] .lp-core:disabled').first().waitFor({ timeout: 5000 });
  await page.locator('.tool--import:disabled').waitFor();
  await page.mouse.move(1, 1);
  await page.waitForTimeout(250); // past every colour transition
  const tone = await page.evaluate(() => {
    const probe = document.createElement('span');
    probe.style.color = 'var(--faint)';
    document.body.append(probe);
    const faint = getComputedStyle(probe).color;
    probe.remove();
    const read = (el, pseudo) => {
      const cs = getComputedStyle(el, pseudo);
      let opacity = Number(cs.opacity) * (pseudo ? Number(getComputedStyle(el).opacity) : 1);
      for (let up = el.parentElement; up; up = up.parentElement) opacity *= Number(getComputedStyle(up).opacity);
      return { disabled: el.disabled, opacity, color: cs.color, fill: cs.backgroundColor };
    };
    const q = (sel) => document.querySelector(sel);
    return {
      faint,
      TAP: read(q('button[aria-label="Tap tempo"]')),
      IMPORT: read(q('.tool--import')),
      'track 1 core': read(q('.lp-lane .lp-core')),
      'AUTO REC value': { ...read(q('button[aria-label="Auto record"] .k-key__v')), disabled: q('button[aria-label="Auto record"]').disabled },
      EXPORT: read(q('.tool--export')),
    };
  });
  console.log(JSON.stringify({ tone }));
  // The crop first, so a red run leaves the picture too.
  const tools = await page.locator('.tools').boundingBox();
  await mkdir('logs/transport-auto-layout', { recursive: true });
  await page.screenshot({
    path: 'logs/transport-auto-layout/tools-loop.png',
    clip: { x: tools.x - 6, y: tools.y - 6, width: tools.width + 12, height: tools.height + 12 },
  });
  for (const name of ['TAP', 'IMPORT', 'track 1 core', 'AUTO REC value']) {
    const t = tone[name];
    assert.equal(t.disabled, true, `${name} is disabled in this state`);
    assert.equal(t.opacity, 1, `${name}: a disabled control faded by opacity (${t.opacity})`);
    assert.equal(t.color, tone.faint, `${name}: the disabled legend ${t.color} is not --faint ${tone.faint}`);
  }
  assert.equal(tone.EXPORT.disabled, false, 'EXPORT is live with a loop in');
  assert.notEqual(tone.EXPORT.color, tone.faint, 'an enabled tool reads as the disabled one');
  await context.close();
}, { launch: {} });
