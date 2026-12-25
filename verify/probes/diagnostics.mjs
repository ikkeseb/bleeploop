/**
 * Help's "About this build" (`src/ui/settings/diagnostics.ts`): the version + commit line, Copy
 * diagnostics and Open log folder, driven through the rendered popover with clipboard permissions
 * granted. Three pages, each a fresh app:
 *
 * - browser build (no engine: `pnpm dev` without the fake): About sits on Help's Manual tab, and its line,
 *   also in the DOM while Help shows its reference (where the release smoke reads it), reads
 *   package.json's version and the commit Vite built from (GITHUB_SHA in CI, else git); Open log folder
 *   is absent; Copy diagnostics
 *   puts the build, "no engine", both slots empty and the user agent on the clipboard, no sample rate
 *   (no device runs) and no log line, and toasts "Diagnostics copied";
 * - a log folder, an ASIO build and two chains standing in for the Windows app (engine mode on the web
 *   engine and chain fakes, `platform.logs` and the ASIO status replaced in the page before Help
 *   opens): the ASIO licence lines render, Open log folder shows and calls the host, and the copied block
 *   names the ASIO status, each chain's units in order, the plugin with its format (never its path) and one
 *   that is off marked, and the folder;
 * - engine mode on the web engine fake (`window.__lfEngineFake`): the block reads the device that runs, and
 *   in Audio Settings Tab from the DIAGNOSTICS rail tab focuses that page (it holds no control of its own).
 *
 * Cannot see the Rust commands, Explorer, WebView2's clipboard or a real device: every native answer
 * here is a stand-in. Run: pnpm probe diagnostics [--shots=<dir>]
 */
import assert from 'node:assert/strict';
import { buildCommit } from '../../scripts/build-commit.mjs';
import { readFileSync } from 'node:fs';
import { arg, probe } from '../harness/probe.ts';

const shots = arg('shots');
const version = JSON.parse(readFileSync(new URL('../../package.json', import.meta.url), 'utf8')).version;
// The same answer vite.config.ts bakes in; the probe's Vite runs from this checkout. Its "-dirty" is read
// when Vite starts, and a file saved during the run can flip it: the commit must match, the suffix may not.
const commit = buildCommit().replace(/-dirty$/, '');
const LOG_DIR = '%LOCALAPPDATA%\\com.bleeploop.app\\logs';

