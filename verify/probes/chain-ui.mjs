/**
 * The chain in the slot row and the OTT's face (`src/ui/units/`), driven as a player drives them, on the
 * browser fake's chain (`docs/unit-contract.md` §10, `src/platform/chain-fake.ts`): the row draws each slot's
 * chain from the feed's `chains`.
 *
 * - add: each built-in through the `+` menu (ECHO, REVERB, RING MOD, OTT), a synth and a plugin; each is
 *   one `add` call at the chain's end and a plate in the chain's order, its mark beside its name;
 * - the contract's known refusals judged in the row, the slot's tag and no call (a ninth unit, an effect
 *   moved ahead of a source by the menu or a drag, a source moved), judged against the chain the edits
 *   already sent leave: an effect dragged to the front while the source's removal waits for a take is sent;
 *   a reloading source keeps LIVE away and is the source a replacement on a full chain takes;
 * - move: by the plate's menu, reached by the keyboard's arrows, focus kept on the moved plate's menu; by
 *   dragging a plate (one move per drop, the same index whatever the pointer's step, slow or fast); a
 *   press released outside before it was a drag, Escape (the pointer let go, a keyboard press after it
 *   not eaten; held, its repeats keep the release's click eaten), a lost capture, a plate unmounted or
 *   parked mid-drag each leave no drag behind and send nothing; a move queued behind a held edit says so on its plate at once;
 * - the plate's menu keeps its focused entry through a `chains` report; a resize that folds a slot with the
 *   focus in a plate's menu hands the focus to its fold plate, while an open OTT face stays open, its focus kept;
 * - bypass: the lamp sends `ToggleUnit`, the plate shows the feed's bypass; remove by the menu, focus to a
 *   surviving plate's menu;
 * - states on the plate, in its accessible name and said in the slot's live region: `loading`, `waiting`
 *   while a take holds a latency edit, a held removal, `failed` (a failed add) and parked, apart, the full
 *   reason in the plate's menu and its chevron's description; a unit that is not seated offers no
 *   Parameters, no listParams goes out for it, and an open face of a unit that gets parked closes; a failed
 *   add's lamp adds the same unit again at its place, bypassed if it was, and failing again leaves it failed;
 * - LIVE follows the applied head: a synth still loading does not take it away;
 * - a plugin added from `+` starts itself once seated: LIVE where the chain takes input, unless the player
 *   pressed LIVE since; the chain's first plugin opens its editor; one a take held back, one that seats while a
 *   lane records or waits to, or a restored one, nothing; it starts once its add answered `seated` and the feed
 *   shows it so, whichever comes first;
 * - the GO LIVE pedal passes a slot a SYNTH heads: it stops and starts the amp in the other slot;
 * - the keys slot follows a source once it applies at a chain's head: the player's add of a SYNTH or of an
 *   instrument plugin (an effect's add moves nothing), a restored one (a scripted report, no call) only while
 *   the player has chosen nothing this launch; keys a restore gave are no sound in a take until a note is played;
 * - a slot whose saved units are still to come (`ChainState.restoring`) says so while it is empty and refuses an
 *   add and a recall; what is back is the player's, and so is the slot once the restore is done with it; REC waits
 *   for them only on a slot that is LIVE or whose notes the player chose;
 * - on a guitar-first install (a first launch), the keyboard waits hidden through an effect's add, and the
 *   `+` menu's built-in instrument shows it where it returns and spends the wait (the stored layout);
 * - the slot's level and the note target: `SetSlotGain`, `{ Slot: n }`, never
 *   `SetInstrumentGain`; a plugin's editor window closed by its own close clears the plate's editor press;
 * - a synth choice on a slot a seated SYNTH heads (the `+` menu's instrument, `selectSynth`) is one
 *   `pickSynth` to the router, never an add: the model takes it, the plate reads it, the slot becomes the
 *   MIDI slot (the pick alone, then its note target), the drum layout follows a Drum pick; the same pick
 *   again sends none; a pick that undoes one still on its way is sent, and so is one the feed shows while a
 *   later pick is still on its way (the engine applying held picks one at a time); a pick the router took
 *   stays on its way when a device-down batch beside it drops a press; a key pressed after a pick the router
 *   took, before the feed shows it, gets its note-off, and one held before it (released with the pick)
 *   sends none;
 * - an editor opened before its slot folded is closed, not opened again, by the next press;
 * - the row's popovers hang from their plate (the name's Parameters, the `+` menu);
 * - the OTT face: a press on the plate's name opens it under the row; DEPTH by the keyboard and by a drag
 *   sends `SetUnitParam` and shows the feed's value; its glass (read-outs, NOW ladders, history, level
 *   meters) and the plate's visible miniature follow scripted `unitMeters` frames, and clear when a
 *   complete frame omits the unit;
 * - per size (1920x1080, 2560x1440, 1000x700, 960x600; a chain of four in slot A, at 960 also of eight):
 *   each unit's expected controls present, reached by the pointer (in the window, inside every box that
 *   clips it, topmost) and by Tab; the `+` always in sight; a scrolling line's cue outside the plates and
 *   no mask over their text; the face's legends at 12 px or more and its controls in reach;
 *
 * Each check is soft (`check`): a run reports every red one, then fails. `--shots=<dir>` writes screenshots
 * (`chain-<scene>-<W>x<H>.png`): the chain of four and the face open with its meters live at each size, a drag
 * in flight and a failed and a parked plate at the first size, and the chain of eight at 960. Cannot see the native engine (it does not
 * speak the chain yet) or any sound.
 * Run: pnpm probe chain-ui
 */
import assert from 'node:assert/strict';
import { arg, probe } from '../harness/probe.ts';

const SHOTS = arg('shots');
const lane = (state) => ({ state, length: 0, armed: false, autoArmed: false, canUndo: false, canReverse: false, reversed: false, stopAt: null, fading: false, retakePass: 0 });
const emptyLanes = () => [0, 1, 2, 3, 4].map((i) => ({ Lane: { frame: 0, lane: i, info: lane('Empty') } }));
const SIZES = [
  [1920, 1080],
  [2560, 1440],
  [1000, 700],
  [960, 600],
];

const failures = [];
/** The page a check runs on. */
let current = null;
/** A soft check: its name and PASS, or FAIL with why; the probe fails at the end if any did. */
async function check(name, fn) {
  try {
    await fn();
    console.log(`PASS ${name}`);
  } catch (e) {
    failures.push(name);
    // what the page showed when it went red, for the reader of the log
    await current?.screenshot({ path: `logs/chain-ui/red-${failures.length}.png` }).catch(() => {});
    console.log(`FAIL ${name}\n     ${String(e.message).split('\n').slice(0, 4).join('\n     ')}`);
    // a red check leaves no button held and no popover open for the next one
    await current?.mouse.up().catch(() => {});
    for (let k = 0; k < 2; k++) await current?.keyboard.press('Escape').catch(() => {});
    await current?.waitForTimeout(150).catch(() => {});
  }
}

