/**
 * The plugin library on a chain page with no legacy plugin slots: the JACK chain profile's shape
 * (`pluginHost.library` without `pluginHost.available`, the JACK chain's caps; the platform's own fields are
 * `verify/guards/rig-upgrade.mjs`'s), on the browser engine and chain fakes (`__lfEngineFake`, `__lfChainFake`,
 * `__lfChainCaps = 'jack'`) with the web plugin host's library on (`__lfPluginLibrary`,
 * `src/platform/host.web.ts`). Drives the real command bar, Audio Settings and the `+` menu, on two pages:
 *
 * - boot's full scan done: the command bar's Rescan is shown and enabled, though no legacy plugin host ever
 *   started (`nativeHostReady` stays false), the Plugins page's rail lamp counts what the scan found, and `+`
 *   lists the scan's plugins in the formats the JACK chain takes (no VST2);
 * - boot's full scan failed (`__lfPluginScanFails`), the library empty: `+` still lists the plugins, from its
 *   own scan when it opens;
 * - on both, a plugin installed after boot (the fake's scan finds one more: `__lf.native.chain.plugins`) is not
 *   in `+` until Rescan is pressed; after the press (one forced scan) `+` lists it over the list it had, the rail
 *   lamp counts it, and picking it adds that plugin to the chain.
 *
 * Cannot see the native side: the scan itself (`src-tauri/src/host/scan.rs`) and the JACK shell's answer to it.
 * Saves logs/chain-library/red-<done|failed>.png on a failure. Run: pnpm probe chain-library
 */
import assert from 'node:assert/strict';
import { probe } from '../harness/probe.ts';

const LATER = { id: 'probe.later', name: 'Later Install', format: 'clap', path: 'C:\\Fake\\LaterInstall.clap', isEffect: true };
const lane = (i) => ({ Lane: { frame: 0, lane: i, info: { state: 'Empty', length: 0, armed: false, autoArmed: false, canUndo: false, canReverse: false, reversed: false, stopAt: null, fading: false, retakePass: 0 } } });

const VST2 = 'Fake Lookahead'; // the canned VST2: the JACK chain offers none

