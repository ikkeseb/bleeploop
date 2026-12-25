/**
 * pnpm probe named-sounds
 * Drive My sounds and a note slot's take label while the other slot is live.
 * Reload through IndexedDB, refuse a changed plugin and one that takes no saved settings before touching the
 * slot, restore the original bytes, open the recalled amp's editor, and roll back a half-loaded chain. An unsaved
 * sound a saved one replaced comes back by UNDO, from the note and from the library, its LIVE with it. LIVE stays on through a pick where it can. Scripted feed
 * and host replies only: no native plugin, real audio, or on-disk desktop upgrade.
 */
import assert from 'node:assert/strict';
import { probe } from '../harness/probe.ts';

// Fake Amp with state [0, 255, 31], encoded by tone() in chain-fake.mjs.
const ampTone = 'QkxUTgEABAAAAHZzdDMUAAAAQzpcRmFrZVxGYWtlQW1wLnZzdDMIAAAAZmFrZS5hbXAIAAAARmFrZSBBbXADAAAAAP8fKHcVIYVRgjY=';

await probe(async ({ open }) => {
    const { page, consumeConsoleErrors } = await open({
      viewport: { width: 1920, height: 1080 },
      init: (p) => p.addInitScript(() => { Object.assign(window, { __lfEngineFake: true, __lfDesktop: true }); }),
    });
    page.setDefaultTimeout(5000);
    const boot = async () => {
      await page.waitForFunction(() => window.__lf?.native.opened.length > 0);
      await page.evaluate(() => window.__lf.native.emit({ seq: 1, reset: true, settings: [], events: [] }));
    };
    const library = page.locator('.sound-library');
    const show = () => page.locator('.slot--a .unit-add').click();
    const pick = async (name) => {
      await show();
      await library.getByText(name, { exact: true }).click();
    };
    const closed = () => library.waitFor({ state: 'hidden' });
    const error = async (pattern) => {
      const message = await library.getByRole('alert').innerText();
      console.log('Recall refused:', message);
      assert.match(message, pattern);
    };

    await boot();
      await pick('Bass');
      await page.locator('.slot--a [data-kind="synth"]').waitFor();
      await pick('ECHO');
      await page.locator('.slot--a [data-kind="echo"] .plate__lamp').click();
      await page.waitForFunction(() => window.__lf.native.chain.chains()[0].units[1]?.bypass);
      await page.evaluate(async (tone) => {
        const { host, plugins } = window.__lf.native.chain;
        const amp = plugins.find((p) => p.descriptor.id === 'fake.amp').descriptor;
        await host.importTone(0, Uint8Array.from(atob(tone), (c) => c.charCodeAt(0)), amp);
      }, ampTone);
      await show();
      await library.getByRole('menuitem', { name: /Fake Amp/ }).click();
      await page.locator('.slot--a [data-kind="plugin"]').waitFor();
    await show();
    await library.getByRole('button', { name: /Save the sound/ }).click();
    const name = library.getByLabel('Name this sound');
    await name.fill('After dark');
    await name.press('Enter');
    await closed();
    await page.reload();
    await boot();

    const saved = library.getByText('After dark', { exact: true });
    const units = () => page.evaluate(() => window.__lf.native.chain.chains()[0].units.map(
      (u) => [u.kind, u.params?.instrument ?? null, !!u.bypass],
    ));
      await pick('REVERB');
      await page.locator('.slot--a [data-kind="reverb"]').waitFor();
      await page.evaluate(() => {
        const { host, failures } = window.__lf.native.chain;
        const recall = host.recall.bind(host);
        host.recall = async (slot, units) => {
          host.recall = recall;
          failures.set(units.find((u) => u.spec.kind === 'echo').id, 'Cannot seat echo');
          const { runAction } = await import('/src/app/actions.ts');
          window.recDisabled = document.querySelector('.lp-core').disabled;
          runAction('recDub');
          runAction('recDub', 1);
          return recall(slot, units);
        };
      });
      await show();
      await saved.click();
      await error(/The one you had is back/);
      consumeConsoleErrors('[sounds] recall failed');
      assert.ok(await page.evaluate(() => window.recDisabled && !window.__lf.native.sent.some(
        (c) => c.Action === 'RecDub' || c.ActionOn?.[1] === 'RecDub',
      )), 'neither the lane nor a transport key starts a take mid-replacement');
      assert.ok(await page.locator('.lp-core').first().isEnabled(), 'REC is available again after rollback');
      assert.deepEqual(await units(), [['reverb', null, false]], 'the prior chain survived a failed second add');
      // After a device change the chain's unit is on its way back: a take begun now would record without it.
      const recWhile = (reseating) => page.evaluate(async (on) => {
        const { native } = window.__lf;
        const [a, b] = native.chain.chains();
        native.emit({ seq: 10, reset: false, events: [], chains: [on ? { ...a, reseating: true } : a, b] });
        if (!on) return { off: document.querySelector('.lp-core').disabled };
        const { runAction } = await import('/src/app/actions.ts');
        const { laneCue } = await import('/src/ui/looper/gates.ts');
        const from = native.sent.length;
        runAction('recDub', 1);
        const shown = { off: document.querySelector('.lp-core').disabled, cue: laneCue() };
        for (let i = 0; i < 100 && native.sent.length === from; i++) await new Promise((r) => setTimeout(r, 10));
        return { ...shown, sent: native.sent.slice(from) };
      }, reseating);
      assert.deepEqual(await recWhile(true), { off: true, cue: { track: 1, text: 'Wait for the sound to finish loading.' }, sent: ['Press'] },
        'REC waits for the unit, on the lane and by key, and the lane says why');
      assert.deepEqual(await recWhile(false), { off: false }, 'REC is back with the unit');
      // The amp's file now answers as another plugin; then a host that reads none of its saved settings.
      await page.evaluate(async () => {
        const { pluginHost } = (await import('/src/platform/index.ts')).platform;
        const { scanForPlugins } = await import('/src/ui/state/instrument.ts');
        const scan = pluginHost.scanPlugins;
        pluginHost.scanPlugins = async () => (await scan()).map((p) => ({ ...p, id: `${p.id}.v2` }));
        await scanForPlugins(true);
        window.__rescan = () => { pluginHost.scanPlugins = scan; return scanForPlugins(true); };
      });
      const asked = () => page.evaluate(() => window.__lf.native.chain.calls.filter(([name]) => name === 'recall').length);
      const before = await asked();
      await saved.click();
      await error(/Fake Amp is missing or has changed.*Rescan plugins/);
      await page.evaluate(() => {
        const { host } = window.__lf.native.chain;
        const importTone = host.importTone;
        host.importTone = async () => { host.importTone = importTone; return { token: null, name: 'Fake Amp', matches: [] }; };
        return window.__rescan();
      });
      await saved.click();
      await error(/Fake Amp could not restore its settings/);
      assert.equal(await asked(), before, 'neither sound reached the chain');
      assert.deepEqual(await units(), [['reverb', null, false]], 'the chain that played stands');
    await saved.click();
    await closed();
    const undo = page.locator('.toast').getByRole('button', { name: 'UNDO', exact: true });
      const plays = (kinds) => page.waitForFunction((want) => {
        const now = window.__lf.native.chain.chains()[0].units;
        return now.map((u) => u.kind).join() === want && now.every((u) => u.state === 'seated');
      }, kinds);
      const live = (want) => page.waitForFunction(async (on) =>
        (await import('/src/ui/state/native-io.ts')).inputArmed()[0] === on, want);
      // The unsaved REVERB is one UNDO away, its LIVE with it. A second saved sound clicked by mistake, one that
      // fails to load included, does not push it out, and only the last replacement's note stands.
      await undo.click();
      await plays('reverb');
      await page.locator('.slot--a .slot__live').click();
      await live(true);
      await show();
      await saved.click();
      await closed();
      await plays('synth,echo,plugin');
      await live(false);
      await page.evaluate(() => {
        const { host, failures } = window.__lf.native.chain;
        const recall = host.recall.bind(host);
        host.recall = async (slot, units) => {
          host.recall = recall;
          failures.set(units.find((u) => u.spec.kind === 'echo').id, 'Cannot seat echo');
          return recall(slot, units);
        };
      });
      await show();
      await saved.click();
      await error(/The one you had is back/);
      consumeConsoleErrors('[sounds] recall failed');
      await saved.click();
      await closed();
      assert.equal(await undo.count(), 0, 'a note about an older replacement is gone');
      await show();
      await library.getByRole('button', { name: /UNDO.*REVERB/ }).click();
      await closed();
      await plays('reverb');
      await live(true);
      await show();
      assert.equal(await library.getByRole('button', { name: /UNDO/ }).count(), 0, 'nothing unsaved was replaced by the UNDO');
      await saved.click();
      await closed();
      // Off by the player's hand it stays off: the synth taken out leaves LIVE off, and he does not press it.
      await page.evaluate(() => {
        const { host, chains } = window.__lf.native.chain;
        return host.remove(chains()[0].units[0].id);
      });
      await plays('echo,plugin');
      await pick('Lead');
      await plays('synth,echo,plugin');
      await show();
      await library.getByRole('button', { name: /UNDO.*REVERB/ }).click();
      await closed();
      await plays('reverb');
      await page.waitForTimeout(200);
      await live(false);
      await show();
      await saved.click();
      await closed();
      await plays('synth,echo,plugin');
      const restored = await units();
      console.log('Restored chain:', restored);
      assert.deepEqual(restored, [['synth', 1, false], ['echo', null, true], ['plugin', null, false]]);
      const tone = await page.evaluate(async () => {
        const fake = window.__lf.native.chain;
        const amp = fake.chains()[0].units[2].id;
        // D29 binds the editor to the first instance. Adding and then reloading loses it.
        await fake.host.openEditor(amp);
        if (!fake.editorsOpen.has(amp)) throw new Error('The recalled amp editor did not open');
        const bytes = await fake.host.takeTone(amp);
        return bytes && btoa(String.fromCharCode(...bytes));
      });
      assert.equal(tone, ampTone, 'the recalled amp loaded the saved tone after a page reload');
      // A take keeps a way back to the sound it was played with, the other slot live or not.
      const feed = (seq, frame) => page.evaluate((f) => window.__lf.native.emit({ reset: false, events: [], ...f }), { seq, ...frame });
      await feed(20, { live: [false, true] });
      for (const [seq, state, length] of [[21, 'Recording', 0], [22, 'Playing', 96000]]) {
        await feed(seq, { events: [{ Lane: { frame: length, lane: 0, info: { state, length, armed: false, autoArmed: false, canUndo: false,
          canReverse: false, reversed: false, stopAt: null, fading: false, retakePass: 0 } } }] });
      }
      await feed(23, { live: [false, false] });
      await pick('Lead');
      await page.waitForFunction(() => window.__lf.native.chain.chains()[0].units[0].params.instrument === 0);
      await page.locator('.lp-lane').first().locator('.lp-lane__sound').filter({ hasText: 'After dark' }).click();
      await page.waitForFunction(() => window.__lf.native.chain.chains()[0].units[0]?.params?.instrument === 1);
      await plays('synth,echo,plugin');
      // A knob turned in the drawer: the amp sends no echo of it, and the sound is still no longer the saved one.
      await page.evaluate(() => {
        const { chains, params } = window.__lf.native.chain;
        params.set(chains()[0].units[2].id, [{ id: 1, name: 'Drive', minValue: 0, maxValue: 1, value: 0.5, flags: 0 }]);
      });
      const label = () => page.locator('.slot--a .plate__name').first().innerText();
      assert.equal(await label(), 'After dark');
      await page.locator('.slot--a [data-kind="plugin"] .unit__name').click();
      await page.getByRole('slider', { name: 'Drive' }).fill('0.2');
      await page.waitForFunction(() => document.querySelector('.slot--a .plate__name').textContent.trim() === 'After dark *', undefined, { timeout: 3000 })
        .catch(() => {});
      assert.equal(await label(), 'After dark *', 'a knob turned in the drawer marks the saved sound as changed');
      // The edit is unsaved too: loading the saved one over it leaves the edit one UNDO away, still marked.
      await page.keyboard.press('Escape');
      await page.locator('.slot--a [data-kind="echo"] .plate__lamp').click();
      await page.waitForFunction(() => !window.__lf.native.chain.chains()[0].units[1].bypass);
      const volume = page.getByRole('slider', { name: 'Volume for slot A', exact: true });
      await volume.fill('0.5');
      await show();
      await saved.click();
      await closed();
      assert.deepEqual([await label(), (await units())[1]], ['After dark', ['echo', null, true]]);
      await undo.click();
      await page.waitForFunction(() => document.querySelector('.slot--a .plate__name').textContent.trim() === 'After dark *');
      assert.deepEqual((await units())[1], ['echo', null, false], 'the edit is back');
      assert.equal(await volume.inputValue(), '0.5', 'its level with it');
      // A name typed into the open menu is a search, spaces included: it adds nothing.
      await show();
      await page.keyboard.type('fake amp');
      assert.equal((await units()).length, 3, 'a typed name adds nothing to the chain');
      assert.equal(await library.getByRole('searchbox').inputValue(), 'fake amp');
      // LIVE through a pick: on all the way where the sound can load beside the old one, off and back on where
      // both hold one plugin file (D29).
      await page.keyboard.press('Escape');
      const take = (at) => page.evaluate((i) => window.__lf.native.chain.host.remove(window.__lf.native.chain.chains()[0].units[i].id), at);
      await take(0);
      await plays('echo,plugin');
      await page.locator('.slot--a .slot__live').click();
      await live(true);
      const again = () => page.evaluate(async () => {
        const { applyChainSound, captureChainSound } = await import('/src/ui/state/sound-chain.ts');
        const from = window.__lf.native.sent.length;
        await applyChainSound(0, await captureChainSound(0));
        return window.__lf.native.sent.slice(from).filter((c) => c.SetSlotLive).map((c) => c.SetSlotLive[1]);
      });
      assert.deepEqual(await again(), [false, true], 'the same plugin file: off while the slot is empty');
      await live(true);
      await take(1);
      await plays('echo');
      assert.deepEqual(await again(), [], 'the guitar stays live');
      await live(true);
});
