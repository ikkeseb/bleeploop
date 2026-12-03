/**
 * A plugin plate's parameter drawer (`PluginParamRows` in `src/ui/units/ChainLine.tsx`) while a set is in
 * flight, on the browser fake's chain (`src/platform/chain-fake.ts`): the probe gives the Fake Amp one
 * listed param (`params`), holds each `setParameter` before its value applies (`holdParam`, as a set the
 * plugin has not taken yet; the fake echoes no set, as a CLAP plugin need not) and reports a wholesale
 * change (`paramsChanged`, as a preset load).
 *
 * Proves: (1) a relist begun while the player's set is in flight, which lists the value from before it,
 * leaves the slider on the player's value, then and once the set lands; (2) a value dragged while an
 * earlier one is in flight is still sent after Parameters closes (the unit stays seated), and a drawer
 * opened meanwhile shows it; (3) a unit removed meanwhile drops what still waits; (4) no console error
 * and no uncaught page error (`probe` fails on any).
 *
 * Each check is soft: a run reports every red one, then fails. Cannot see the native host's set or
 * listing (their real timing, `src-tauri/src/host/unit_owner.rs`), a plugin's echo or WebView2.
 * Run: pnpm probe chain-param-inflight
 */
import assert from 'node:assert/strict';
import { probe } from '../harness/probe.ts';

const lane = (state) => ({ state, length: 0, armed: false, autoArmed: false, canUndo: false, canReverse: false, reversed: false, stopAt: null, fading: false, retakePass: 0 });
const DRIVE = { id: 1, name: 'Drive', minValue: 0, maxValue: 1, defaultValue: 0.2, value: 0.2 };

const failures = [];
let current = null;
async function check(name, fn) {
  try {
    await fn();
    console.log(`PASS ${name}`);
  } catch (e) {
    failures.push(name);
    console.log(`FAIL ${name}\n     ${String(e.message).split('\n').slice(0, 4).join('\n     ')}`);
    // a red check leaves no set held and no popover open for the next one
    await current?.evaluate(() => {
      window.__lf.native.chain.holdParam = null;
      window.__releaseParam?.();
    });
    await current?.keyboard.press('Escape').catch(() => {});
    await current?.waitForTimeout(150);
  }
}

await probe(async ({ open }) => {
  const { page } = await open({
    viewport: { width: 1920, height: 1080 },
    init: (p) =>
      p.addInitScript(() => {
        window.__lfEngineFake = true;
        window.__lfChainFake = true;
      }),
  });
  current = page;
  page.setDefaultTimeout(4000);
  const lanes = [0, 1, 2, 3, 4].map((i) => ({ Lane: { frame: 0, lane: i, info: lane('Empty') } }));
  await page.evaluate((events) => window.__lf.native.emit({ seq: 11, reset: true, settings: [], events }), lanes);
  const settle = () => page.waitForTimeout(120);
  const calls = () => page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.chain.calls)));
  const sets = async (unit) => (await calls()).filter((c) => c[0] === 'setParameter' && c[1] === unit).map((c) => c[3]);
  const listings = async (unit) => (await calls()).filter((c) => c[0] === 'listParams' && c[1] === unit).length;
  const listed = (unit) => page.evaluate((u) => window.__lf.native.chain.params.get(u)?.[0].value, unit);
  // returns nothing: an evaluate that answers the held promise would wait on it
  const hold = () =>
    page.evaluate(() => {
      window.__lf.native.chain.holdParam = new Promise((r) => (window.__releaseParam = r));
    });
  const release = async () => {
    await page.evaluate(() => {
      window.__lf.native.chain.holdParam = null;
      window.__releaseParam();
    });
    await settle();
  };

  // A Fake Amp in slot A, listing one param.
  await page.locator('.slot--a .unit-add').click();
  await page.getByRole('menuitem', { name: /^Fake Amp/ }).first().click();
  await page.waitForFunction(() => window.__lf.native.chain.chains()[0].units.some((u) => u.kind === 'plugin' && u.state === 'seated'));
  const amp = await page.evaluate(() => window.__lf.native.chain.chains()[0].units.find((u) => u.kind === 'plugin').id);
  await page.evaluate(([u, d]) => window.__lf.native.chain.params.set(u, [d]), [amp, DRIVE]);
  const plate = page.locator(`.unit[data-unit="${amp}"]`);
  const panel = page.getByRole('dialog', { name: 'Fake Amp parameters' });
  const slider = panel.getByRole('slider', { name: 'Drive' });
  const value = async () => Number(await slider.inputValue());
  const drag = async (v) => {
    await slider.evaluate((el, x) => {
      el.value = String(x);
      el.dispatchEvent(new Event('input', { bubbles: true }));
    }, v);
    await settle();
  };
  const openParams = async () => {
    await plate.locator('.unit__name').click();
    await slider.waitFor();
    await settle();
  };
  const closeParams = async () => {
    await page.keyboard.press('Escape');
    await panel.waitFor({ state: 'detached' });
  };

  await check('a relist begun while a set is in flight keeps the slider on the player’s value', async () => {
    await openParams();
    assert.equal(await value(), 0.2, 'the listed value first');
    await hold();
    await drag(0.8);
    assert.deepEqual(await sets(amp), [0.8], 'the set went out and is held');
    const before = await listings(amp);
    await page.evaluate((u) => window.__lf.native.chain.paramsChanged(u), amp);
    await page.waitForFunction(([u, n]) => window.__lf.native.chain.calls.filter((c) => c[0] === 'listParams' && c[1] === u).length > n, [amp, before]);
    await settle();
    const during = await value();
    await release();
    const after = await value();
    console.log(`     slider while held ${during}, after the set ${after}; the plugin holds ${await listed(amp)}`);
    assert.equal(await listed(amp), 0.8, 'the set landed');
    assert.equal(during, 0.8, 'the relist that listed the old value left the slider on the player’s value');
    assert.equal(after, 0.8, 'the slider ends on the value the plugin holds');
    await closeParams();
  });

  await check('a value dragged behind one in flight is sent after Parameters closes', async () => {
    await openParams();
    await hold();
    await drag(0.5);
    await drag(0.6);
    assert.deepEqual((await sets(amp)).slice(-1), [0.5], 'the first in flight, the second waits');
    await closeParams();
    await openParams();
    const reopened = await value();
    await closeParams();
    await release();
    const sent = (await sets(amp)).slice(-2);
    console.log(`     reopened while held: ${reopened}; the last sets ${JSON.stringify(sent)}; the plugin holds ${await listed(amp)}`);
    assert.deepEqual(sent, [0.5, 0.6], 'the waiting value went after the closed drawer’s set settled');
    assert.equal(await listed(amp), 0.6, 'the plugin ends on the last drag');
    assert.equal(reopened, 0.6, 'a drawer opened while it waited shows the value on its way');
    await openParams();
    assert.equal(await value(), 0.6, 'and a drawer opened after it shows it');
    await closeParams();
  });

  await check('a unit removed meanwhile drops what still waits', async () => {
    await openParams();
    await hold();
    await drag(0.3);
    await drag(0.4);
    await closeParams();
    await page.evaluate((u) => window.__lf.native.chain.host.remove(u), amp);
    await page.waitForFunction((u) => !window.__lf.native.chain.chains()[0].units.some((x) => x.id === u), amp);
    await release();
    const sent = await sets(amp);
    console.log(`     sets for the removed unit: ${JSON.stringify(sent.slice(-2))}`);
    assert.equal(sent.at(-1), 0.3, 'nothing after the set in flight at the removal');
  });

  assert.deepEqual(failures, [], `${failures.length} red check(s)`);
});
