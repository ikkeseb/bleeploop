/**
 * A plugin plate's parameter drawer (`PluginParamRows` in `src/ui/units/ChainLine.tsx`), on the browser
 * fake's chain (`src/platform/chain-fake.ts`) with a scripted plugin behind it: it holds or refuses a
 * `setParameter`, holds a listing (which reports the values of its call), moves a knob in its own editor and
 * reports a wholesale change (a preset load). The slider and the plugin must end equal:
 *
 * - a set in flight: a relist that lists the value from before it leaves the slider on the player's value; one
 *   dragged behind it is still sent after Parameters closes, only the newest per param, and a drawer opened
 *   meanwhile shows it; a unit removed meanwhile drops what still waits;
 * - a refused set: the slider goes back to the value the plugin kept, one log line; never over a value dragged
 *   or turned in the plugin's editor since, nor from a listing older than the refusal; after a removal it reads
 *   nothing;
 * - a dragged value that waits owns its param against the plugin's editor and a preset; with nothing waiting, each
 *   editor turn moves the slider, one newer than the first listing included;
 * - each slider's value reads as a number beside it, and a list cut at twelve says how many more the editor has,
 *   the nameless among them;
 * - of two listings, the older one landing last changes nothing.
 *
 * Each check is soft: a run reports every red one, then fails. Cannot see the native host's set or
 * listing (their real timing, what makes it refuse: `src-tauri/src/host/unit_owner.rs`) or WebView2.
 * Run: pnpm probe chain-param-inflight
 */
import assert from 'node:assert/strict';
import { probe } from '../harness/probe.ts';

const failures = [];