/** One page: boot (its full scan failed when `bootScanFails`), `+`, then a plugin installed and a Rescan. */
async function run(open, { bootScanFails }) {
  const tag = bootScanFails ? 'boot scan failed' : 'boot scan done';
  const { page, consumeConsoleErrors } = await open({
    viewport: { width: 1920, height: 1080 },
    init: (p) =>
      p.addInitScript((fails) => {
        window.__lfEngineFake = true;
        window.__lfChainFake = true;
        window.__lfChainCaps = 'jack';
        window.__lfPluginLibrary = true;
        if (fails) window.__lfPluginScanFails = 1;
      }, bootScanFails),
  });
  page.setDefaultTimeout(5000);
  try {
    await page.evaluate((events) => window.__lf.native.emit({ seq: 10, reset: true, settings: [], events }), [0, 1, 2, 3, 4].map(lane));
    // Boot: the device open, then the library's full scan (or its failure), with no legacy host.
    const booted = await page.evaluate(async (failed) => {
      const { platform } = await import('/src/platform/index.ts');
      const instrument = await import('/src/ui/state/instrument.ts');
      // the scans the page asks for, forced or not, as the fake's scan answers them
      const scan = platform.pluginHost.scanPlugins.bind(platform.pluginHost);
      window.__scans = [];
      platform.pluginHost.scanPlugins = (force = false) => {
        window.__scans.push(force);
        return scan(force);
      };
      const deadline = Date.now() + 10000;
      const done = () => (failed ? (window.__lfPluginScanFails ?? 0) === 0 : instrument.availablePlugins().length > 0);
      while (window.__lf.native.opened.length === 0 || instrument.scanning() || !done()) {
        if (Date.now() > deadline) break;
        await new Promise((r) => setTimeout(r, 20));
      }
      return {
        chain: platform.chain.available,
        slots: platform.pluginHost.available,
        library: platform.pluginHost.library,
        formats: platform.chain.caps.pluginFormats,
        hostReady: instrument.nativeHostReady(),
        found: instrument.availablePlugins().map((p) => p.name),
        canned: window.__lf.native.chain.plugins.map((p) => p.descriptor.name),
      };
    }, bootScanFails);
    console.log(JSON.stringify({ tag, booted }));
    assert.deepEqual([booted.chain, booted.slots, booted.hostReady], [true, false, false], `${tag}: chain mode, no legacy slots, no legacy host`);
    assert.deepEqual(booted.formats, ['clap', 'vst3'], `${tag}: the JACK chain's caps`);

    const rescan = page.getByRole('button', { name: 'Rescan plugins', exact: true });
    assert.equal(await rescan.count(), 1, `${tag}: the command bar shows Rescan on a chain page with no legacy slots`);
    assert.equal(await rescan.isEnabled(), true, `${tag}: Rescan is enabled after the chain boot`);
    assert.equal(booted.library, true, `${tag}: the plugin library on`);
    if (bootScanFails) {
      assert.deepEqual(booted.found, [], "boot's failed scan leaves the library empty");
      assert.equal(consumeConsoleErrors('[instrument] plugin scan failed').length, 1, "boot's failed scan logs one line");
    }
    else assert.deepEqual(booted.found, booted.canned, "boot's full scan fills the library");

    const railWord = async () => {
      await page.evaluate(() => window.__lf.ui.openSettings('plugins'));
      const word = await page.locator('#lf-settings-state-plugins').textContent();
      await page.keyboard.press('Escape');
      return word;
    };
    const n = booted.found.length;
    if (n > 0) assert.equal(await railWord(), `${n} plugins`, "the Plugins page's lamp counts the library");

    /** The plugin names `+` on slot A offers, the menu closed again. */
    const offered = async () => {
      await page.locator('.slot--a .unit-add').click();
      const items = await page.getByRole('menuitem').allTextContents();
      await page.keyboard.press('Escape');
      return items;
    };
    const before = await offered();
    console.log(JSON.stringify({ tag, before }));
    for (const name of booted.canned.filter((c) => c !== VST2)) assert.ok(before.some((t) => t.includes(name)), `${tag}: + lists ${name}`);
    assert.ok(!before.some((t) => t.includes(VST2)), `${tag}: + offers no VST2 on the JACK chain`);
    assert.ok(!before.some((t) => t.includes(LATER.name)), `${tag}: a plugin not yet installed is not offered`);

    // Installed after boot: the fake's scan finds one more, and only a Rescan shows it.
    await page.evaluate((d) => window.__lf.native.chain.plugins.push({ descriptor: d, latency: 0 }), LATER);
    assert.ok(!(await offered()).some((t) => t.includes(LATER.name)), `${tag}: no scan yet: not offered`);
    const scansBefore = await page.evaluate(() => window.__scans.length);
    await rescan.click();
    await page.waitForFunction(async () => !(await import('/src/ui/state/instrument.ts')).scanning());
    assert.deepEqual(await page.evaluate((from) => window.__scans.slice(from), scansBefore), [true], `${tag}: one forced scan`);
    const after = await offered();
    console.log(JSON.stringify({ tag, after }));
    assert.ok(after.some((t) => t.includes(LATER.name)), `${tag}: + lists the plugin the Rescan found`);
    assert.equal(await railWord(), `${booted.canned.length + 1} plugins`, `${tag}: the lamp counts it`);

    await page.locator('.slot--a .unit-add').click();
    await page.getByRole('menuitem', { name: new RegExp(`^${LATER.name}`) }).first().click();
    await page.waitForTimeout(200);
    const adds = await page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.chain.calls)).filter(([name]) => name === 'add'));
    console.log(JSON.stringify({ tag, adds }));
    assert.equal(adds.length, 1, `${tag}: one add`);
    assert.deepEqual(adds[0][3], { kind: 'plugin', plugin: { format: LATER.format, path: LATER.path, id: LATER.id } }, `${tag}: the picked plugin is added to slot A`);
    assert.equal(adds[0][1], 0, `${tag}: on slot A`);
  } catch (e) {
    await page.screenshot({ path: `logs/chain-library/red-${bootScanFails ? 'failed' : 'done'}.png` }).catch(() => {});
    throw e;
  } finally {
    await page.close().catch(() => {});
  }
}

await probe(async ({ open }) => {
  await run(open, { bootScanFails: false });
  await run(open, { bootScanFails: true });
});