await probe(async ({ open }) => {
  for (const [W, H] of SIZES) {
    const first = W === 1920;
    const { page, consumeConsoleErrors } = await open({
      viewport: { width: W, height: H },
      init: (p) =>
        p.addInitScript(() => {
          window.__lfEngineFake = true;
        }),
    });
    current = page;
    // a soft check's missing element fails in seconds, never the default half minute
    page.setDefaultTimeout(4000);
    let seq = 10;
    const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
    await emit({ reset: true, settings: [], events: emptyLanes() });
    await page.evaluate(() => {
      let n = 0x100;
      window.__lf.native.chain.mint = () => ++n;
    });
    const chains = () => page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.chain.chains())));
    const calls = () => page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.chain.calls)));
    const sent = () => page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.sent)));
    const ids = async (slot) => (await chains())[slot].units.map((u) => u.id);
    const domIds = (slot) => page.$$eval(`.slot--${slot} .unit`, (els) => els.map((e) => Number(e.dataset.unit)));
    const plate = (id) => page.locator(`.unit[data-unit="${id}"]`);
    const settle = () => page.waitForTimeout(120);
    const unitOf = async (kind, slot = 0) => (await chains())[slot].units.find((u) => u.kind === kind)?.id;
    /** What has the focus: its classes and its plate's unit, or `body`. */
    const active = () =>
      page.evaluate(() => {
        const a = document.activeElement;
        if (!a || a === document.body) return 'body';
        const p = a.closest('.unit');
        return `${a.className}${p ? `@${p.dataset.unit}` : ''}`;
      });
    /** Add through the slot's `+` menu: the menu item whose name starts with `label`. */
    const add = async (slot, label) => {
      await page.locator(`.slot--${slot} .unit-add`).click();
      await page.getByRole('menuitem', { name: new RegExp(`^${label}`) }).first().click();
      await settle();
    };
    const menu = async (id, item) => {
      await plate(id).locator('.plate__menu').click();
      await page.getByRole('menuitem', { name: item, exact: true }).click();
      await settle();
    };
    /** Show slot `slot`'s whole line where the row folded it to a plate. */
    const show = async (slot) => {
      const fold = page.locator(`.slot--${slot} .slot__fold`);
      if (await fold.count()) await fold.click();
      await settle();
    };
    const tag = (slot) => page.locator(`.slot--${slot} .unit-err`).textContent({ timeout: 1000 }).catch(() => null);
    const said = (slot) => page.locator(`.unit-said[data-slot="${slot}"]`).textContent();
    const label = (id) => plate(id).getAttribute('aria-label');
    const shot = (name) => (SHOTS ? page.screenshot({ path: `${SHOTS}/chain-${name}-${W}x${H}.png` }) : null);
    /** The centre of plate `id`'s name, where a drag takes it. */
    const grip = async (id) => {
      const b = await plate(id).locator('.plate__name').boundingBox();
      return { x: b.x + 10, y: b.y + b.height / 2 };
    };
    /** Every element of `selector` in the window, inside every box that clips it, and the topmost thing at its
     * centre (a scroller brings it in). */
    const reach = (selector) =>
      page.$$eval(selector, (els) =>
        els.map((el) => {
          el.scrollIntoView({ block: 'nearest', inline: 'nearest' });
          const r = el.getBoundingClientRect();
          const x = r.left + r.width / 2;
          const y = r.top + r.height / 2;
          const inside = r.width > 0 && r.height > 0 && r.left >= 0 && r.top >= 0 && r.right <= innerWidth + 0.5 && r.bottom <= innerHeight + 0.5;
          const hit = document.elementFromPoint(x, y);
          // inside every box that clips it too (a chain's line that cannot scroll hides what passes its end)
          let shown = true;
          for (let p = el.parentElement; p; p = p.parentElement) {
            const cs = getComputedStyle(p);
            if (cs.overflowX === 'visible' && cs.overflowY === 'visible') continue;
            const b = p.getBoundingClientRect();
            if (r.left < b.left - 0.5 || r.right > b.right + 0.5 || r.top < b.top - 0.5 || r.bottom > b.bottom + 0.5) shown = false;
          }
          return { what: el.getAttribute('aria-label') ?? el.className, ok: inside && shown && !!hit && (hit === el || el.contains(hit)) };
        }),
      );
    const unreached = async (selector) => (await reach(selector)).filter((r) => !r.ok).map((r) => r.what);
    /** The smallest legend or number the face draws, in CSS pixels as rendered (its type times its scale). */
    const faceTypeMin = () =>
      page.evaluate(() => {
        const face = document.querySelector('.ott');
        const scale = face.getBoundingClientRect().width / face.offsetWidth;
        let min = Infinity;
        let what = '';
        for (const el of face.querySelectorAll('*')) {
          const text = [...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim() !== '');
          if (!text) continue;
          const px = parseFloat(getComputedStyle(el).fontSize) * scale;
          if (px < min) [min, what] = [px, `${el.className}: ${el.textContent.trim()}`];
        }
        return { min, what };
      });

    if (first) {
      // ── add each built-in: one `add` each, at the chain's end, in order ───────────────────────────────
      await check('add: each built-in through the + menu, one add call each at the chain end', async () => {
        for (const name of ['ECHO', 'REVERB', 'RING MOD', 'OTT']) await add('a', name);
        const c = await chains();
        assert.deepEqual(c[0].units.map((u) => [u.kind, u.state]), [['echo', 'seated'], ['reverb', 'seated'], ['ring', 'seated'], ['ott', 'seated']]);
        const adds = (await calls()).filter((x) => x[0] === 'add');
        assert.deepEqual(adds.map((x) => [x[1], x[3].kind, x[4]]), [[0, 'echo', 0], [0, 'reverb', 1], [0, 'ring', 2], [0, 'ott', 3]]);
        assert.deepEqual(await domIds('a'), await ids(0), 'the DOM draws the chain in its order');
        assert.deepEqual(await page.$$eval('.slot--a .unit .plate__name', (els) => els.map((e) => e.textContent)), ['ECHO', 'REVERB', 'RING MOD', 'OTT']);
        assert.equal(await page.locator('.slot--a .unit[data-kind="ott"] .unit-mini--ott > i').count(), 3, "the OTT plate's miniature");
        assert.match(await said(0), /OTT ready/, 'the slot says what came');
      });
      await check('bypass: the lamp sends ToggleUnit and the plate shows the feed’s bypass', async () => {
        const echo = (await ids(0))[0];
        const lamp = plate(echo).locator('.plate__lamp');
        assert.equal(await lamp.getAttribute('aria-pressed'), 'true');
        await lamp.click();
        await settle();
        assert.ok((await sent()).some((c) => c.Action?.ToggleUnit === echo), 'ToggleUnit sent');
        assert.equal((await chains())[0].units[0].bypass, true, 'the fake bypassed it');
        assert.equal(await lamp.getAttribute('aria-pressed'), 'false', 'the lamp reads bypassed');
        assert.match(await label(echo), /bypassed/, 'its accessible name says so');
        assert.ok(await plate(echo).evaluate((e) => e.classList.contains('plate--byp')));
        await lamp.click();
        await settle();
        assert.equal((await chains())[0].units[0].bypass, false, 'and back on');
      });
      await check('move by the menu: the arrows reach Move right, one move call, focus stays on the moved plate', async () => {
        const [a, b, c, d] = await ids(0);
        const before = (await calls()).length;
        await plate(a).locator('.plate__menu').focus();
        await page.keyboard.press('Enter');
        await page.getByRole('menu').waitFor();
        // the first enabled entry has the focus; the arrows walk the rest (Move left is disabled at the head)
        assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Parameters');
        await page.keyboard.press('ArrowDown');
        assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Move right', 'ArrowDown skips the disabled Move left');
        await page.keyboard.press('Enter');
        await settle();
        const made = (await calls()).slice(before);
        assert.deepEqual(made, [['move', a, 1]]);
        assert.deepEqual(await ids(0), [b, a, c, d]);
        assert.deepEqual(await domIds('a'), [b, a, c, d]);
        assert.equal(await active(), `plate__menu slot-pop__trigger@${a}`, "focus stays on the moved plate's menu");
        await menu(a, 'Move left');
        assert.deepEqual(await ids(0), [a, b, c, d], 'Move left back');
      });
      await check('the plate menu keeps its focused entry through a chains report', async () => {
        const [a, b] = await ids(0);
        await plate(a).locator('.plate__menu').focus();
        await page.keyboard.press('Enter');
        await page.keyboard.press('ArrowDown');
        await page.evaluate(() => (document.activeElement.__kept = true));
        // two reports while the menu is open (another plate parked, then reseated)
        await page.evaluate((id) => window.__lf.native.chain.park(id, 'probe'), b);
        await settle();
        await page.evaluate((id) => window.__lf.native.chain.reseat(id), b);
        await settle();
        assert.equal(await page.evaluate(() => document.activeElement.__kept === true && document.activeElement.textContent), 'Move right', 'the same entry, still focused');
        await page.keyboard.press('Escape');
        await settle();
        assert.equal(await active(), `plate__menu slot-pop__trigger@${a}`, 'Escape hands focus back to the chevron');
      });

      // ── the drag: one move per drop, judged at the release; every way a press ends leaves nothing behind ──
      for (const steps of [2, 60]) {
        await check(`move by drag (${steps} steps): past the threshold, a marker, one move to the gap released in`, async () => {
          const [a, b, c, d] = await ids(0);
          const from = await grip(a);
          const to = await plate(c).boundingBox();
          const before = (await calls()).length;
          await page.mouse.move(from.x, from.y);
          await page.mouse.down();
          await page.mouse.move(from.x + 3, from.y);
          assert.equal(await page.locator('.unit-drop').count(), 0, 'under the threshold: no drag');
          // 40 % into the third plate: before its middle, so the gap before it
          await page.mouse.move(to.x + to.width * 0.4, to.y + to.height / 2, { steps });
          assert.equal(await page.locator('.unit-drop').count(), 1, 'the drop marker shows');
          assert.ok(await plate(a).evaluate((e) => e.classList.contains('unit--dragging')), 'the plate follows the pointer');
          if (SHOTS && steps === 60) await shot('drag');
          await page.mouse.up();
          await settle();
          assert.deepEqual((await calls()).slice(before), [['move', a, 1]], 'one move, to before the third plate');
          assert.deepEqual(await ids(0), [b, a, c, d]);
          assert.deepEqual(await domIds('a'), [b, a, c, d]);
          assert.equal(await page.locator('.unit-drop').count(), 0, 'the marker goes');
          await menu(a, 'Move left');
          assert.deepEqual(await ids(0), [a, b, c, d]);
        });
      }
      await check('move by drag: a press released outside before it was a drag leaves no press behind', async () => {
        const order = await ids(0);
        const from = await grip(order[0]);
        const before = (await calls()).length;
        await page.mouse.move(from.x, from.y);
        await page.mouse.down();
        await page.mouse.move(from.x, from.y + 300);
        await page.mouse.up();
        await settle();
        // the button is up: crossing the plates again is no drag
        const far = await plate(order[3]).boundingBox();
        await page.mouse.move(from.x, from.y);
        await page.mouse.move(far.x + far.width * 0.8, far.y + far.height / 2, { steps: 10 });
        assert.equal(await page.locator('.unit-drop, .unit--dragging').count(), 0, 'no drag without a button');
        await page.mouse.move(from.x, from.y + 300);
        await settle();
        assert.deepEqual((await calls()).slice(before), [], 'no call');
        assert.deepEqual(await ids(0), order);
      });
      await check('move by drag: Escape cancels, lets the pointer go, sends nothing, eats no keyboard press', async () => {
        const order = await ids(0);
        const from = await grip(order[0]);
        const to = await plate(order[3]).boundingBox();
        const before = (await calls()).length;
        await page.mouse.move(from.x, from.y);
        await page.mouse.down();
        await page.mouse.move(to.x + to.width * 0.8, to.y + to.height / 2, { steps: 8 });
        await page.keyboard.press('Escape');
        assert.equal(await page.locator('.unit-drop').count(), 0, 'Escape drops the marker');
        assert.equal(await plate(order[0]).evaluate((e) => e.hasPointerCapture(1)), false, 'the pointer is let go');
        // released away from the plates: no click of its own to eat
        await page.mouse.move(to.x, to.y + 300);
        await page.mouse.up();
        await settle();
        assert.deepEqual((await calls()).slice(before), [], 'no call');
        assert.deepEqual(await ids(0), order);
        // the next keyboard press on the plate is its own
        await plate(order[0]).locator('.unit__name').focus();
        await page.keyboard.press('Enter');
        await page.getByRole('dialog', { name: 'ECHO, slot A' }).waitFor({ timeout: 1500 });
        await page.keyboard.press('Escape');
        await settle();
        await plate(order[0]).locator('.plate__menu').click();
        assert.ok(await page.getByRole('menuitem', { name: 'Remove', exact: true }).isVisible(), "the plate's next press opens its menu");
        await page.keyboard.press('Escape');
      });
      await check('move by drag: a lost pointer capture ends the drag, nothing sent', async () => {
        const order = await ids(0);
        const from = await grip(order[0]);
        const to = await plate(order[2]).boundingBox();
        const before = (await calls()).length;
        await page.mouse.move(from.x, from.y);
        await page.mouse.down();
        await page.mouse.move(to.x + to.width * 0.8, to.y + to.height / 2, { steps: 8 });
        assert.equal(await page.locator('.unit-drop').count(), 1, 'a drag in flight');
        await plate(order[0]).evaluate((e) => e.releasePointerCapture(1));
        await settle();
        assert.equal(await page.locator('.unit-drop, .unit--dragging, .unit-line--drag').count(), 0, 'the capture lost: the drag is gone');
        await page.mouse.up();
        await settle();
        assert.deepEqual((await calls()).slice(before), [], 'no call');
        assert.deepEqual(await ids(0), order);
      });
      await check('move by drag: a plate removed mid-drag leaves no drag behind', async () => {
        await add('a', 'REVERB');
        const order = await ids(0);
        const gone = order.at(-1);
        const from = await grip(gone);
        const to = await plate(order[1]).boundingBox();
        await page.mouse.move(from.x, from.y);
        await page.mouse.down();
        await page.mouse.move(to.x + 4, to.y + to.height / 2, { steps: 8 });
        assert.equal(await page.locator('.unit-line--drag').count(), 1, 'a drag in flight');
        await page.evaluate((id) => window.__lf.native.chain.host.remove(id), gone);
        await page.waitForTimeout(200);
        assert.equal(await plate(gone).count(), 0, 'the plate went');
        assert.equal(await page.locator('.unit-line--drag, .unit-drop').count(), 0, 'no drag left on the line');
        const before = (await calls()).length;
        await page.mouse.up();
        await settle();
        assert.deepEqual((await calls()).slice(before), [], 'no call');
      });
      await check('move by drag: Escape held (repeating) through a drag, released on the name, opens nothing', async () => {
        const order = await ids(0);
        const from = await grip(order[0]);
        const to = await plate(order[3]).boundingBox();
        const before = (await calls()).length;
        await page.mouse.move(from.x, from.y);
        await page.mouse.down();
        await page.mouse.move(to.x + to.width * 0.8, to.y + to.height / 2, { steps: 8 });
        // a held key: its press, then the keyboard's repeats
        for (let k = 0; k < 3; k++) await page.keyboard.down('Escape');
        assert.equal(await page.locator('.unit-drop, .unit--dragging').count(), 0, 'Escape drops the drag');
        // back over the plate's name, where a click of its own opens its Parameters
        await page.mouse.move(from.x, from.y, { steps: 4 });
        await page.mouse.up();
        await page.keyboard.up('Escape');
        await settle();
        assert.equal(await page.locator('.infx-pop, .uface').count(), 0, 'the cancelled press’s release opened nothing');
        assert.deepEqual((await calls()).slice(before), [], 'no call');
        assert.deepEqual(await ids(0), order);
      });
      await check('move by drag: a plate parked mid-drag ends its drag at once, its pointer let go, nothing sent', async () => {
        const order = await ids(0);
        const from = await grip(order[0]);
        const to = await plate(order[2]).boundingBox();
        const before = (await calls()).length;
        await page.mouse.move(from.x, from.y);
        await page.mouse.down();
        await page.mouse.move(to.x + to.width * 0.8, to.y + to.height / 2, { steps: 8 });
        assert.equal(await page.locator('.unit-drop').count(), 1, 'a drag in flight');
        await page.evaluate((id) => window.__lf.native.chain.park(id, 'probe'), order[0]);
        await settle();
        try {
          assert.equal(await page.locator('.unit-drop, .unit--dragging, .unit-line--drag').count(), 0, 'parked: the drag is gone at once');
          assert.equal(await plate(order[0]).evaluate((e) => e.hasPointerCapture(1)), false, 'the pointer is let go');
          await page.mouse.move(to.x + 2, to.y + to.height / 2, { steps: 4 });
          assert.equal(await page.locator('.unit-drop, .unit--dragging').count(), 0, 'moving on draws no drag');
          await page.mouse.up();
          await settle();
          assert.deepEqual((await calls()).slice(before), [], 'no call');
        } finally {
          await page.mouse.up();
          await page.evaluate((id) => window.__lf.native.chain.reseat(id), order[0]);
          await settle();
        }
      });
      await check('a move queued behind a held edit says so on its plate at once; it lands when the take ends', async () => {
        const order = await ids(0);
        await page.evaluate(() => (window.__lf.native.chain.capture = true));
        try {
          await add('a', 'Fake Lookahead');
          const look = (await ids(0)).at(-1);
          assert.equal(await plate(look).getAttribute('data-state'), 'waiting', 'the latent plugin waits for the take');
          await menu(order[0], 'Move right');
          assert.equal(await plate(order[0]).locator('.unit__status').textContent({ timeout: 1000 }), 'moves when the take ends');
          assert.match(await label(order[0]), /moves when the take ends/);
        } finally {
          await page.evaluate(() => (window.__lf.native.chain.capture = false));
        }
        await settle();
        const now = await ids(0);
        assert.deepEqual(now.slice(0, 2), [order[1], order[0]], 'the move landed');
        assert.equal(await plate(order[0]).locator('.unit__status').count(), 0, 'its plate says nothing more');
        await menu(now.at(-1), 'Remove');
        await menu(order[0], 'Move left');
        assert.deepEqual(await ids(0), order);
      });

      // ── the OTT face ─────────────────────────────────────────────────────────────────────────────────
      await check('the OTT face: a press on the name opens it under the row', async () => {
        const ott = await unitOf('ott');
        await plate(ott).locator('.unit__name').click();
        const face = page.getByRole('dialog', { name: 'OTT, slot A' });
        await face.waitFor({ timeout: 2000 });
        const fb = await face.boundingBox();
        const pb = await plate(ott).boundingBox();
        assert.ok(fb.y > pb.y + pb.height, 'it hangs under the plate');
        assert.equal(await face.getByRole('slider').count(), 4, 'DEPTH, TIME, UP, DOWN');
      });
      await check('the OTT face: DEPTH by the keyboard and by a drag sends SetUnitParam, shows the feed’s value', async () => {
        const ott = await unitOf('ott');
        const depth = page.getByRole('slider', { name: 'OTT depth' });
        await depth.focus();
        await page.keyboard.press('ArrowUp');
        await settle();
        assert.ok((await sent()).some((c) => c.SetUnitParam && c.SetUnitParam[0] === ott && c.SetUnitParam[1] === 'ottDepth' && Math.abs(c.SetUnitParam[2] - 0.51) < 1e-9), 'SetUnitParam ottDepth 0.51');
        assert.equal((await chains())[0].units.find((u) => u.id === ott).params.ottDepth, 0.51, 'the fake took it');
        assert.equal(await depth.getAttribute('aria-valuenow'), '51');
        const kb = await depth.boundingBox();
        await page.mouse.move(kb.x + kb.width / 2, kb.y + kb.height / 2);
        await page.mouse.down();
        await page.mouse.move(kb.x + kb.width / 2, kb.y + kb.height / 2 - 44, { steps: 4 });
        await page.mouse.up();
        await settle();
        const took = (await chains())[0].units.find((u) => u.id === ott).params.ottDepth;
        assert.ok(took > 0.66 && took < 0.76, `a 44 px drag up lifts DEPTH by about 0.2 (took ${took})`);
        assert.equal(await depth.getAttribute('aria-valuenow'), String(Math.round(took * 100)));
        assert.match(await page.locator('.ott .uface__ctl--hero .uface__val').textContent(), new RegExp(`^${Math.round(took * 100)}`), 'the number under it');
      });
      await check('the OTT face: its glass (read-outs, ladders, history, level meters) and the plate’s miniature follow unitMeters; a complete frame without it clears them', async () => {
        const ott = await unitOf('ott');
        await page.evaluate(() => (window.__lf.native.chain.meterTimer = false));
        await page.waitForTimeout(100);
        const band = (gain) => ({ gain, gainMin: gain, gainMax: gain, level: -20, levelPeak: -18 });
        // a second of the same reading fills the right of each band's history
        for (let i = 0; i < 60; i++) await emit({ unitMeters: [{ unit: ott, out: [0.5, 0.5], bands: [band(18), band(-12), band(0)] }] });
        await page.waitForTimeout(150);
        const read = await page.$$eval('.ott__gv', (els) => els.map((e) => `${e.firstChild.textContent}|${e.dataset.dir}`));
        assert.deepEqual(read, ['+18.0|up', '−12.0|dn', '0.0|']);
        const pixels = () =>
          page.evaluate(() => {
            const cv = document.querySelector('.ott__canvas');
            const d = cv.width / cv.clientWidth;
            const at = (x, y) => [...cv.getContext('2d').getImageData(Math.round(x * d), Math.round(y * d), 1, 1).data];
            // the brightest of a few columns (the history draws 2 px columns on a 3 px pitch)
            const near = (x, y) => [0, 1, 2, 3].map((k) => at(x + k, y)).reduce((a, b) => (b[0] + b[1] > a[0] + a[1] ? b : a));
            // the geometry ott-loop.ts draws (ottGeometry)
            const W = cv.clientWidth;
            const Y0 = cv.clientHeight < 145 ? 64 : 88;
            const PX = (cv.clientHeight < 145 ? 37.2 : 55.2) / 36;
            const X0 = 34;
            const BW = (W - 6 - X0) / 3;
            const LAD = Math.min(46, Math.max(24, Math.round(BW * 0.25)));
            const bx = (i) => X0 + BW * i;
            const mx = (i) => Math.round(bx(i + 1)) - 8 - 5;
            const lx = (i) => mx(i) - 6 - LAD;
            // the NOW ladder: 3 dB a cell, the glass ±36 dB (ott-loop.ts OTT_SPAN)
            const pitch = 3 * PX;
            const cellH = Math.max(1.8, pitch - 1.5);
            const yu2 = Y0 - 2 * pitch + 0.75 + cellH / 2;
            const yd2 = Y0 + 1 * pitch + 1.5 + cellH / 2;
            return {
              up: at(lx(0) + LAD / 2, yu2),
              dn: at(lx(1) + LAD / 2, yd2),
              still: at(lx(2) + LAD / 2, yu2),
              hist0: near(lx(0) - 14, Y0 - 9 * PX),
              hist1: near(lx(1) - 14, Y0 + 9 * PX),
              meterLo: at(mx(0) + 2.5, Y0 + 36 * PX - 6),
              meterHi: at(mx(0) + 2.5, Y0 - 36 * PX + 4),
            };
          });
        const px = await pixels();
        assert.ok(px.up[0] > 230 && px.up[1] > 220 && px.up[2] > 200, `band 0's ladder lifts warm white: ${px.up}`);
        assert.ok(px.dn[0] > 230 && px.dn[1] > 150 && px.dn[1] < 200 && px.dn[2] < 90, `band 1's ladder cuts amber: ${px.dn}`);
        assert.ok(px.still[0] < 40, `band 2 at 0 dB lights no cell: ${px.still}`);
        assert.ok(px.hist0[0] > 120 && px.hist0[3] > 0, `band 0's history lit above the line: ${px.hist0}`);
        assert.ok(px.hist1[0] > 120 && px.hist1[2] < px.hist1[0] * 0.7, `band 1's history amber under the line: ${px.hist1}`);
        assert.ok(px.meterLo[0] > 60, `band 0's level meter lit at its foot: ${px.meterLo}`);
        assert.ok(px.meterHi[0] < 40, `and unlit near 0 dBFS: ${px.meterHi}`);
        const mini = await plate(ott).locator('.unit-mini--ott').evaluate((e) => {
          const h = (i, pseudo) => parseFloat(getComputedStyle(e.children[i], pseudo).height);
          const r = e.getBoundingClientRect();
          return { g: [0, 1, 2].map((b) => e.style.getPropertyValue(`--g${b}`)), up0: h(0, '::before'), dn1: h(1, '::after'), up2: h(2, '::before'), seen: r.width > 0 && r.height > 0 };
        });
        assert.deepEqual(mini.g, ['18', '-12', '0'], "the plate's miniature reads the bands");
        assert.ok(mini.seen && mini.up0 > 3 && mini.dn1 > 2 && mini.up2 === 0, `and draws them: ${JSON.stringify(mini)}`);
        await emit({ unitMeters: [{ unit: ott, out: [0.5, 0.5], bands: [band(-2), band(3), band(1)] }] });
        await page.waitForTimeout(150);
        assert.deepEqual(await page.$$eval('.ott__gv', (els) => els.map((e) => e.firstChild.textContent)), ['−2.0', '+3.0', '+1.0'], 'the next frame');
        // a complete frame that omits the OTT (it no longer sounds): no frozen reading
        await emit({ unitMeters: [] });
        await page.waitForTimeout(150);
        assert.deepEqual(await page.$$eval('.ott__gv', (els) => els.map((e) => e.firstChild.textContent)), ['0.0', '0.0', '0.0'], 'the read-outs clear');
        assert.deepEqual(await plate(ott).locator('.unit-mini--ott').evaluate((e) => [0, 1, 2].map((b) => e.style.getPropertyValue(`--g${b}`))), ['0', '0', '0'], 'the miniature clears');
        const cleared = await pixels();
        assert.ok(cleared.hist0[3] === 0 || cleared.hist0[0] < 40, `the history goes dark: ${cleared.hist0}`);
      });
      await check('the OTT face: Escape closes it, focus back on the name', async () => {
        const ott = await unitOf('ott');
        await page.keyboard.press('Escape');
        await settle();
        assert.equal(await page.getByRole('dialog', { name: 'OTT, slot A' }).count(), 0);
        assert.equal(await active(), `unit__name slot-pop__trigger@${ott}`);
      });
      await check('the row’s popovers hang from their plate: the name’s Parameters and the + menu', async () => {
        // every built-in effect opens its own face now: a plugin's plate keeps the Parameters popover
        await add('a', 'Fake Amp');
        const amp = (await ids(0)).at(-1);
        await plate(amp).locator('.unit__name').click();
        const panel = page.getByRole('dialog', { name: 'Fake Amp parameters' });
        await panel.waitFor();
        const pb = await plate(amp).boundingBox();
        const fb = await panel.boundingBox();
        assert.ok(fb.y >= pb.y + pb.height && fb.y <= pb.y + pb.height + 14, `under the plugin's plate: panel top ${fb.y}, plate bottom ${pb.y + pb.height}`);
        assert.ok(fb.x >= pb.x - 20 && fb.x <= pb.x + pb.width, `beside it: panel left ${fb.x}, plate ${pb.x}..${pb.x + pb.width}`);
        await page.keyboard.press('Escape');
        await settle();
        assert.equal(await active(), `unit__name slot-pop__trigger@${amp}`, 'focus back on the name');
        await page.evaluate((id) => window.__lf.native.chain.host.remove(id), amp);
        await page.waitForTimeout(200);
        const plus = page.locator('.slot--a .unit-add');
        await plus.click();
        const menuBox = await page.getByRole('menu', { name: 'Add to slot A' }).boundingBox();
        const ab = await plus.boundingBox();
        assert.ok(menuBox.y >= ab.y + ab.height && menuBox.y <= ab.y + ab.height + 14, `under the +: menu top ${menuBox.y}, + bottom ${ab.y + ab.height}`);
        await page.keyboard.press('Escape');
        await settle();
      });
      await check('remove by the menu: the plate goes, focus to a surviving plate', async () => {
        const ring = await unitOf('ring');
        await plate(ring).locator('.plate__menu').focus();
        await page.keyboard.press('Enter');
        await page.keyboard.press('End');
        assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Remove');
        await page.keyboard.press('Enter');
        await page.waitForTimeout(200);
        assert.ok(!(await ids(0)).includes(ring), 'gone from the chain');
        assert.equal(await plate(ring).count(), 0, 'gone from the DOM');
        assert.ok((await calls()).some((x) => x[0] === 'remove' && x[1] === ring));
        assert.match(await active(), /^plate__menu slot-pop__trigger@\d+$/, `focus on a surviving plate's menu (${await active()})`);
        assert.match(await said(0), /RING MOD removed/);
      });

      // ── states, eligibility, the editor window ──────────────────────────────────────────────────────
      await check('loading: the plate says so, offers no Parameters or editor; then seated', async () => {
        await page.evaluate(() => {
          window.__lf.native.chain.holdLoading = new Promise((r) => (window.__release = r));
        });
        await add('a', 'Fake Amp');
        const amp = (await ids(0)).at(-1);
        // a red check here never leaves the seam holding every later add
        const release = () =>
          page.evaluate(() => {
            window.__lf.native.chain.holdLoading = null;
            window.__release?.();
          });
        try {
          assert.equal(await plate(amp).getAttribute('data-state'), 'loading');
          assert.equal(await plate(amp).locator('.unit__status').textContent(), 'loading…');
          assert.match(await label(amp), /loading/);
          assert.ok(await plate(amp).locator('.plate__lamp').evaluate((e) => e.classList.contains('is-busy') && e.disabled));
          assert.equal(await plate(amp).locator('.unit__name').isDisabled(), true, 'its name opens nothing yet');
          await plate(amp).locator('.plate__menu').click();
          assert.equal(await page.getByRole('menuitemcheckbox', { name: 'Parameters', exact: true }).isDisabled(), true, 'Parameters waits for the seat');
          assert.equal(await page.getByRole('menuitemcheckbox', { name: 'Editor', exact: true }).isDisabled(), true, 'so does the editor');
          await page.keyboard.press('Escape');
        } finally {
          await release();
        }
        await page.waitForTimeout(200);
        assert.equal(await plate(amp).getAttribute('data-state'), 'seated');
        assert.equal(await plate(amp).locator('.plate__fmt').textContent(), 'VST3', "a plugin's mark is its format");
        assert.ok(!(await calls()).some((x) => x[0] === 'listParams' && x[1] === amp), 'no listParams before the seat');
        assert.match(await said(0), /Fake Amp ready/);
      });
      await check('the editor window: its own close clears the plate’s editor press', async () => {
        const amp = await unitOf('plugin');
        const ed = plate(amp).locator('.plate__ed');
        assert.equal(await ed.getAttribute('aria-pressed'), 'true', "open: the chain's first plugin opened it");
        await page.evaluate((id) => window.__lf.native.chain.closeWindow(id), amp);
        await settle();
        assert.equal(await ed.getAttribute('aria-pressed'), 'false', 'closed by the window');
      });
      await check('a held edit: a latency plugin waits for the take; its Parameters wait; applied once it ends', async () => {
        await page.evaluate(() => (window.__lf.native.chain.capture = true));
        // a red check here never leaves the take holding every later edit
        const end = async () => {
          await page.evaluate(() => (window.__lf.native.chain.capture = false));
          await emit({ events: [{ Lane: { frame: 0, lane: 0, info: lane('Empty') } }] });
        };
        let la;
        try {
          await add('a', 'Fake Lookahead');
          la = (await ids(0)).at(-1);
          assert.equal((await chains())[0].held, true, 'the chain is held');
          assert.equal(await plate(la).getAttribute('data-state'), 'waiting');
          assert.equal(await plate(la).locator('.unit__status').textContent(), 'waits for the take');
          assert.match(await label(la), /waits for the take/);
          assert.match(await said(0), /Fake Lookahead waits for the take/);
          assert.equal(await plate(la).locator('.unit__name').isDisabled(), true, 'no Parameters while it waits');
        } finally {
          await end();
        }
        await page.waitForTimeout(250);
        assert.equal(await plate(la).getAttribute('data-state'), 'seated', 'applied when the take ends');
        assert.ok(!(await calls()).some((x) => x[0] === 'listParams' && x[1] === la), 'no listParams went out for a unit not seated');
      });
      await check('a held removal: the plate says it goes when the take ends, said; then it goes', async () => {
        const la = (await chains())[0].units.find((u) => u.name === 'Fake Lookahead').id;
        await page.evaluate(() => (window.__lf.native.chain.capture = true));
        const end = async () => {
          await page.evaluate(() => (window.__lf.native.chain.capture = false));
          await emit({ events: [{ Lane: { frame: 0, lane: 0, info: lane('Empty') } }] });
        };
        try {
          await menu(la, 'Remove');
          assert.equal(await plate(la).getAttribute('data-state'), 'leaving');
          assert.equal(await plate(la).locator('.unit__status').textContent(), 'removed when the take ends');
          assert.match(await label(la), /removed when the take ends/);
          assert.match(await said(0), /Fake Lookahead removed when the take ends/);
        } finally {
          await end();
        }
        await page.waitForTimeout(250);
        assert.equal(await plate(la).count(), 0, 'gone once the take ended');
        assert.match(await said(0), /Fake Lookahead removed/);
      });
      await check('parked: apart from a failed add, said; an open face closes, focus to the plate’s menu; reseated, said', async () => {
        const ott = await unitOf('ott');
        await plate(ott).locator('.unit__name').click();
        await page.getByRole('dialog', { name: 'OTT, slot A' }).waitFor();
        const sets = (await sent()).filter((c) => c.SetUnitParam).length;
        await page.evaluate((id) => window.__lf.native.chain.park(id, 'the restart failed'), ott);
        await settle();
        assert.equal(await page.getByRole('dialog', { name: 'OTT, slot A' }).count(), 0, 'the face closed');
        assert.equal(await active(), `plate__menu slot-pop__trigger@${ott}`, "focus on the plate's menu");
        assert.equal(await plate(ott).getAttribute('data-state'), 'failed');
        assert.ok(await plate(ott).evaluate((e) => e.classList.contains('unit--parked')), 'drawn parked');
        assert.equal(await plate(ott).locator('.unit__status').textContent(), 'parked: the restart failed');
        assert.match(await label(ott), /parked: the restart failed/);
        assert.match(await said(0), /OTT parked: the restart failed/);
        assert.equal(await plate(ott).locator('.unit__name').isDisabled(), true, 'no face while parked');
        assert.equal((await sent()).filter((c) => c.SetUnitParam).length, sets, 'nothing sent to it');
        if (SHOTS) await shot('parked');
        await page.evaluate((id) => window.__lf.native.chain.reseat(id), ott);
        await settle();
        assert.equal(await plate(ott).getAttribute('data-state'), 'seated');
        assert.match(await said(0), /OTT back/);
      });
      await check('a failed add: struck, its reason on the plate, said, and whole in its menu and the chevron’s description', async () => {
        const reason = 'FakeAmp.vst3 crashed on load: the module returned no factory for its class id';
        const next = await page.evaluate((r) => {
          const id = window.__lf.native.chain.mint() + 1;
          window.__lf.native.chain.failures.set(id, r);
          return id;
        }, reason);
        await add('a', 'Fake Amp');
        consumeConsoleErrors('[chain] add refused');
        assert.equal(await plate(next).getAttribute('data-state'), 'failed');
        assert.ok(!(await plate(next).evaluate((e) => e.classList.contains('unit--parked'))), 'not drawn parked');
        assert.equal(await plate(next).locator('.unit__status').textContent(), `failed: ${reason}`);
        assert.match(await label(next), /failed: FakeAmp\.vst3 crashed on load/);
        assert.match(await said(0), /Fake Amp failed: FakeAmp\.vst3 crashed/);
        const lamp = plate(next).locator('.plate__lamp');
        assert.equal(await lamp.isEnabled(), true, 'its lamp tries it again');
        assert.equal(await lamp.getAttribute('aria-label'), 'Try Fake Amp again');
        assert.equal(await lamp.getAttribute('aria-pressed'), null, 'no switch while it has no seat');
        const chevron = plate(next).locator('.plate__menu');
        const described = await chevron.evaluate((e) => document.getElementById(e.getAttribute('aria-describedby'))?.textContent);
        assert.equal(described, `failed: ${reason}`, "the chevron's description holds the whole reason");
        if (SHOTS) await shot('failed');
        await chevron.focus();
        await page.keyboard.press('Enter');
        assert.equal(await page.locator('.slot-menu__note').textContent(), `failed: ${reason}`, 'the menu reads it whole');
        assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Try again', 'its first entry');
        await page.keyboard.press('End');
        await page.keyboard.press('Enter');
        await page.waitForTimeout(200);
        assert.equal(await plate(next).count(), 0);
        consumeConsoleErrors('[chain] add refused');
      });
      await check('a failed plate’s lamp: one add of the same unit at its place; failed again it stays, then it seats, still bypassed', async () => {
        const fails = (id, reason) => page.evaluate(([i, r]) => window.__lf.native.chain.failures.set(i, r), [id, reason]);
        const next = (await page.evaluate(() => window.__lf.native.chain.mint())) + 1;
        await fails(next, 'the first load failed');
        await add('a', 'Fake Amp');
        consumeConsoleErrors('[chain] add refused');
        // a unit behind it, so its place is not the end; and as a native restore reports one that was bypassed:
        // with no name, which a unit gets when it activates
        await add('a', 'ECHO');
        const report = await chains();
        const at = report[0].units.findIndex((u) => u.id === next);
        Object.assign(report[0].units[at], { bypass: true, name: '' });
        await emit({ chains: report });
        await settle();
        const order = await ids(0);
        const before = (await calls()).length;
        const lamp = plate(next).locator('.plate__lamp');
        assert.equal(await lamp.getAttribute('aria-label'), 'Try FakeAmp again', "its file's name, the library listing none");
        const retry = ['add', 0, next, { kind: 'plugin', plugin: report[0].units[at].plugin, bypass: true }, at];
        await fails(next, 'the second load failed');
        await lamp.evaluate((e) => {
          e.click();
          e.click();
        });
        await settle();
        consumeConsoleErrors('[chain] retry refused');
        assert.deepEqual((await calls()).slice(before), [retry], 'two quick presses, one add');
        assert.equal(await plate(next).locator('.unit__status').textContent(), 'failed: the second load failed');
        assert.deepEqual(await ids(0), order, 'failed again, at its place');
        await lamp.focus();
        await page.keyboard.press('Enter');
        await settle();
        assert.deepEqual((await calls()).slice(before), [retry, retry]);
        assert.equal(await plate(next).getAttribute('data-state'), 'seated');
        assert.deepEqual(await ids(0), order, 'seated at its place');
        assert.equal(await lamp.getAttribute('aria-pressed'), 'false', 'back bypassed');
        assert.equal(await active(), `plate__menu slot-pop__trigger@${next}`, "the focus on the plate's menu");
        await menu(order[at + 1], 'Remove');
        await menu(next, 'Remove');
      });
      await check('known refusals: a ninth unit is the slot’s tag, no add call', async () => {
        while ((await ids(0)).length < 8) await add('a', 'ECHO');
        const before = (await calls()).filter((x) => x[0] === 'add').length;
        await add('a', 'REVERB');
        assert.equal((await ids(0)).length, 8);
        assert.equal(await tag('a'), 'chain full: 8 units');
        assert.equal((await calls()).filter((x) => x[0] === 'add').length, before, 'nothing sent');
      });
      await check('LIVE follows the applied head: a synth still loading leaves it; seated, it goes', async () => {
        await show('b');
        const liveB = page.locator('.slot--b .slot__live');
        assert.equal(await liveB.count(), 1, 'an empty chain takes its input');
        await page.evaluate(() => {
          window.__lf.native.chain.holdLoading = new Promise((r) => (window.__release = r));
        });
        try {
          await add('b', 'Bass');
          assert.equal((await chains())[1].units[0].state, 'loading');
          assert.equal(await liveB.count(), 1, 'LIVE stays while the synth loads');
        } finally {
          await page.evaluate(() => {
            window.__lf.native.chain.holdLoading = null;
            window.__release?.();
          });
        }
        await page.waitForTimeout(200);
        assert.equal(await liveB.count(), 0, 'the seated synth heads the chain: no LIVE');
      });
      await check('known refusals: a source or an effect moved against the source is the slot’s tag, no move call', async () => {
        await add('b', 'OTT');
        const [synth, ott] = await ids(1);
        assert.equal((await chains())[1].units[0].source, true, 'the synth heads B');
        assert.equal(await plate(synth).locator('.plate__name').textContent(), 'Bass', "a synth's plate reads its instrument");
        const moves = async () => (await calls()).filter((x) => x[0] === 'move').length;
        const before = await moves();
        await menu(ott, 'Move left');
        assert.equal(await tag('b'), 'the source heads the chain');
        await menu(synth, 'Move right');
        assert.equal(await tag('b'), 'a source heads its chain');
        // a drag of the OTT ahead of the synth: no marker there, and its drop is refused in the row
        const from = await grip(ott);
        const to = await plate(synth).boundingBox();
        await page.mouse.move(from.x, from.y);
        await page.mouse.down();
        await page.mouse.move(to.x + 4, to.y + to.height / 2, { steps: 8 });
        assert.equal(await page.locator('.unit-drop').count(), 0, 'no marker where the chain refuses');
        await page.mouse.up();
        await settle();
        assert.equal(await tag('b'), 'the source heads the chain');
        assert.deepEqual(await ids(1), [synth, ott], 'nothing moved');
        assert.equal(await moves(), before, 'no move call');
      });
      await check('a held source removal: an effect dragged to the front is sent, no refusal, and lands when the take ends', async () => {
        await add('b', 'ECHO');
        const [synth, ott, echo] = await ids(1);
        const moves = async () => (await calls()).filter((x) => x[0] === 'move');
        const before = (await moves()).length;
        await page.evaluate(() => (window.__lf.native.chain.capture = true));
        try {
          await menu(synth, 'Remove');
          assert.equal((await chains())[1].units[0].held, true, 'the source’s removal waits for the take');
          const from = await grip(echo);
          const to = await plate(synth).boundingBox();
          await page.mouse.move(from.x, from.y);
          await page.mouse.down();
          await page.mouse.move(to.x + 4, to.y + to.height / 2, { steps: 8 });
          assert.equal(await page.locator('.unit-drop').count(), 1, 'a marker at the front');
          await page.mouse.up();
          await settle();
          assert.equal(await tag('b'), null, 'no refusal');
          assert.deepEqual((await moves()).slice(before), [['move', echo, 0]], 'one move, to the front');
        } finally {
          await page.mouse.up();
          await page.evaluate(() => (window.__lf.native.chain.capture = false));
        }
        await settle();
        assert.deepEqual(await ids(1), [echo, ott], 'the source gone, the ECHO heads');
        // B as it was: a synth heading the OTT
        await menu(echo, 'Remove');
        await add('b', 'Bass');
        assert.equal((await ids(1)).length, 2);
      });
      await check('a reloading source keeps LIVE away and counts as the source a replacement on a full chain takes', async () => {
        const liveB = page.locator('.slot--b .slot__live');
        const [synth] = await ids(1);
        await menu(synth, 'Remove');
        await add('b', 'Fake Synth');
        const [src] = await ids(1);
        assert.equal((await chains())[1].units[0].source, true, 'the plugin instrument heads B');
        assert.equal(await liveB.count(), 0, 'a source chain: no LIVE');
        // B full: eight units, its head the plugin instrument (a call queues behind a held reload: fill first)
        const fills = [];
        try {
          for (let k = 0; k < 8 && (await ids(1)).length < 8; k++) {
            await add('b', 'ECHO');
            fills.push((await ids(1)).at(-1));
          }
          assert.equal((await ids(1)).length, 8);
          await page.evaluate(() => {
            window.__lf.native.chain.holdLoading = new Promise((r) => (window.__release = r));
          });
          try {
            // a reload of the seated instrument (its tone imported for it), held in loading
            await page.evaluate(async (unit) => {
              const plugin = { format: 'clap', path: 'C:\\Fake\\FakeSynth.clap', id: 'fake.synth' };
              const out = [0x42, 0x4c, 0x54, 0x4e, 1, 0];
              const put = (b) => out.push(b.length & 0xff, (b.length >> 8) & 0xff, (b.length >> 16) & 0xff, b.length >>> 24, ...b);
              for (const f of [plugin.format, plugin.path, plugin.id, 'Probe']) put([...new TextEncoder().encode(f)]);
              put([1, 2]);
              let h = 0xcbf29ce484222325n;
              for (const b of out) h = BigInt.asUintN(64, (h ^ BigInt(b)) * 0x100000001b3n);
              for (let k = 0n; k < 8n; k++) out.push(Number((h >> (8n * k)) & 0xffn));
              const chain = window.__lf.platform.chain;
              const { token } = await chain.importTone(1, new Uint8Array(out), plugin, unit);
              window.__reload = chain.reload(unit, plugin, Number.MAX_SAFE_INTEGER, token);
            }, src);
            await page.waitForFunction((id) => window.__lf.native.chain.chains()[1].units.find((u) => u.id === id)?.state === 'loading', src);
            await settle();
            assert.equal(await liveB.count(), 0, 'LIVE stays away while the old instance plays on');
            const adds = async () => (await calls()).filter((x) => x[0] === 'add').length;
            const before = await adds();
            await add('b', 'Bass');
            assert.equal(await tag('b'), null, 'no refusal in the row');
            assert.equal(await adds(), before + 1, 'the replacement goes to the host');
          } finally {
            await page.evaluate(() => {
              window.__lf.native.chain.holdLoading = null;
              window.__release?.();
            });
          }
          await page.waitForTimeout(250);
          const after = await chains();
          assert.equal(after[1].units.length, 8, 'the synth replaced the instrument: still eight');
          assert.equal(after[1].units[0].kind, 'synth');
        } finally {
          // B as it was, a red step included: its source heading the OTT
          await page.waitForTimeout(250);
          for (const id of fills) await menu(id, 'Remove');
          await page.waitForTimeout(200);
        }
        assert.equal((await ids(1)).length, 2, 'B as it was: a synth heading the OTT');
      });
      await check('notes to the slot, its level as SetSlotGain, never SetInstrumentGain; a reset sends no level', async () => {
        await page.evaluate(() => window.__lf.setActiveSlot(1));
        await settle();
        const targets = await page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.inputSent)).filter((e) => e.selectTarget));
        assert.deepEqual(targets.at(-1).selectTarget, { slot: 1, target: { Slot: 1 } }, 'B is active: its notes to slot B');
        await page.evaluate(() => window.__lf.setActiveSlot(0));
        await show('a');
        const before = (await sent()).length;
        await page.locator('.slot--a .slot__vol input').focus();
        await page.keyboard.press('ArrowDown');
        await settle();
        const gains = (await sent()).slice(before).filter((c) => c.SetSlotGain);
        assert.ok(gains.length > 0 && gains.at(-1).SetSlotGain[0] === 0 && gains.at(-1).SetSlotGain[1] < 1, `SetSlotGain for A: ${JSON.stringify(gains)}`);
        // The engine's settings memory keeps the gesture's SetSlotGain and replays it into a new engine: the
        // page sends no level at a reset (`instrument.ts`'s fader ranking reads the reset frame's instead).
        const atReset = (await sent()).length;
        await emit({ reset: true, settings: [], events: emptyLanes() });
        await settle();
        assert.ok(!(await sent()).some((c) => c.SetInstrumentGain), 'no SetInstrumentGain');
        const resent = (await sent()).slice(atReset).filter((c) => c.SetSlotGain);
        assert.deepEqual(resent, [], `a reset sends no slot level: ${JSON.stringify(resent)}`);
      });
      await check('a synth choice on a slot a SYNTH heads is a pick on it: from the + menu and beside it; the drum layout follows the pick', async () => {
        const inputSent = () => page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.inputSent)));
        const picks = async (from) => (await inputSent()).slice(from).filter((e) => e.pickSynth).map((e) => e.pickSynth);
        const adds = async () => (await calls()).filter((x) => x[0] === 'add').length;
        const pickOf = async () => (await chains())[1].units[0].params.instrument;
        const keys = () => page.locator('section.zone--keyboard').getAttribute('aria-label');
        await page.evaluate(() => window.__lf.setActiveSlot(0));
        await show('b');
        const [synth] = await ids(1);
        assert.deepEqual([(await chains())[1].units[0].kind, await pickOf()], ['synth', 1], 'B: a Bass SYNTH heads');
        assert.equal(await keys(), 'Keyboard');
        const addsBefore = await adds();
        let from = (await inputSent()).length;
        // the + menu's Drum: a pick on the seated SYNTH, never an add; its slot becomes the MIDI slot
        await add('b', 'Drum');
        assert.deepEqual(await picks(from), [{ slot: 1, unit: synth, instrument: 5 }], 'one pick to the router');
        assert.equal(await adds(), addsBefore, 'no add call');
        assert.equal(await pickOf(), 5, 'the pick reaches the model');
        assert.equal(await plate(synth).locator('.plate__name').textContent(), 'Drum', 'the plate reads the pick');
        assert.equal(await page.evaluate(() => window.__lf.activeSlot()), 1, 'B is the MIDI slot');
        const batches = await page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.batches)));
        const at = batches.findIndex((b) => b.items.some((i) => i.input?.pickSynth));
        assert.equal(batches[at].items.length, 1, `the pick travels alone, so the outbox's answer is its own: ${JSON.stringify(batches[at].items)}`);
        assert.ok(
          batches[at + 1]?.items.some((i) => JSON.stringify(i.input?.selectTarget) === JSON.stringify({ slot: 1, target: { Slot: 1 } })),
          `the pick, then B as the note target, in the batch after it: ${JSON.stringify(batches.slice(at, at + 2))}`,
        );
        assert.equal(await keys(), 'Drums', 'the drum layout follows the Drum pick');
        assert.equal(await page.locator('.kb--drum').count(), 1, 'the keyboard draws pads');
        // the same pick again sends none
        from = (await inputSent()).length;
        await add('b', 'Drum');
        await page.evaluate(() => window.__lf.selectSynth(1, 'drum'));
        await settle();
        assert.deepEqual(await picks(from), [], 'the same pick again: no pick sent');
        assert.equal(await adds(), addsBefore, 'and no add');
        // the same choice from outside the menu: a pick too
        from = (await inputSent()).length;
        await page.evaluate(() => window.__lf.selectSynth(1, 'lead'));
        await settle();
        assert.deepEqual(await picks(from), [{ slot: 1, unit: synth, instrument: 0 }], 'selectSynth picks on the SYNTH');
        assert.equal(await pickOf(), 0);
        assert.equal(await keys(), 'Keyboard', 'the piano layout back with Lead');
        // a pick that undoes one still on its way is sent (judged against the pick in flight, not the feed)
        from = (await inputSent()).length;
        await page.evaluate(() => (window.__lf.native.holdApply = true));
        try {
          await page.evaluate(() => window.__lf.selectSynth(1, 'bass'));
          await settle();
          await page.evaluate(() => window.__lf.selectSynth(1, 'lead'));
          await settle();
          assert.equal(await pickOf(), 0, 'nothing applied yet');
        } finally {
          await page.evaluate(() => (window.__lf.native.holdApply = false));
        }
        await settle();
        assert.deepEqual((await picks(from)).map((p) => p.instrument), [1, 0], 'Bass, then Lead again, both sent');
        assert.equal(await pickOf(), 0, 'Lead in the end');
        await page.evaluate(() => window.__lf.setActiveSlot(0));
        await show('a');
      });
      // The picks on their way, judged against the feed as it shows each applied in turn; the outbox's
      // answer for the pick alone; the keyboard's holds across a pick. B's SYNTH reads Lead (0) here.
      const inputSent = () => page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.inputSent)));
      const pickNumbers = async (from) => (await inputSent()).slice(from).filter((e) => e.pickSynth).map((e) => e.pickSynth.instrument);
      const modelPick = async () => (await chains())[1].units[0].params.instrument;
      /** B's SYNTH's pick as the row has it: the feed's last `chains`. */
      const rowPick = () => page.evaluate(() => window.__lf.chainRow()[1].units[0].params?.instrument ?? 0);
      const choose = async (id) => {
        await page.evaluate((i) => window.__lf.selectSynth(1, i), id);
        await settle();
      };
      const applyNext = async () => {
        assert.ok(await page.evaluate(() => window.__lf.native.applyNextHeld()), 'a held pick to apply');
        await settle();
      };
      /** Each check below starts from Lead applied, whatever a red one before it left. */
      const fromLead = async () => {
        await choose('lead');
        assert.deepEqual([await modelPick(), await rowPick()], [0, 0], 'Lead applied');
      };
      await check('a pick is judged against the picks on their way: an intermediate frame clears none sent after it', async () => {
        await fromLead();
        const from = (await inputSent()).length;
        await page.evaluate(() => (window.__lf.native.holdApply = true));
        try {
          for (const id of ['bass', 'pad', 'bass']) await choose(id);
          assert.deepEqual(await pickNumbers(from), [1, 2, 1], 'Bass, Pad, Bass sent');
          await applyNext();
          assert.equal(await rowPick(), 1, 'the feed shows the first Bass');
          await applyNext();
          assert.equal(await rowPick(), 2, 'then Pad');
          // the second Bass is still on its way: Pad chosen now is sent
          await choose('pad');
          assert.deepEqual(await pickNumbers(from), [1, 2, 1, 2], 'Pad sent again behind the Bass on its way');
          await choose('pad');
          assert.deepEqual(await pickNumbers(from), [1, 2, 1, 2], 'the same Pad again: none sent');
        } finally {
          await page.evaluate(() => (window.__lf.native.holdApply = false));
        }
        await settle();
        assert.deepEqual([await modelPick(), await rowPick()], [2, 2], 'Pad in the end');
        // the feed caught up: a choice is judged against it again
        await choose('pad');
        await choose('lead');
        assert.deepEqual(await pickNumbers(from), [1, 2, 1, 2, 0], 'Pad shown: none sent; Lead sent');
        assert.equal(await rowPick(), 0, 'Lead applied again');
      });
      await check('a pick goes alone: a press the device-down batch drops beside it does not strike the pick out', async () => {
        await fromLead();
        const from = (await inputSent()).length;
        await page.evaluate(() => {
          window.__lf.native.dropped = 'noDevice';
          window.__lf.native.holdApply = true;
        });
        try {
          // the pick and a looper press in one task: natively a press is dropped with no device, a pick is not
          const took = await page.evaluate(async () => {
            const { sendEngine } = await import('/src/platform/index.ts');
            window.__lf.selectSynth(1, 'pad');
            return sendEngine('Press');
          });
          assert.equal(took, false, 'the press’s batch answered as dropped');
          await settle();
          // Pad is on its way: the Lead the row still shows is a choice to send
          await choose('lead');
          assert.deepEqual(await pickNumbers(from), [2, 0], 'Pad, then Lead, both sent');
        } finally {
          await page.evaluate(() => {
            window.__lf.native.dropped = null;
            window.__lf.native.holdApply = false;
          });
        }
        await settle();
        consumeConsoleErrors('[platform] native MIDI dropped input');
        assert.deepEqual([await modelPick(), await rowPick()], [0, 0], 'Lead in the end, as last chosen');
      });
      await check('a key pressed after a pick the router took, before the feed shows it, still gets its note-off', async () => {
        await fromLead();
        await page.evaluate(() => window.__lf.setActiveSlot(1));
        await settle();
        const notes = async (from) =>
          (await inputSent())
            .slice(from)
            .filter((e) => e.note)
            .map((e) => `${e.note.owner}:${e.note.on ? 'on' : 'off'}`);
        const from = (await inputSent()).length;
        await page.keyboard.down('s'); // held before the pick: the router releases it with the pick
        await page.evaluate(() => (window.__lf.native.holdApply = true));
        try {
          await choose('bass');
          await page.keyboard.down('a'); // pressed after the router took the pick
          await settle();
        } finally {
          await page.evaluate(() => (window.__lf.native.holdApply = false));
        }
        await settle();
        assert.equal(await rowPick(), 1, 'the feed shows Bass');
        await page.keyboard.up('a');
        await page.keyboard.up('s');
        await settle();
        assert.deepEqual(await notes(from), ['key:KeyS:on', 'key:KeyA:on', 'key:KeyA:off'], 'the key pressed after the pick ends its note; the one the pick released sends nothing');
        await choose('lead');
        await page.evaluate(() => window.__lf.setActiveSlot(0));
        await settle();
      });
    } else {
      // the scene for the other sizes: a chain of four in slot A, a synth in B
      for (const name of ['Fake Amp', 'OTT', 'ECHO', 'REVERB']) await add('a', name);
      await show('b');
      await add('b', 'Bass');
      await show('a');
    }

    // ── per size: a chain of four in slot A ─────────────────────────────────────────────────────────
    if (first) {
      // the size scene: four units in A
      await show('a');
      for (const id of await ids(0)) await menu(id, 'Remove');
      await page.waitForTimeout(200);
      for (const name of ['Fake Amp', 'OTT', 'ECHO', 'REVERB']) await add('a', name);
    }
    /** Each unit's controls by its state and the row's fold: its lamp, its name (a unit with parameters),
     * its editor glyph (a plugin, not compact) and its menu; every one reached by the pointer and by Tab. */
    const reachUnits = async (slot, idx) => {
      await show(slot);
      const compact = (await page.locator(`.slot--${slot} .unit-line--compact`).count()) > 0;
      const units = (await chains())[idx].units;
      const want = [];
      for (const u of units) {
        const p = `.slot--${slot} .unit[data-unit="${u.id}"]`;
        const expected = [`${p} .plate__lamp`, `${p} .unit__name`, `${p} .plate__menu`];
        if (u.kind === 'plugin' && !compact) expected.push(`${p} .plate__ed`);
        for (const sel of expected) {
          assert.equal(await page.locator(sel).count(), 1, `${u.name} draws ${sel.split(' ').at(-1)}`);
          want.push(sel);
        }
      }
      want.push(`.slot--${slot} .unit-add`);
      const missed = await unreached(want.join(', '));
      assert.deepEqual(missed, [], `slot ${slot.toUpperCase()} misses by the pointer: ${missed.join(', ')}`);
      // by Tab: from the slot's letter, every control comes up in turn
      await page.locator(`.slot--${slot} .slot__id`).focus();
      const seen = new Set();
      for (let k = 0; k < 60; k++) {
        await page.keyboard.press('Tab');
        const at = await page.evaluate((list) => list.findIndex((s) => document.activeElement === document.querySelector(s)), want);
        if (at >= 0) seen.add(want[at]);
        if (seen.size === want.length) break;
      }
      const unseen = want.filter((s) => !seen.has(s));
      assert.deepEqual(unseen, [], `slot ${slot.toUpperCase()} misses by Tab`);
    };
    await check(`reach at ${W}x${H}: each unit's expected controls and the +, by the pointer and by Tab, in both slots`, async () => {
      await reachUnits('a', 0);
      await reachUnits('b', 1);
    });
    if (first) {
      // a resize folds the slot that holds the focus in a portal (its OTT face, its plate menu): the focus
      // goes to the slot's fold plate, never to the page
      const wide = { width: 3400, height: 1440 };
      const foldWith = async (slot, other, open) => {
        await show(other);
        await page.setViewportSize(wide);
        await settle();
        assert.equal(await page.locator('.slot__fold').count(), 0, `at ${wide.width} both lines show whole`);
        await open();
        await page.setViewportSize({ width: W, height: H });
        await page.waitForTimeout(250);
        assert.equal(await page.locator(`.slot--${slot} .slot__fold`).count(), 1, `slot ${slot.toUpperCase()} folded`);
        const on = await page.evaluate((s) => document.activeElement === document.querySelector(`.slot--${s} .slot__fold`), slot);
        assert.ok(on, `the focus on slot ${slot.toUpperCase()}'s fold plate, not ${await active()}`);
      };
      await check('a fold under an open OTT face leaves the face open, the focus in it; Escape then returns focus to the fold plate', async () => {
        await show('b');
        await page.setViewportSize(wide);
        await settle();
        await plate(await unitOf('ott', 0)).locator('.unit__name').click();
        const face = page.getByRole('dialog', { name: 'OTT, slot A' });
        await face.getByRole('slider').first().focus();
        await page.setViewportSize({ width: W, height: H });
        await page.waitForTimeout(250);
        assert.equal(await page.locator('.slot--a .slot__fold').count(), 1, 'slot A folded');
        assert.equal(await face.count(), 1, 'the face open');
        assert.match(await active(), /uface__knob/, 'the focus still in the face');
        await page.keyboard.press('Escape');
        await settle();
        assert.equal(await face.count(), 0, 'Escape closed the face');
        const onFold = await page.evaluate(() => document.activeElement === document.querySelector('.slot--a .slot__fold'));
        assert.ok(onFold, `focus returned to slot A fold plate, not ${await active()}`);
      });
      await check('a fold with the focus in a plate’s menu hands it to the slot’s fold plate', async () => {
        await foldWith('b', 'a', async () => {
          await plate(await unitOf('ott', 1)).locator('.plate__menu').click();
          await page.getByRole('menuitem', { name: 'Remove', exact: true }).focus();
          assert.match(await active(), /slot-menu__item/, 'the focus in the menu');
        });
      });
      await page.setViewportSize({ width: W, height: H });
      await check('a fold keeps an open editor: shown again, the next press closes the window', async () => {
        await show('a');
        const amp = await unitOf('plugin', 0);
        const item = page.getByRole('menuitemcheckbox', { name: 'Editor', exact: true });
        const press = async () => {
          await plate(amp).locator('.plate__menu').click();
          await item.click();
        };
        if (!(await page.evaluate((u) => window.__lf.native.chain.editorsOpen.has(u), amp))) await press();
        await show('b');
        assert.equal(await page.locator('.slot--a .slot__fold').count(), 1, 'slot A folded');
        await show('a');
        const from = (await calls()).length;
        await press();
        await settle();
        assert.deepEqual((await calls()).slice(from), [['closeEditor', amp]]);
      });
      await show('a');
    }
    await show('a');
    await page.evaluate(() => document.activeElement?.blur());
    if (SHOTS) await shot('chain');
    await check(`the line at ${W}x${H}: no mask over the plates; where it scrolls, its cue outside them and the + outside the scroller`, async () => {
      const line = await page.locator('.slot--a .unit-line').evaluate((e) => ({ mask: getComputedStyle(e).maskImage, scroll: e.classList.contains('unit-line--scroll') }));
      assert.equal(line.mask, 'none', 'nothing dims the plates');
      assert.equal(await page.locator('.slot--a .unit-line .unit-add').count(), 0, 'the + is never inside the line');
      if (!line.scroll) return;
      const cue = await page.evaluate(() => {
        const ln = document.querySelector('.slot--a .unit-line');
        const plates = [...ln.querySelectorAll('.unit')].map((p) => p.getBoundingClientRect());
        const read = () =>
          ['l', 'r'].map((s) => {
            const el = document.querySelector(`.slot--a .unit-more--${s}`);
            const r = el.getBoundingClientRect();
            const lr = ln.getBoundingClientRect();
            return { op: Number(getComputedStyle(el).opacity), outside: r.right <= lr.left + 0.5 || r.left >= lr.right - 0.5 };
          });
        ln.scrollLeft = 0;
        return { plates: plates.length, start: read() };
      });
      assert.ok(cue.start[0].outside && cue.start[1].outside, 'the cues sit outside the scroller');
      await page.waitForTimeout(100);
      const at = (to) =>
        page.evaluate(async (to) => {
          const ln = document.querySelector('.slot--a .unit-line');
          ln.scrollLeft = to === 'end' ? ln.scrollWidth : 0;
          await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
          return ['l', 'r'].map((s) => Number(getComputedStyle(document.querySelector(`.slot--a .unit-more--${s}`)).opacity));
        }, to);
      const [l0, r0] = await at('start');
      assert.ok(l0 < 0.2 && r0 > 0.8, `at the start the cue points right: ${l0}, ${r0}`);
      const [l1, r1] = await at('end');
      assert.ok(l1 > 0.8 && r1 < 0.2, `at the end it points left: ${l1}, ${r1}`);
      await at('start');
    });
    await check(`the OTT face at ${W}x${H}: its legends at 12 px or more, its knobs, lamp and close in reach, meters live`, async () => {
      const ott = await unitOf('ott');
      await page.evaluate(() => (window.__lf.native.chain.meterTimer = true));
      await plate(ott).locator('.unit__name').click();
      await page.getByRole('dialog', { name: 'OTT, slot A' }).waitFor({ timeout: 2000 });
      // the glass shows three seconds: let most of them fill for the shot
      await page.waitForTimeout(SHOTS ? 2500 : 600);
      if (SHOTS) await shot('ott');
      const type = await faceTypeMin();
      assert.ok(type.min >= 12 - 1e-6, `the smallest type is ${type.min.toFixed(2)} px (${type.what})`);
      assert.deepEqual(await unreached('.ott .uface__knob, .ott .uface__pwr, .ott .uface__close'), []);
      assert.notEqual(await page.locator('.ott__gv').first().evaluate((e) => e.firstChild.textContent), '0.0', 'the meters run');
      await page.locator('.ott .uface__close').click();
      await settle();
    });
    // the smallest window holds a full chain: eight units, the line scrolls (the row's last fold)
    if (W === 960) {
      for (const name of ['RING MOD', 'ECHO', 'ECHO', 'REVERB']) await add('a', name);
      await check('960x600: a chain of eight scrolls, every unit and the + in reach, the cue outside the plates', async () => {
        assert.equal(await page.locator('.slot--a .unit-line--scroll').count(), 1, 'a chain of eight scrolls at 960x600');
        await reachUnits('a', 0);
        await show('a');
        await page.evaluate(() => {
          document.activeElement?.blur();
          document.querySelector('.slot--a .unit-line').scrollLeft = 0;
        });
        await page.waitForTimeout(100);
        if (SHOTS) await shot('chain8');
        assert.equal(await page.locator('.slot--a .unit-line').evaluate((e) => getComputedStyle(e).maskImage), 'none');
        assert.ok((await page.locator('.slot--a .unit-more--r').evaluate((e) => Number(getComputedStyle(e).opacity))) > 0.8, 'the cue points to the rest');
      });
    }
    await page.close();
  }

  // ── a plugin the player adds starts itself: LIVE where the chain takes input, the first one's editor ──────
  {
    const { page } = await open({
      viewport: { width: 1920, height: 1080 },
      init: (p) =>
        p.addInitScript(() => {
          window.__lfEngineFake = true;
        }),
    });
    current = page;
    page.setDefaultTimeout(4000);
    let seq = 10;
    const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
    await emit({ reset: true, settings: [], events: emptyLanes() });
    const settle = () => page.waitForTimeout(150);
    const add = async (slot, label) => {
      await page.locator(`.slot--${slot} .unit-add`).click();
      await page.getByRole('menuitem', { name: new RegExp(`^${label}`) }).first().click();
      await settle();
    };
    const units = (slot) => page.evaluate((s) => window.__lf.native.chain.chains()[s].units.map((u) => u.id), slot);
    const clear = async () => {
      for (const slot of [0, 1]) for (const id of await units(slot)) await page.evaluate((u) => window.__lf.platform.chain.remove(u), id);
      await settle();
    };
    /** What the page started since the last reading: the slots it sent live, and the units whose editor it opened. */
    let read = [0, 0];
    const started = async () => {
      const now = await page.evaluate(() => ({
        live: window.__lf.native.sent.filter((c) => c.SetSlotLive?.[1] === true).map((c) => c.SetSlotLive[0]),
        editors: window.__lf.native.chain.calls.filter((c) => c[0] === 'openEditor').map((c) => c[1]),
      }));
      const since = { live: now.live.slice(read[0]), editors: now.editors.slice(read[1]) };
      read = [now.live.length, now.editors.length];
      return since;
    };

    await check("a picked plugin: the chain's first effect goes live and opens its editor; a second only goes live; a built-in neither", async () => {
      await add('a', 'ECHO');
      assert.deepEqual(await started(), { live: [], editors: [] }, 'a built-in starts nothing');
      await add('a', 'Fake Amp');
      const amp = (await units(0)).at(-1);
      assert.deepEqual(await started(), { live: [0], editors: [amp] });
      await add('a', 'Fake Lookahead');
      assert.deepEqual(await started(), { live: [0], editors: [] }, 'live, and no second window');
    });
    await check('a picked plugin: an instrument takes no input, so its editor alone opens', async () => {
      await add('b', 'Fake Synth');
      assert.deepEqual(await started(), { live: [], editors: [(await units(1))[0]] });
    });
    await check("a picked plugin: LIVE pressed while it loads stays the player's", async () => {
      await clear();
      await page.evaluate(() => {
        window.__lf.native.chain.holdLoading = new Promise((r) => (window.__release = r));
      });
      try {
        await add('a', 'Fake Amp');
        assert.deepEqual(await started(), { live: [], editors: [] }, 'nothing before it is seated');
        await page.locator('button[aria-label="Live input for slot A"]').click();
      } finally {
        await page.evaluate(() => {
          window.__lf.native.chain.holdLoading = null;
          window.__release?.();
        });
      }
      await settle();
      assert.deepEqual(await started(), { live: [], editors: [(await units(0))[0]] });
    });
    await check('a picked plugin a take held back starts nothing when it seats; nor does a restored one', async () => {
      await clear();
      await page.evaluate(() => (window.__lf.native.chain.capture = true));
      try {
        await add('a', 'Fake Lookahead');
      } finally {
        await page.evaluate(() => (window.__lf.native.chain.capture = false));
      }
      await settle();
      assert.equal(await page.locator('.slot--a .unit').getAttribute('data-state'), 'seated');
      assert.deepEqual(await started(), { live: [], editors: [] }, 'held back');
      const restored = { id: 0x931, kind: 'plugin', plugin: { format: 'vst3', path: 'C:\\Fake\\FakeAmp.vst3', id: 'fake.amp' }, bypass: false, source: false, name: 'Fake Amp', latency: 0, state: 'seated' };
      await emit({ chains: [{ units: [], latency: 0, held: false }, { units: [restored], latency: 0, held: false }] });
      await settle();
      assert.deepEqual(await started(), { live: [], editors: [] }, 'restored');
    });
    /** Lane 2 as a take leaves it: recording, counting in (`armed`), listening (`autoArmed`), overdubbing, or empty. */
    const take = (state, info = {}) => emit({ events: [{ Lane: { frame: 0, lane: 1, info: { ...lane(state), ...info } } }] });
    /** Hold the plugin's load, run `during`, and let it seat. */
    const whileLoading = async (during) => {
      await page.evaluate(() => {
        window.__lf.native.chain.holdLoading = new Promise((r) => (window.__release = r));
      });
      try {
        await add('a', 'Fake Amp');
        await during();
      } finally {
        await page.evaluate(() => {
          window.__lf.native.chain.holdLoading = null;
          window.__release?.();
        });
      }
      await settle();
      assert.equal(await page.locator('.slot--a .unit').getAttribute('data-state'), 'seated');
    };
    for (const [what, state, info] of [
      ['records', 'Recording'],
      ['counts in', 'Recording', { armed: true }],
      ['listens', 'Recording', { autoArmed: true }],
      ['overdubs', 'Overdubbing', { length: 96000 }],
    ])
      await check(`a picked plugin that seats while a lane ${what} starts nothing, then or after the take`, async () => {
        await clear();
        await started();
        await whileLoading(() => take(state, info));
        assert.deepEqual(await started(), { live: [], editors: [] }, 'in the take');
        await take('Empty');
        await settle();
        assert.deepEqual(await started(), { live: [], editors: [] }, 'after it');
      });
    await check('a picked plugin starts once its add answered and the feed shows it seated, in either order', async () => {
      await clear();
      await started();
      await page.evaluate(() => {
        const { chain } = window.__lf.platform;
        const add = chain.add.bind(chain);
        const gate = new Promise((r) => (window.__answer = r));
        chain.add = async (...args) => {
          const answer = await add(...args);
          await gate;
          return answer;
        };
        window.__unpatch = () => (chain.add = add);
      });
      await add('a', 'Fake Amp');
      const [first] = await units(0);
      assert.equal(await page.locator('.slot--a .unit').getAttribute('data-state'), 'seated');
      assert.deepEqual(await started(), { live: [], editors: [] }, 'seated in the feed, the add not answered');
      await page.evaluate(() => window.__answer());
      await settle();
      assert.deepEqual(await started(), { live: [0], editors: [first] }, 'the add answered');
      await page.evaluate(() => window.__unpatch());
      await clear();
      await started();
      await page.evaluate(() => {
        const { chain } = window.__lf.platform;
        const add = chain.add.bind(chain);
        chain.add = async (...args) => {
          void add(...args);
          return 'seated';
        };
        window.__unpatch = () => (chain.add = add);
      });
      await whileLoading(async () => assert.deepEqual(await started(), { live: [], editors: [] }, 'answered, the feed still loading'));
      assert.deepEqual(await started(), { live: [0], editors: await units(0) }, 'the feed shows it seated');
      await page.evaluate(() => window.__unpatch());
    });
    await check('the GO LIVE pedal passes a slot a SYNTH heads: it stops and starts the amp in the other slot', async () => {
      await clear();
      const live = () => page.evaluate(async () => (await import('/src/ui/state/native-io.ts')).inputArmed());
      const set = async (a, b) => {
        await emit({ live: [a, b] });
        await settle();
      };
      /** The slots whose LIVE toggle one press sent. */
      const pedal = async () => {
        const at = await page.evaluate(() => window.__lf.native.sent.length);
        await page.evaluate(async () => (await import('/src/app/actions.ts')).runAction('goLive'));
        await settle();
        return page.evaluate((n) => window.__lf.native.sent.slice(n).flatMap((c) => c.Action?.Toggle?.Live ?? []), at);
      };
      await add('a', 'Fake Amp');
      await add('b', 'Lead');
      assert.equal(await page.evaluate(() => window.__lf.activeSlot()), 1, 'B is the active slot');
      for (const b of [false, true]) {
        await set(true, b); // B still flagged live from before its SYNTH: it passes no input now
        assert.deepEqual(await live(), [true, b]);
        assert.deepEqual(await pedal(), [0], `B's flag ${b}`);
      }
      await set(false, false);
      assert.deepEqual(await pedal(), [0], 'and starts it');
      for (const id of await units(1)) await page.evaluate((u) => window.__lf.platform.chain.remove(u), id);
      for (const a of [true, false]) {
        await set(a, false);
        assert.deepEqual(await pedal(), [0], `B active and empty, the amp's flag ${a}: no bare microphone in B`);
      }
      for (const id of await units(0)) await page.evaluate((u) => window.__lf.platform.chain.remove(u), id);
      await set(false, false);
      assert.deepEqual(await pedal(), [1], 'both empty: the active one');
    });
    await page.close();
  }

  // ── the keys slot follows a source: the player's add always, a restored one only while nothing is chosen ──
  {
    const { page } = await open({
      viewport: { width: 1920, height: 1080 },
      init: (p) =>
        p.addInitScript(() => {
          window.__lfEngineFake = true;
        }),
    });
    current = page;
    page.setDefaultTimeout(4000);
    let seq = 10;
    const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
    await emit({ reset: true, settings: [], events: emptyLanes() });
    const settle = () => page.waitForTimeout(150);
    const activeSlot = () => page.evaluate(() => window.__lf.activeSlot());
    const chains = () => page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.chain.chains())));
    const add = async (slot, label) => {
      await page.locator(`.slot--${slot} .unit-add`).click();
      await page.getByRole('menuitem', { name: new RegExp(`^${label}`) }).first().click();
      await settle();
    };
    const target = async () =>
      (await page.evaluate(() => JSON.parse(JSON.stringify(window.__lf.native.inputSent)))).filter((e) => e.selectTarget).at(-1)?.selectTarget;
    const report = (b) => emit({ chains: [{ units: [], latency: 0, held: false }, { units: b, latency: 0, held: false }] });
    /** A seated SYNTH as a native restore reports it (the rig record's, or a recall's): no call from the page. */
    const synth = (id, instrument) => ({ id, kind: 'synth', params: { instrument }, bypass: false, source: true, name: 'Lead', latency: 0, state: 'seated' });

    await check('keys follow a source: a restored SYNTH in B takes the keys while nothing is chosen', async () => {
      assert.equal(await activeSlot(), 0, 'A is the keys slot at launch');
      await report([synth(0x901, 0)]);
      await settle();
      assert.equal(await activeSlot(), 1, 'the restored source made B the keys slot');
      assert.deepEqual(await target(), { slot: 1, target: { Slot: 1 } }, 'its notes to slot B');
    });
    await check("keys follow a source: the player's SYNTH into B makes B the keys slot", async () => {
      await report([]);
      await page.evaluate(() => window.__lf.setActiveSlot(0));
      await settle();
      await add('b', 'Lead');
      assert.equal((await chains())[1].units[0]?.kind, 'synth', 'a SYNTH heads B');
      assert.equal(await activeSlot(), 1, 'B is the keys slot');
      assert.deepEqual(await target(), { slot: 1, target: { Slot: 1 } }, 'its notes to slot B');
    });
    await check("keys follow a source: the player's instrument plugin takes the keys once it applies as one; an effect does not", async () => {
      await report([]);
      await page.evaluate(() => window.__lf.setActiveSlot(0));
      await settle();
      await add('b', 'Fake Amp');
      assert.equal(await activeSlot(), 0, 'an effect added to B leaves A the keys slot');
      await add('b', 'Fake Synth');
      const head = (await chains())[1].units[0];
      assert.deepEqual([head?.name, head?.source, head?.state], ['Fake Synth', true, 'seated'], 'the plugin heads B as its source');
      assert.equal(await activeSlot(), 1, 'B is the keys slot');
    });
    await check('keys follow a source: a restored source in B while A was chosen leaves A', async () => {
      await report([]);
      await page.evaluate(() => window.__lf.setActiveSlot(0));
      await settle();
      await report([synth(0x902, 1)]);
      await settle();
      assert.equal((await chains())[1].units[0]?.id, 0x902, 'the restored SYNTH heads B');
      assert.equal(await activeSlot(), 0, 'A stays the keys slot');
    });
    await page.close();
  }
  {
    // a fresh launch: both slots restored with a SYNTH in one report; the keys stay on A, which plays one
    const { page } = await open({
      viewport: { width: 1920, height: 1080 },
      init: (p) =>
        p.addInitScript(() => {
          window.__lfEngineFake = true;
        }),
    });
    current = page;
    page.setDefaultTimeout(4000);
    let seq = 10;
    const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
    await emit({ reset: true, settings: [], events: emptyLanes() });
    const synth = (id, instrument) => ({ id, kind: 'synth', params: { instrument }, bypass: false, source: true, name: 'Lead', latency: 0, state: 'seated' });
    await check('keys follow a source: two restored SYNTHs leave the keys on A, which already plays one', async () => {
      assert.equal(await page.evaluate(() => window.__lf.activeSlot()), 0, 'A is the keys slot at launch');
      await emit({ chains: [{ units: [synth(0x911, 0)], latency: 0, held: false }, { units: [synth(0x912, 1)], latency: 0, held: false }] });
      await page.waitForTimeout(150);
      assert.equal(await page.evaluate(() => window.__lf.activeSlot()), 0, 'A keeps the keys');
    });
    await check('keys follow a source: a restored SYNTH in B takes the keys from A, whose source is parked (silent)', async () => {
      const parked = { ...synth(0x921, 0), state: 'failed', parked: true, error: 'the restart failed' };
      await emit({ chains: [{ units: [parked], latency: 0, held: false }, { units: [], latency: 0, held: false }] });
      await page.waitForTimeout(150);
      assert.equal(await page.evaluate(() => window.__lf.activeSlot()), 0, 'A, its SYNTH parked, holds the keys');
      await emit({ chains: [{ units: [parked], latency: 0, held: false }, { units: [synth(0x922, 1)], latency: 0, held: false }] });
      await page.waitForTimeout(150);
      assert.equal(await page.evaluate(() => window.__lf.activeSlot()), 1, 'B, which sounds, takes the keys');
    });
    await page.close();
  }

  {
    // a launch that brings back an amp in A and a SYNTH in B, LIVE off as at every start: the SYNTH has the keys, and
    // nobody has played it, so a take started now hears nothing
    const { page } = await open({
      viewport: { width: 1920, height: 1080 },
      init: (p) =>
        p.addInitScript(() => {
          window.__lfEngineFake = true;
        }),
    });
    current = page;
    page.setDefaultTimeout(4000);
    let seq = 10;
    const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
    const amp = { id: 0x931, kind: 'reverb', params: { reverbLevel: 1 }, bypass: false, source: false, name: 'REVERB', latency: 0, state: 'seated' };
    const synth = { id: 0x932, kind: 'synth', params: { instrument: 1 }, bypass: false, source: true, name: 'Bass', latency: 0, state: 'seated' };
    const launch = (a, b) =>
      emit({ reset: true, settings: [], events: emptyLanes(), chains: [a, b].map((units) => ({ units, latency: 0, held: false })) });
    const cue = () => page.evaluate(() => document.querySelector('.lp-lane .lp-lane__cue')?.textContent ?? '');
    const rec = async () => {
      await emit({ events: [{ Lane: { frame: 0, lane: 0, info: lane('Recording') } }] });
      await page.waitForTimeout(150);
      return cue();
    };
    const NOTHING = 'NOTHING LIVE · PRESS LIVE ON A';
    let changes = 0;
    const held = async (...notes) => {
      await page.evaluate((h) => window.__lf.native.midiEmit({ held: h }), { notes, changes: ++changes });
      await page.waitForTimeout(100);
    };
    await launch([amp], [synth]);
    await held(); // native MIDI's first report, as at every launch
    await check('REC with nothing live says so, when a restored SYNTH has the keys and nobody has played it', async () => {
      assert.equal(await page.evaluate(() => window.__lf.activeSlot()), 1, 'the restored SYNTH took the keys');
      assert.equal(await rec(), NOTHING, 'and the lane sends the player to the amp');
    });
    await check('REC says nothing once a note reached the restored SYNTH', async () => {
      await held(60);
      assert.equal(await cue(), '', 'a held note');
      await held();
      assert.equal(await cue(), '', 'and after it');
    });
    await check('a key let go as the keys move to the restored SYNTH is no note on it', async () => {
      await page.reload();
      await page.waitForFunction(() => window.__lf?.native);
      await launch([amp], []);
      await held();
      await held(60); // on slot A, which has no source yet
      await emit({ chains: [[amp], [synth]].map((units) => ({ units, latency: 0, held: false })) });
      await held();
      assert.equal(await page.evaluate(() => window.__lf.activeSlot()), 1);
      assert.equal(await rec(), NOTHING);
    });
    await check('REC says nothing once LIVE is on', async () => {
      await page.reload();
      await page.waitForFunction(() => window.__lf?.native);
      await launch([amp], [synth]);
      assert.equal(await rec(), NOTHING, 'a new launch, nothing played');
      await page.getByRole('button', { name: 'Live input for slot A', exact: true }).click();
      await page.waitForTimeout(150);
      assert.equal(await cue(), '');
    });
    await check('REC beside an empty slot A sends nobody to LIVE there until its input is played', async () => {
      await page.reload();
      await page.waitForFunction(() => window.__lf?.native);
      await launch([], [synth]);
      assert.equal(await rec(), '', 'an empty slot live is a bare microphone');
      for (let n = 0; n < 14; n++) await emit({ meter: { peak: [0.1, 0], clip: [false, false] } });
      assert.equal(await cue(), NOTHING, 'a guitar played into it is what the take misses');
    });
    await page.close();
  }

  // ── a launch's restore under way: slot A's amp is back, slot B's saved units are still to come ──
  {
    const { page, consumeConsoleErrors } = await open({
      viewport: { width: 1920, height: 1080 },
      init: (p) =>
        p.addInitScript(() => {
          window.__lfEngineFake = true;
        }),
    });
    current = page;
    page.setDefaultTimeout(4000);
    let seq = 10;
    const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
    const amp = { id: 0x941, kind: 'reverb', params: { reverbLevel: 1 }, bypass: false, source: false, name: 'REVERB', latency: 0, state: 'seated' };
    const chain = (units, restoring) => ({ units, latency: 0, held: false, ...(restoring && { restoring }) });
    const line = (slot) => page.locator(`.slot--${slot} .unit-line`).innerText();
    const tag = (slot) => page.locator(`.slot--${slot} .unit-err`).textContent({ timeout: 1000 });
    const adds = () => page.evaluate(() => window.__lf.native.chain.calls.filter(([c]) => c === 'add').length);
    const add = async (slot, label) => {
      await page.locator(`.slot--${slot} .unit-add`).click();
      await page.getByRole('menuitem', { name: new RegExp(`^${label}`) }).first().click();
      await page.waitForTimeout(150);
    };
    await emit({ reset: true, settings: [], events: emptyLanes(), chains: [chain([amp], true), chain([], true)] });
    await check('an empty slot whose saved units are still to come says so', async () => {
      assert.equal(await line('b'), 'loading…', 'the words of a unit that loads');
      assert.doesNotMatch(await line('a'), /loading/, 'a plate that is back speaks for itself');
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/chain-restoring-1920x1080.png` });
    });
    await check('an add and a recall into a slot whose saved units are still to come are refused, nothing sent', async () => {
      const before = await adds();
      await add('b', 'Lead');
      assert.equal(await tag('b'), 'still restoring the plugins');
      await add('a', 'OTT');
      assert.equal(await tag('a'), 'still restoring the plugins');
      assert.equal(await adds(), before);
      const sound = { kind: 'chain', level: 1, units: [{ kind: 'reverb', params: { reverbLevel: 1 }, bypass: false, source: false, name: 'REVERB' }] };
      const recall = page.evaluate(async (s) => (await import('/src/ui/state/sound-chain.ts')).applyChainSound(1, s).then(() => 'took it', (e) => e.message), sound);
      assert.equal(await recall, 'still restoring the plugins');
    });
    const rec = page.locator('.lp-core').first();
    const recSays = async () => ((await rec.isDisabled()) ? rec.getAttribute('title') : 'free');
    const WAITS = 'Wait for the sound to finish loading.';
    await check('REC does not wait for a slot nobody plays', async () => assert.equal(await recSays(), 'free'));
    await check('what is back is the player\'s while the rest is still to come', async () => {
      const lamp = page.getByRole('button', { name: 'REVERB on', exact: true });
      await lamp.click();
      await page.waitForTimeout(150);
      assert.equal(await lamp.getAttribute('aria-pressed'), 'false', 'its lamp');
      const live = page.getByRole('button', { name: 'Live input for slot A', exact: true });
      await live.click();
      await page.waitForTimeout(150);
      assert.equal(await live.getAttribute('aria-pressed'), 'true', 'LIVE');
      assert.equal(await recSays(), WAITS, 'a take would record slot A, whose saved units are still to come');
      await page.locator('.slot--a .unit .plate__menu').first().click();
      await page.getByRole('menuitem', { name: 'Remove' }).click();
      await page.waitForTimeout(150);
      assert.equal(await page.locator('.slot--a .unit').count(), 0, 'and its removal');
    });
    await check('a device switch that failed changes nothing of the wait while the old device runs', async () => {
      await page.evaluate(async () => {
        const { platform } = await import('/src/platform/index.ts');
        const { openEngineDevice } = await import('/src/ui/state/engine-store.ts');
        const real = platform.engine.open;
        platform.engine.open = async () => { throw new Error('injected: the device is busy'); };
        await openEngineDevice();
        platform.engine.open = real;
      });
      assert.equal(consumeConsoleErrors('injected: the device is busy').length, 1);
      const before = await adds();
      await add('b', 'Lead');
      assert.equal(await tag('b'), 'still restoring the plugins');
      assert.equal(await line('b'), 'loading…');
      assert.equal(await recSays(), WAITS, 'LIVE is on in A');
      const device = await page.evaluate(async () => (await import('/src/ui/state/engine-store.ts')).engineDevice());
      await emit({ status: null });
      assert.equal(await line('b'), '', 'no device: nothing loads');
      await add('b', 'Lead');
      assert.equal(await tag('b'), 'the saved plugins wait for an audio device');
      assert.equal(await adds(), before, 'nothing sent');
      await emit({ status: device });
    });
    await check('a slot the restore is done with is the player\'s, however it ended', async () => {
      await emit({ chains: [chain([]), chain([], true)] });
      await add('a', 'OTT');
      assert.equal(await page.locator('.slot--a .unit').count(), 1, 'slot A, while B still waits');
      assert.equal(await recSays(), 'free', 'LIVE is on in A, which waits for nothing more');
      await page.evaluate(async () => (await import('/src/ui/state/instrument.ts')).setActiveSlot(1));
      assert.equal(await recSays(), WAITS, 'the player chose B\'s notes');
      const told = await page.evaluate(() => window.__lf.native.inputSent.filter((e) => e.notesSlot !== undefined).at(-1));
      assert.deepEqual(told, { notesSlot: 1 }, 'and native hears it, for a pedal\'s REC');
      await emit({ chains: [chain([]), chain([])] });
      assert.equal(await line('b'), '', 'B says nothing more, though nothing came');
      assert.equal(await recSays(), 'free', 'nor does REC wait');
      await add('b', 'Lead');
      assert.equal(await page.locator('.slot--b .unit').count(), 1);
    });
    await page.close();
  }

  // ── a guitar-first install: the keyboard waits hidden, and the player's first SYNTH from `+` shows it ──
  {
    const { page } = await open({
      viewport: { width: 1920, height: 1080 },
      firstLaunch: true,
      init: (p) =>
        p.addInitScript(() => {
          window.__lfEngineFake = true;
        }),
    });
    current = page;
    page.setDefaultTimeout(4000);
    const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: 11, reset: false, events: [], ...frame });
    await emit({ reset: true, settings: [], events: emptyLanes() });
    const add = async (label) => {
      await page.locator('.slot--a .unit-add').click();
      await page.getByRole('menuitem', { name: new RegExp(`^${label}`) }).first().click();
      await page.waitForTimeout(150);
    };
    /** The keyboard's placement, its tool's press, and the stored layout's wait (`null`: no layout stored
     * yet, the fresh install's in-memory wait; a stored layout carries `keyboardWaits` only while true). */
    const kbd = () =>
      page.evaluate(() => ({
        placement: window.__lf.layoutStore.keyboardPlacement(),
        tool: document.querySelector('.tool--kbd')?.getAttribute('aria-pressed'),
        waits: localStorage.getItem('lf.layout') === null ? null : JSON.parse(localStorage.getItem('lf.layout')).keyboardWaits === true,
      }));
    await check("guitar-first: the + menu's ECHO leaves the keyboard waiting; its Lead shows it, the wait spent", async () => {
      assert.deepEqual(await kbd(), { placement: 'hidden', tool: 'false', waits: null }, 'a fresh install starts with the keyboard hidden and waiting');
      await add('ECHO');
      assert.deepEqual(await kbd(), { placement: 'hidden', tool: 'false', waits: null }, 'an effect is no synth: the keyboard still waits');
      await add('Lead');
      assert.equal((await page.evaluate(() => window.__lf.native.chain.chains()[0].units[0]?.kind)), 'synth', 'a SYNTH heads A');
      assert.deepEqual(await kbd(), { placement: 'bottom', tool: 'true', waits: false }, 'the picked SYNTH shows the keyboard where it returns and spends the wait');
    });
    await page.close();
  }
  assert.deepEqual(failures, [], `${failures.length} check(s) red`);
});
