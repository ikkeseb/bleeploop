/**
 * pnpm probe named-sounds
 * Drive My sounds and a note slot's take label while the other slot is live.
 * Reload through IndexedDB, refuse a changed plugin before
 * touching the slot, restore the original bytes, open the recalled amp's editor, and roll back a half-loaded chain. An unsaved
 * sound a saved one replaced comes back by UNDO, from the note and from the library, its LIVE with it. LIVE stays on through a pick where it can. Scripted feed
 * and host replies only: no native plugin, real audio, or on-disk desktop upgrade.
 */
import assert from 'node:assert/strict';
import { probe } from '../harness/probe.ts';

// Fake Amp with state [0, 255, 31], encoded by tone() in chain-fake.mjs.
const ampTone = 'QkxUTgEABAAAAHZzdDMUAAAAQzpcRmFrZVxGYWtlQW1wLnZzdDMIAAAAZmFrZS5hbXAIAAAARmFrZSBBbXADAAAAAP8fKHcVIYVRgjY=';

await probe(async ({ open }) => {
  for (const chain of [false, true]) {
    const { page, consumeConsoleErrors } = await open({
      viewport: { width: 1920, height: 1080 },
      init: async (p) => {
        if (!chain) await p.route('**/src/platform/host.web.ts', async (route) => {
          const response = await route.fetch();
          await route.fulfill({ response, body: (await response.text()).replace('available: false', 'available: true') });
        });
        await p.addInitScript((enabled) => {
          window.__lfEngineFake = true;
          window.__lfChainFake = enabled;
        }, chain);
      },
    });
    page.setDefaultTimeout(5000);
    const boot = async () => {
      await page.waitForFunction(() => window.__lf?.native.opened.length > 0);
      if (!chain) await page.waitForFunction(async () => {
        const slots = await import('/src/ui/state/instrument.ts');
        return slots.nativeHostReady() && !slots.scanning();
      });
      await page.evaluate(() => window.__lf.native.emit({ seq: 1, reset: true, settings: [], events: [] }));
    };
    const scan = (id) => page.evaluate(async (id) => {
      const { platform: { pluginHost: host } } = await import('/src/platform/index.ts');
      const descriptor = { id, name: 'Probe Keys', path: '/probe/keys.clap', format: 'clap', isEffect: false };
      window.loads ??= [];
      host.scanPlugins = async () => [descriptor];
      host.takeTone = async () => Uint8Array.of(0, 255, 31);
      host.importTone = async (slot, bytes, plugin, named) => {
        if (!named) throw new Error('Do not overwrite startup settings before a named tone is accepted');
        window.loads.push(['import', slot, plugin.id, ...bytes]);
        return { ...descriptor, reloadToken: 99 };
      };
      host.loadPlugin = async (slot, path, key, token) => {
        window.loads.push(['load', slot, key, token]);
        return { slot, descriptor, tone: window.refuse ? 'failed' : 'restored' };
      };
      host.unloadPlugin = host.openEditor = host.forgetTone = async () => {};
      host.listParams = async () => [];
      await (await import('/src/ui/state/instrument.ts')).scanForPlugins();
    }, id);
    const library = page.locator('.sound-library');
    const show = () => (chain ? page.locator('.slot--a .unit-add') : page.getByLabel('Source for slot A')).click();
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
    if (chain) {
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
    } else {
      await scan('keys');
      await pick('Probe Keys');
    }
    await show();
    await library.getByRole('button', { name: /Save the sound/ }).click();
    const name = library.getByLabel('Name this sound');
    await name.fill('After dark');
    await name.press('Enter');
    await closed();
    if (!chain) await pick('Bass'); // leave no plugin for automatic rig recall
    await page.reload();
    await boot();

    const saved = library.getByText('After dark', { exact: true });
    const units = () => page.evaluate(() => window.__lf.native.chain.chains()[0].units.map(
      (u) => [u.kind, u.params?.instrument ?? null, !!u.bypass],
    ));
    if (chain) {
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
    } else {
      await scan('changed');
      await show();
      await saved.click();
      await error(/Probe Keys.*rescan/i);
      assert.deepEqual(await page.evaluate(() => window.loads), [], 'same name and path, different plugin');
      await scan('keys');
      await page.evaluate(() => { window.refuse = true; });
      await saved.click();
      await error(/without the saved settings/);
      assert.equal(await page.evaluate(async () => (await import('/src/ui/state/instrument.ts')).slotPlugins()[0]), null);
      await page.evaluate(() => { window.loads = []; window.refuse = false; });
    }
    await saved.click();
    await closed();
    const undo = page.locator('.toast').getByRole('button', { name: 'UNDO', exact: true });
    if (chain) {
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
      await show();
      await saved.click();
      await closed();
      assert.deepEqual([await label(), (await units())[1]], ['After dark', ['echo', null, true]]);
      await undo.click();
      await page.waitForFunction(() => document.querySelector('.slot--a .plate__name').textContent.trim() === 'After dark *');
      assert.deepEqual((await units())[1], ['echo', null, false], 'the edit is back');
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
      continue;
    }
    const restored = await page.evaluate(() => window.loads);
    console.log('Restored plugin:', restored);
    assert.deepEqual(restored, [['import', 0, 'keys', 0, 255, 31], ['load', 0, 'keys', 99]]);

    await page.evaluate(() => window.__lf.native.emit({ seq: 2, reset: false, events: [], live: [false, true] }));
    await page.waitForFunction(async () => {
      const { activeSlot } = await import('/src/ui/state/instrument.ts');
      const { inputArmed } = await import('/src/ui/state/native-io.ts');
      return activeSlot() === 0 && inputArmed()[1];
    });
    await page.evaluate(() => {
      for (const [seq, state] of [[3, 'Recording'], [4, 'Playing']]) {
        const length = state === 'Playing' ? 96000 : 0;
        const info = { state, length, armed: false, autoArmed: false, canUndo: false, canReverse: false,
          reversed: false, stopAt: null, fading: false, retakePass: 0 };
        window.__lf.native.emit({ seq, reset: false, events: [{ Lane: { frame: length, lane: 0, info } }] });
      }
    });
    await pick('Lead');
    await page.locator('.lp-lane').first().locator('.lp-lane__sound').filter({ hasText: 'After dark' }).click();
    await page.waitForFunction(() => window.loads.length >= 4);
    assert.deepEqual(await page.evaluate(() => window.loads.slice(2)), restored, 'track recalled the original tone');
    // A plugin over a slot set to Off, its level changed since: UNDO brings the plugin back, not Off.
    await pick('Off');
    await show();
    await library.locator('.sound-library__source').filter({ hasText: 'Probe Keys' }).click();
    await page.waitForFunction(async () => {
      const { setSlotLevel, slotPlugins } = await import('/src/ui/state/instrument.ts');
      if (!slotPlugins()[0]) return false;
      setSlotLevel(0, 0.5);
      return true;
    });
    await page.locator('.lp-lane').first().locator('.lp-lane__sound').filter({ hasText: 'After dark' }).click();
    await undo.click();
    await page.waitForFunction(async () => {
      const { slotLevel, slotPlugins } = await import('/src/ui/state/instrument.ts');
      return slotPlugins()[0]?.id === 'keys' && slotLevel(0) === 0.5;
    });
  }
});