await probe(async ({ browser, open }) => {
  const context = await browser.newContext({ permissions: ['clipboard-read', 'clipboard-write'] });

  /** Open Help on its Manual tab, bring About this build into view and return its section. */
  const openAbout = async (page) => {
    await page.getByRole('button', { name: 'Help', exact: true }).click();
    await page.getByRole('tab', { name: 'Manual', exact: true }).click();
    const about = page.locator('#lf-help-popover .help__sec', { has: page.getByRole('heading', { name: 'About this build' }) });
    await about.scrollIntoViewIfNeeded();
    return about;
  };
  /** Click Copy diagnostics, wait for its toast, and return what landed on the clipboard as lines (the
   * Windows clipboard hands the block back with CRLF). */
  const copy = async (page, about) => {
    await page.evaluate(() => navigator.clipboard.writeText(''));
    await about.getByRole('button', { name: 'Copy diagnostics' }).click();
    await page.locator('.toast', { hasText: 'Diagnostics copied' }).waitFor({ timeout: 5000 });
    const text = await page.evaluate(() => navigator.clipboard.readText());
    console.log(`copied:\n${text}`);
    return text.split(/\r?\n/);
  };

  // 1. The browser build.
  {
    const { page } = await open({ context, viewport: { width: 1280, height: 820 } });
    // scripts/release-smoke.mjs reads the build line as `?` opens Help, on the reference tab: the
    // manual's About must be in the DOM there too.
    await page.getByRole('button', { name: 'Help', exact: true }).click();
    const smokeRead = await page.evaluate(() => document.querySelector('#lf-help-popover .help__about')?.textContent?.trim() ?? null);
    await page.keyboard.press('Escape');
    const about = await openAbout(page);
    const label = (await about.locator('.help__about').first().textContent())?.trim() ?? '';
    assert.equal(smokeRead, label, "the release smoke's read of the build line on Help's reference tab");
    assert.match(label, new RegExp(`^BleepLoop ${version.replaceAll('.', '\\.')} · ${commit}(-dirty)?$`), 'the version line');
    assert.equal(await about.getByRole('button', { name: 'Open log folder' }).count(), 0, 'Open log folder in the browser build');
    if (shots) await page.screenshot({ path: `${shots}/diagnostics-about-web.png` });
    const lines = await copy(page, about);
    const userAgent = await page.evaluate(() => navigator.userAgent);
    assert.equal(lines[0], `${label} (dev build)`, 'the build line');
    for (const line of ['App: browser build', 'Audio: no engine (browser build)', 'Slot A: empty (input only)', 'Slot B: empty (input only)', `OS/WebView: ${userAgent}`]) {
      assert.ok(lines.includes(line), `missing "${line}"`);
    }
    assert.ok(!lines.some((l) => l.startsWith('Sample rate')), 'a sample rate without a device');
    assert.ok(!lines.some((l) => l.startsWith('Log folder')), 'a log line without a log file');
    await page.close();
  }

  // 2. A log folder and two chains, as the Windows app has them (engine mode, on the fake).
  {
    const { page } = await open({
      context,
      viewport: { width: 1280, height: 820 },
      init: (p) => p.addInitScript(() => { window.__lfEngineFake = true; window.__lfChainFake = true; }),
    });
    await page.waitForFunction(() => window.__lf.native.opened.length > 0, undefined, { timeout: 10_000 });
    await page.evaluate(async (dir) => {
      const { platform } = await import('/src/platform/index.ts');
      const { probeAsio } = await import('/src/ui/state/audio-devices.ts');
      window.__logOpens = 0;
      platform.logs = { available: true, path: async () => dir, open: async () => void window.__logOpens++ };
      await platform.chain.add(0, 1, { kind: 'plugin', plugin: { format: 'vst3', path: 'C:\\Fake\\FakeAmp.vst3', id: 'fake.amp' } }, 0);
      await platform.chain.add(0, 2, { kind: 'ring', bypass: true }, 1);
      await platform.chain.add(1, 3, { kind: 'synth', params: { instrument: 1 } }, 0);
      // An ASIO build launched with --disable-asio: the licence lines render, the driver stays untouched.
      platform.pluginHost.asioProbe = async () => ({ status: 'disabled-by-flag', detail: '' });
      await probeAsio(true);
    }, LOG_DIR);
    const about = await openAbout(page);
    assert.equal(await about.getByRole('img', { name: 'ASIO Compatible' }).count(), 1, 'the ASIO logo in an ASIO build');
    await about.getByRole('button', { name: 'Open log folder' }).click();
    assert.equal(await page.evaluate(() => window.__logOpens), 1, 'Open log folder did not call the host');
    if (shots) await page.screenshot({ path: `${shots}/diagnostics-about-app.png` });
    const lines = await copy(page, about);
    assert.ok(lines.includes('ASIO status: disabled-by-flag'), 'the ASIO status line');
    assert.ok(lines.includes('Slot A: Fake Amp (VST3) > RING MOD (off)'), 'the units of slot A in order');
    assert.ok(lines.includes('Slot B: Bass'), "slot B's instrument by its name");
    assert.equal(lines.at(-1), `Log folder: ${LOG_DIR}`, 'the log line');
    assert.ok(!lines.some((l) => /fakeamp\.vst3/i.test(l)), 'a plugin path in the block');
    await page.close();
  }

  // 3. Engine mode: the device that runs.
  {
    const { page } = await open({
      context,
      viewport: { width: 1280, height: 820 },
      init: (p) => p.addInitScript(() => { window.__lfEngineFake = true; }),
    });
    await page.waitForFunction(() => window.__lf.native.opened.length > 0, undefined, { timeout: 10_000 });
    const about = await openAbout(page);
    const lines = await copy(page, about);
    for (const line of ['Audio: native engine', 'Backend: WASAPI', 'Device: Fake input → Fake output', 'Sample rate: 48000 Hz']) {
      assert.ok(lines.includes(line), `missing "${line}"`);
    }
    assert.ok(lines.some((l) => /^Buffer: \d+ frames$/.test(l)), 'the buffer');
    // Audio Settings' DIAGNOSTICS page holds no control: Tab from its rail tab lands on the page itself,
    // never past the panel.
    await page.keyboard.press('Escape');
    await page.evaluate(() => window.__lf.ui.openSettings('diagnostics'));
    await page.locator('#lf-settings-tab-diagnostics').focus();
    await page.keyboard.press('Tab');
    const tabbed = await page.evaluate(() => document.activeElement?.id || document.activeElement?.getAttribute('aria-label'));
    assert.equal(tabbed, 'lf-settings-diagnostics', 'Tab from the DIAGNOSTICS tab focuses its page');
    await page.close();
  }

  await context.close();
});