await probe(async ({ open }) => {
  const { page, consumeConsoleErrors } = await open({
    viewport: { width: 1920, height: 1080 },
    init: (p) => p.addInitScript(() => { window.__lfEngineFake = true; }),
  });
  page.setDefaultTimeout(4000);
  await page.evaluate(() => {
    window.__lf.native.emit({ seq: 11, reset: true, settings: [], events: [] });
    const { host } = window.__lf.native.chain;
    const editor = new Set();
    /** The plugin: what it holds, what it was asked, and what waits for the probe. */
    const plugin = (window.__plugin = {
      live: { 1: 0.2, 2: 0.5 }, sent: [], listings: 0,
      holdSets: false, sets: [], holdLists: false, lists: [],
      turn(id, value) {
        plugin.live[id] = value;
        for (const cb of editor) cb({ unit: plugin.unit, id, value });
      },
      preset(live) {
        Object.assign(plugin.live, live);
        window.__lf.native.chain.paramsChanged(plugin.unit);
      },
    });
    host.listParams = () => {
      plugin.listings++;
      const listed = Object.entries(plugin.live).map(([id, value]) =>
        ({ id: Number(id), name: ['Drive', 'Tone', 'Gate', ''][id - 1] ?? `P${id}`, minValue: 0, maxValue: 1, defaultValue: 0.5, value }));
      return new Promise((resolve) => (plugin.holdLists ? plugin.lists.push(() => resolve(listed)) : resolve(listed)));
    };
    host.setParameter = (unit, id, value) => new Promise((resolve, reject) => {
      plugin.sent.push(`${id}=${value}`);
      const land = () => { plugin.live[id] = value; resolve(); };
      if (plugin.holdSets) plugin.sets.push({ land, refuse: () => reject(new Error('refused (probe)')) });
      else land();
    });
    host.onParamChanged = (cb) => (editor.add(cb), () => editor.delete(cb));
  });
  const settle = () => page.waitForTimeout(80);
  const run = async (fn, arg) => {
    const out = await page.evaluate(fn, arg);
    await settle();
    return out;
  };

  await page.locator('.slot--a .unit-add').click();
  await page.getByRole('menuitem', { name: /^Fake Amp/ }).first().click();
  await page.waitForFunction(() => {
    const amp = window.__lf.native.chain.chains()[0].units.find((u) => u.kind === 'plugin' && u.state === 'seated');
    return (window.__plugin.unit = amp?.id);
  });
  const panel = page.getByRole('dialog', { name: 'Fake Amp parameters' });
  const drive = panel.getByRole('slider', { name: 'Drive' });
  const tone = panel.getByRole('slider', { name: 'Tone' });
  const at = async (slider) => Number(await slider.inputValue());
  const drag = async (slider, value) => {
    await slider.fill(String(value));
    await settle();
  };
  const press = () => page.locator('.slot--a .unit[data-kind="plugin"] .unit__name').click();
  const openParams = async () => {
    await press();
    await drive.waitFor();
    await settle();
  };
  const closeParams = async () => {
    await page.keyboard.press('Escape');
    await panel.waitFor({ state: 'detached' });
  };
  const live = () => page.evaluate(() => window.__plugin.live);
  const sent = () => page.evaluate(() => window.__plugin.sent);
  const holdSets = () => run(() => { window.__plugin.holdSets = true; window.__plugin.sent = []; });
  const settleSet = (how) => run((h) => window.__plugin.sets.shift()[h](), how);
  /** Let every held set land, and the ones they were holding back. */
  const landAll = () => run(() => { window.__plugin.holdSets = false; for (const s of window.__plugin.sets.splice(0)) s.land(); });
  const holdLists = () => run(() => { window.__plugin.holdLists = true; });
  const refusals = () => consumeConsoleErrors('[chain] plugin parameter refused').length;
  /** A soft check on an open drawer over the plugin at Drive 0.2, Tone 0.5. */
  const check = async (name, fn) => {
    try {
      await run(() => Object.assign(window.__plugin, { live: { 1: 0.2, 2: 0.5 }, sent: [], holdSets: false, holdLists: false }));
      await openParams();
      await fn();
      console.log(`PASS ${name}`);
    } catch (e) {
      failures.push(name);
      console.log(`FAIL ${name}\n     ${String(e.message).split('\n').slice(0, 4).join('\n     ')}`);
    }
    // a red check leaves no set or listing held and no drawer open for the next one
    await landAll();
    await run(() => { window.__plugin.holdLists = false; for (const l of window.__plugin.lists.splice(0)) l(); });
    if (await panel.count()) await closeParams();
    refusals();
  };

  await check('a relist begun while a set is in flight keeps the slider on the player’s value', async () => {
    await holdSets();
    await drag(drive, 0.8);
    await run(() => window.__plugin.preset({}));
    assert.equal(await at(drive), 0.8, 'the relist that listed the old value');
    await landAll();
    assert.deepEqual([await at(drive), (await live())[1]], [0.8, 0.8]);
  });

  await check('one set in flight: the newest value per param goes after it, a closed drawer’s too', async () => {
    await holdSets();
    for (const [slider, value] of [[drive, 0.5], [tone, 0.6], [drive, 0.3], [tone, 0.65], [drive, 0.35]]) await drag(slider, value);
    assert.deepEqual(await sent(), ['1=0.5'], 'the first in flight, the rest wait');
    await closeParams();
    await openParams();
    assert.deepEqual([await at(drive), await at(tone)], [0.35, 0.65], 'a drawer opened meanwhile shows the values on their way');
    await closeParams();
    await landAll();
    assert.deepEqual(await sent(), ['1=0.5', '2=0.65', '1=0.35']);
    assert.deepEqual(await live(), { 1: 0.35, 2: 0.65 }, 'the plugin ends on the last drags');
  });

  await check('a refused value goes back to the one the plugin kept', async () => {
    await holdSets();
    await drag(drive, 0.9);
    assert.equal(await at(drive), 0.9, 'the player’s until the plugin answers');
    await settleSet('refuse');
    assert.equal(await at(drive), 0.2);
    assert.equal(refusals(), 1, 'one log line per refused set');
    // a drawer closed and opened while its value was on the way shows it, and goes back too
    await drag(drive, 0.7);
    await closeParams();
    await openParams();
    assert.equal(await at(drive), 0.7);
    await settleSet('refuse');
    assert.equal(await at(drive), 0.2);
  });

  await check('a refusal never overrides a newer value', async () => {
    await holdSets();
    await drag(drive, 0.8);
    await drag(drive, 0.6);
    await settleSet('refuse');
    assert.equal(await at(drive), 0.6, 'dragged since');
    await landAll();
    assert.deepEqual([await at(drive), (await live())[1]], [0.6, 0.6]);
    await holdSets();
    await drag(drive, 0.1);
    await run(() => window.__plugin.turn(1, 0.4));
    await settleSet('refuse');
    assert.equal(await at(drive), 0.4, 'turned in the plugin’s editor since');
  });

  await check('a listing older than a refusal does not bring its value back', async () => {
    await holdLists();
    await run(() => window.__plugin.preset({ 1: 0.45 }));
    await run(() => window.__plugin.turn(1, 0.3));
    await holdSets();
    await drag(drive, 0.9);
    await settleSet('refuse');
    await run(() => window.__plugin.lists.pop()());
    assert.equal(await at(drive), 0.3, 'the refusal’s own listing');
    await run(() => window.__plugin.lists.pop()());
    assert.equal(await at(drive), 0.3, 'the older one, landing last');
  });

  await check('a dragged value that waits owns its param against the plugin’s editor and a preset', async () => {
    await holdSets();
    await drag(drive, 0.45);
    await drag(tone, 0.7);
    await run(() => window.__plugin.turn(2, 0.9));
    assert.equal(await at(tone), 0.7, 'an editor turn');
    await run(() => window.__plugin.preset({ 2: 0.96 }));
    assert.equal(await at(tone), 0.7, 'a preset');
    await landAll();
    assert.deepEqual([await at(tone), (await live())[2]], [0.7, 0.7]);
    // Nothing waits: each turn moves the slider, a late echo of an older set first.
    await run(() => { window.__plugin.turn(2, 0.2); window.__plugin.turn(2, 0.85); });
    assert.equal(await at(tone), 0.85);
  });

  await check('of two listings the older one landing last changes nothing, nor does one older than an editor turn', async () => {
    await closeParams();
    await holdLists();
    await press();
    await run(() => window.__plugin.turn(1, 0.6));
    await run(() => window.__plugin.lists.pop()());
    assert.deepEqual([await at(drive), await at(tone)], [0.6, 0.5], 'a turn newer than the first listing');
    await run(() => window.__plugin.preset({ 1: 0.7, 2: 0.25 }));
    await run(() => window.__plugin.preset({ 1: 0.1, 2: 0.95, 3: 0.4 }));
    await run(() => window.__plugin.lists.pop()());
    await run(() => window.__plugin.lists.pop()());
    assert.deepEqual([await at(drive), await at(tone), await at(panel.getByRole('slider', { name: 'Gate' }))], [0.1, 0.95, 0.4]);
  });

  await check('each value is a number beside its slider, and a cut list says how many more there are', async () => {
    await drag(drive, 0.8);
    const row = panel.locator('.fxp-param', { hasText: 'Drive' }).locator('.fxp-param__val');
    assert.deepEqual([await row.textContent(), await panel.getByText(/more params/).count()], ['0.80', 0]);
    await run(() => window.__plugin.preset(Object.fromEntries(Array.from({ length: 16 }, (_, i) => [i + 1, 0.5]))));
    assert.deepEqual(
      [await row.textContent(), await panel.getByRole('slider').count(), await panel.getByText(/more params/).textContent()],
      ['0.50', 12, '+4 more params, use the editor'],
    );
    await page.screenshot({ path: 'logs/chain-param-inflight/cut-list.png' });
  });

  await check('a unit removed meanwhile drops what still waits, and a refusal then reads nothing', async () => {
    await holdSets();
    await drag(drive, 0.3);
    await drag(drive, 0.4);
    await closeParams();
    await run(() => window.__lf.native.chain.host.remove(window.__plugin.unit));
    const before = await page.evaluate(() => window.__plugin.listings);
    await settleSet('refuse');
    assert.deepEqual(await sent(), ['1=0.3'], 'nothing after the set in flight at the removal');
    assert.equal(await page.evaluate(() => window.__plugin.listings), before);
  });

  assert.deepEqual(failures, [], `${failures.length} red check(s)`);
});
