/** Screenshot contact sheet: fixed looper scenes at three viewports (1280x820, 1920x1080, 1000x700),
 * keyboard bottom and hidden, in engine mode on the web engine fake (`src/platform/host.web.ts`, the
 * `engine-seam` pattern: `window.__lfEngineFake` set before the app loads, every lane, the clock and the
 * waveforms scripted on the feed through `__lf.native`). 1-empty is a fresh install's first screen (the
 * guitar-first defaults: both slots empty, each with its input, LIVE and meter, the keyboard hidden whatever
 * the pass, the start line on the selected lane), in a context of its own that
 * also walks the start line (it follows the selection, leaves on an arm and AUTO REC's listen, comes back
 * when the arm is cancelled, and leaves for good with the first take: CLEAR ALL and a reload keep it gone)
 * and the keyboard's one reveal for the first synth picked. Every other scene opens as a
 * returning player (the harness's `lf.` key, `verify/harness/probe.ts`), so it matches the sheet from before
 * that rule. Scenes 1r-7, 11, 14 and 16-18 run in one returning browser
 * context: 1r-returning (the empty looper of an install that stored anything: the keyboard
 * where the pass puts it, no start line), 4-count-in (lane 1 ARMED behind the count-in), 2-first-take-recording (a first take
 * one second in), 3-armed-waiting (a two-bar loop at 60 BPM playing, lane 2 an ARMED later take waiting
 * for the boundary), 5-fx-five-lanes (five stopped one-bar lanes, lane 1's FX drawer open), 5b-fx-all-on (the
 * same with lane 1 playing and all five of its FX engaged), 6-help (Help's
 * reference, as `?` opens it), 6-help-manual (its Manual tab, About included),
 * 7-audio-settings, 16-tight-lanes (lane 1
 * dubbed with UNDO lit, lane 2 ENDING, lane 3 showing a refused UNDO's cue in its well, lanes 4-5 stopped), 14-modes-on (a reset frame
 * with CLICK, FIXED 4, RETAKE, AUTO REC and END STOP on, then the five lanes of scene 5, drawer closed: the
 * command bar's rows with every mode on), 17-chain-set (FIXED 4 on an empty looper, lanes 1-3 in the take
 * chain), 18-chain-running (lane 1 playing, lane 2 recording its chain take, lane 3 NEXT). Every page shows the desktop
 * app's screens (`window.__lfDesktop`) over the chain fake's plugins. 8b-first-launch-live = a fresh install, then
 * LIVE on the empty slot A, the guitar dry at about -12 dBFS; 8c-first-launch-amp-sim = then the amp-sim added in
 * slot A (the keyboard still hidden: an effect is no synth). Then a returning context: 9-amp-sim-live = the
 * amp-sim added in slot A, which starts LIVE and the editor; 10-amp-sim-idle = the same after stopping live
 * input; 9b-live-take-hot (shot after 10) = live again, a first take one second in, slot
 * A's input clipped a moment ago and now near -3 dBFS (scene 9 plays it at about -12 dBFS): the card's
 * meter, CLIP and the lane's "FROM A" (asserted by `live-meter`). 13-jam (shot last, live still on) is a
 * mid-jam picture over a two-bar loop: lane 1 PLAYING, lane 2 PLAYING over an overdub layer (REV, UNDO and
 * EDIT enabled) with FILTER and DELAY engaged and the drawer closed, lane 3 OVERDUB in flight (selected,
 * "FROM A"), lane 4 MUTED, lane 5 FADING, slot A's meter at about -12 dBFS, lane 3's number
 * lit warm white (the sounding lanes' --legend, the muted one's --faint; the numbers 1-5);
 * 13c-jam-forced-colours is the same under forced colours, one system outline on the selected lane and
 * slot; in 14-modes-on, FIXED is disabled. 13b-jam-edit is the same jam with lane
 * 2's EDIT menu open (COPY and WIDE disabled, no lane being free; TRIM enabled; under 1200 px it leads with REV and UNDO). 15-slots-paired (after 13b)
 * = the same with slot B empty beside A's live amp-sim; 15b-slots-refused = the amp-sim live in both slots, B's
 * EDITOR refused with its reason beside it. Empties its own PNGs, then writes
 * logs/contact-sheet/<viewport>-<kbd>-<scene>.png plus a tiling index.html unconditionally, before any
 * FAIL is raised, so a red run still leaves the sheet for the eye lap.
 * Asserts: with FX open every lane's clear button is present and fully visible at every size, the
 * 1000x700 minimum with the keyboard shown included (audit A4; the drawer is one key row); with all five of
 * lane 1's FX engaged the drawer stays under 110 px (the params share one row), every FX param's range is
 * at least 91 px wide and the five lanes lie wholly inside the unscrolled lane stack at every size, 1000x700
 * with the keyboard shown included (walk a12; the tight lane rung); Help opens on its
 * reference, which fits unscrolled at every size, and its Manual tab shows the manual with About this
 * build at the reference's height (Help never resizes on a tab switch) with the tabs in reach when the
 * Manual is scrolled to its foot, its Pedals section naming TAP, CLICK, END STOP and FIXED as the bar's legends read and its
 * AUTO REC line pointing at the SENS word only where the bar shows it (layout-reachability holds the reference at the 960x600 minimum); an ARMED later take draws
 * no rec-red in its canvas while waiting (audit A3); in 1-empty, 8b, 8c, 9, 15 and 15b every control of a slot's line and
 * its refusal is inside the slot and the window and takes the press at its centre;
 * no scene logs console.error or an uncaught page error
 * (tagged with the scene it happened in). Sees only the rendered DOM/canvas of scripted states: never the
 * native engine, a real plugin host or WebView2; a human still judges the screenshots.
 * Run: pnpm probe contact-sheet
 * Other window sizes: CS_VIEWPORTS=1600x900,2560x1440. From WSL the variable reaches Windows node only
 * through WSLENV (`WSLENV=CS_VIEWPORTS CS_VIEWPORTS=… pnpm probe contact-sheet`); without it the probe
 * shoots the three default sizes and says nothing.
 */
import { mkdir, readdir, rm, writeFile } from 'node:fs/promises';
import { probe } from '../harness/probe.ts';

const outDir = 'logs/contact-sheet';
const viewports = process.env.CS_VIEWPORTS ? process.env.CS_VIEWPORTS.split(',').map((v) => v.split('x').map(Number)) : [[1280, 820], [1920, 1080], [1000, 700]];
const placements = ['bottom', 'hidden'];
const scenes = ['1-empty', '1r-returning', '2-first-take-recording', '3-armed-waiting', '4-count-in', '5-fx-five-lanes', '5b-fx-all-on', '6-help', '6-help-manual', '7-audio-settings',
  '8b-first-launch-live', '8c-first-launch-amp-sim', '9-amp-sim-live', '9b-live-take-hot', '10-amp-sim-idle', '13-jam', '13c-jam-forced-colours', '13b-jam-edit', '14-modes-on', '15-slots-paired', '15b-slots-refused', '16-tight-lanes', '17-chain-set', '18-chain-running'];
const REC_PIXEL_LIMIT = 20; // anti-aliasing slack; a red playhead or tape is hundreds of pixels
const RATE = 48000;
const PEAK_FRAMES = 1024; // the engine's waveform bin (`lf-engine/src/overview.rs`)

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
const laneEvent = (i, info, frame = 0) => ({ Lane: { frame, lane: i, info } });
const transport = (master, locked, bpm) => ({ Transport: { frame: 0, master, bpm, locked } });
/** The clock anchor with `frame` rendering now. */
const anchorAt = (frame) => ({ frame, atMs: Date.now(), rate: RATE, grid: 0 });
/** `bins` waveform bins of lane `i` from bin 0, a visible wave a little different per lane, in a lane view
 * of `count` bins. */
const wave = (i, bins, count = bins) => {
  const max = Array.from({ length: bins }, (_, b) => 0.05 + 0.4 * Math.abs(Math.sin((b * PEAK_FRAMES) / 9000 + i)));
  return { lane: i, start: 0, count, min: max.map((v) => -v), max };
};
/** The looper's lanes at `bars` bars of `bpm`: `playing` lanes PLAYING, the other `count` lanes STOPPED,
 * the rest EMPTY, each with its waveform. */
const loopFrame = ({ count, playing, bpm = 120, bars = 1 }) => {
  const master = Math.round(RATE * (60 / bpm) * 4 * bars);
  const bins = Math.ceil(master / PEAK_FRAMES);
  return {
    events: [transport(master, true, bpm), ...[0, 1, 2, 3, 4].map((i) =>
      laneEvent(i, i >= count ? lane('Empty') : lane(playing.includes(i) ? 'Playing' : 'Stopped', { length: master, canReverse: true })))],
    anchor: anchorAt(RATE / 2),
    peaks: Array.from({ length: count }, (_, i) => wave(i, bins)),
  };
};

await probe(async ({ browser, open }) => {
  await mkdir(outDir, { recursive: true });
  // The probe writes over its own sheet: a scene renamed or dropped leaves no stale PNG behind.
  for (const f of await readdir(outDir)) if (f.endsWith('.png')) await rm(`${outDir}/${f}`);
  const failures = [];
  const shots = [];
  const fail = (msg) => { failures.push(msg); console.log(`FAIL ${msg}`); };

  for (const [width, height] of viewports) {
    for (const kbd of placements) {
      let scene = 'load';
      const errors = [];
      const init = (page) => {
        page.on('console', (m) => { if (m.type() === 'error') errors.push({ scene, text: m.text() }); });
        page.on('pageerror', (e) => errors.push({ scene, text: String(e) }));
      };
      // A `firstLaunch` page is a fresh install, its keyboard where the guitar-first defaults put it; any other
      // is a returning player's, the keyboard where this pass puts it.
      const openPage = async (firstLaunch = false) => {
        const ctx = await browser.newContext();
        const opened = await open({ context: ctx, viewport: { width, height }, allowPageErrors: true, firstLaunch, init: async (p) => {
          init(p);
          await p.addInitScript(() => Object.assign(window, { __lfEngineFake: true, __lfDesktop: true }));
        } });
        await opened.page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });
        if (!firstLaunch) await opened.page.evaluate((v) => window.__lf.layoutStore.setKeyboardPlacement(v), kbd);
        return [ctx, opened.page, opened.consumeConsoleErrors];
      };
      let [context, page] = await openPage(true);
      let seq = 0;
      const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], ...frame });
      /** A reset frame: a fresh engine with every lane EMPTY and `settings` remembered. */
      const reset = (settings = []) => emit({
        reset: true,
        settings,
        events: [...[0, 1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty'))), transport(0, false, 120), { Selected: { frame: 0, lane: 0 } }],
        anchor: anchorAt(0),
        meter: { peak: [0, 0], clip: [false, false], record: 0 },
      });
      const shoot = async (name) => {
        await page.evaluate(() => document.activeElement?.blur());
        const file = `${width}x${height}-${kbd}-${name}.png`;
        await page.screenshot({ path: `${outDir}/${file}` });
        shots.push({ file, viewport: `${width}x${height}`, kbd, scene: name });
      };
      const tag = `${width}x${height}-${kbd}`;
      /** The BPM numeral's colour, with --dim resolved in its place and whether the tempo is locked. */
      const bpmLook = () => page.evaluate(() => {
        const el = document.querySelector('.transport__bpm-num');
        if (!el) return { shown: false };
        const t = el.parentElement.appendChild(document.createElement('span'));
        t.style.color = 'var(--dim)';
        const dim = getComputedStyle(t).color;
        t.remove();
        return { shown: true, text: el.textContent, color: getComputedStyle(el).color, dim, locked: !!el.closest('.transport__bpm-group--locked') };
      });
      /** Every `sel`'s font size against 11 px × the --ui its element resolves. */
      const sized = (sel) => page.evaluate((sel) => [...document.querySelectorAll(sel)].map((el) => {
        const cs = getComputedStyle(el), size = parseFloat(cs.fontSize), want = 11 * parseFloat(cs.getPropertyValue('--ui'));
        return { text: el.textContent, size, want, ok: Math.abs(size - want) < 0.01 };
      }), sel);
      /** The first screen's guitar-first parts: the keyboard's placement, each slot's units and live controls
       * and what of its line is out of reach, and each lane's start line. */
      const firstLook = () => page.evaluate(() => ({
        kbd: window.__lf.layoutStore.keyboardPlacement(),
        slots: [...document.querySelectorAll('.slot')].map((el) => ({
          units: [...el.querySelectorAll('.unit .plate__name')].map((n) => n.textContent.trim()).join(),
          folds: el.classList.contains('slot--fold'), // to one plate, the row being narrow
          input: !!el.querySelector('.slot__in'),
          live: !!el.querySelector('.slot__live'),
          meter: !!el.querySelector('.slot__meter'),
          // Every control in the slot's line (each plate's own keys and pick, LIVE, the input pick, the volume,
          // the fold plate) and the refusal under it: drawn inside the slot and the window, and the target of a
          // press at its centre (a slot's volume is a range input laid under its knob: the knob is the
          // surface). The refusal hangs under the line: inside the slot's sides and the window, on top where
          // it is drawn, covering none of the slot's controls. Each entry names what broke.
          reach: (() => {
            const c = el.getBoundingClientRect(), bad = [];
            const name = (k) => k.getAttribute('aria-label') ?? (k.textContent.trim() || k.className);
            const controls = [...el.querySelectorAll('.slot__line button, .slot__line select, .slot__line input')]
              .filter((k) => k.checkVisibility({ visibilityProperty: true }) && k.getBoundingClientRect().width > 0);
            for (const k of controls) {
              const surface = k.closest('.slot__vol') ?? k, r = surface.getBoundingClientRect();
              if (r.left < c.left - 0.5 || r.right > c.right + 0.5 || r.top < c.top - 0.5 || r.bottom > c.bottom + 0.5 || r.right > innerWidth || r.bottom > innerHeight)
                bad.push(`${name(k)} spans ${r.left.toFixed(1)}..${r.right.toFixed(1)} x ${r.top.toFixed(1)}..${r.bottom.toFixed(1)}, outside the slot or the window`);
              const hit = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
              if (!hit || !(surface === hit || surface.contains(hit))) bad.push(`${name(k)}: a press at its centre lands on ${hit?.className || hit?.tagName || 'nothing'}`);
            }
            for (const e of el.querySelectorAll('.slot__line .unit-err')) {
              const r = e.getBoundingClientRect();
              if (!r.width || !r.height) { bad.push('the refusal is in the line but not drawn'); continue; }
              if (r.left < c.left - 0.5 || r.right > c.right + 0.5 || r.right > innerWidth || r.bottom > innerHeight)
                bad.push(`the refusal spans ${r.left.toFixed(1)}..${r.right.toFixed(1)} x ..${r.bottom.toFixed(1)}, outside the slot's sides or the window`);
              const hit = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
              if (!hit || !(e === hit || e.contains(hit))) bad.push(`the refusal is covered by ${hit?.className || 'nothing'}`);
              for (const k of controls) {
                const x = (k.closest('.slot__vol') ?? k).getBoundingClientRect();
                if (x.right > r.left + 0.5 && r.right > x.left + 0.5 && x.bottom > r.top + 0.5 && r.bottom > x.top + 0.5) bad.push(`the refusal covers ${name(k)}`);
              }
            }
            return bad;
          })(),
        })),
        start: [...document.querySelectorAll('.lp-lane')].map((l) => l.querySelector('.lp-lane__start')?.textContent.trim() ?? ''),
      }));
      const START = 'SPACE or your pedal records here';
      const startOn = (lane) => [0, 1, 2, 3, 4].map((i) => (i === lane ? START : '')).join('|');
      /** A fresh install's first screen: both slots empty, each with its input, LIVE and meter; the keyboard
       * hidden; the start line on lane 1. */
      const checkFirstScreen = async (unitsA = '') => {
        const f = await firstLook();
        const problems = [
          f.kbd !== 'hidden' && `the keyboard is ${f.kbd}, not hidden`,
          ...f.slots.map((s, i) => !(s.units === (i === 0 ? unitsA : '') && (s.folds || (s.input && s.live && s.meter))) && `slot ${'AB'[i]} reads ${JSON.stringify(s)}`),
          f.start.join('|') !== startOn(0) && `the start line reads ${JSON.stringify(f.start)}, not on lane 1 alone`,
          ...f.slots.flatMap((s, i) => s.reach.map((r) => `slot ${'AB'[i]}: ${r}`)),
        ].filter(Boolean);
        for (const p of problems) fail(`${tag} ${scene}: ${p}`);
      };
      /** Add `name` through the slot's `+` menu. */
      const add = async (letter, name) => {
        await page.locator(`.slot--${letter.toLowerCase()} .unit-add`).click();
        await page.getByRole('menuitem', { name: new RegExp(`^${name}`) }).first().click();
        await page.waitForFunction((s) => window.__lf.chainRow()[s].units.at(-1)?.state === 'seated', 'AB'.indexOf(letter));
      };
      const checkReach = async () => {
        for (const [i, s] of (await firstLook()).slots.entries()) for (const r of s.reach) fail(`${tag} ${scene}: slot ${'AB'[i]}: ${r}`);
      };
      const liveKey = (letter, pressed) => page.getByRole('button', { name: `Live input for slot ${letter}`, exact: true, pressed });
      /** Each param read-out under `root` against the unit its definition implies, and whether it fits its
       * box. `defs` maps a slider's or select's accessible name to its definition; DUB FEEDBACK is not one. */
      const readouts = (root, defs) => page.evaluate(([root, defs]) => [...document.querySelectorAll(`${root} .fxp-param:not(.fxp-dub .fxp-param)`)].map((p) => {
        const control = p.querySelector('.fxp-param__range, .fxp-param__select');
        const val = p.querySelector('.fxp-param__val');
        // an auto-sized read-out never overflows itself, so it must also sit inside its param, clear of its label,
        // and its param inside its group (the drawer's effect, the IN FX popover)
        const outside = (el, box) => { const a = el.getBoundingClientRect(), b = box.getBoundingClientRect(); return a.left < b.left - 0.5 || a.right > b.right + 0.5 ? { el: [a.left, a.right], box: [b.left, b.right] } : null; };
        const overlaps = (a, b) => { if (!a) return false; const x = a.getBoundingClientRect(), y = b.getBoundingClientRect(); return x.right > y.left + 0.5 && y.right > x.left + 0.5 && x.bottom > y.top + 0.5 && y.bottom > x.top + 0.5; };
        const name = control?.getAttribute('aria-label');
        const def = defs[name];
        if (!def) return { name, problem: 'no definition for this control' };
        if (def.choices) {
          const word = control.selectedOptions[0]?.textContent;
          return { name, text: word, problem: val ? 'a choice wears a read-out' : def.choices.includes(word) ? null : 'not a choice word' };
        }
        const text = val?.textContent ?? '';
        const unit = def.unit === 'Hz' ? /^(?:\d{1,3} Hz|\d\.\d kHz|\d{2,} kHz)$/
          : def.unit === 'st' ? /^(?:0|[+−][1-9]\d*) st$/
          : def.unit ? null
          : def.min >= 0 && def.max <= 1 ? /^\d{1,3} %$/
          : /^-?\d+\.\d\d$/;
        const problem = !val ? 'no read-out'
          : !unit ? `no rule for unit ${def.unit}`
          : !unit.test(text) ? 'not in its unit'
          : control.getAttribute('aria-valuetext') !== text ? `speaks ${control.getAttribute('aria-valuetext')}`
          : val.scrollWidth > val.clientWidth + 0.5 ? `overflows (${val.scrollWidth} > ${val.clientWidth})`
          : outside(val, p) ? `spills out of its param (${JSON.stringify(outside(val, p))})`
          : outside(p, p.closest('.fxp-group')) ? `its param spills out of its group (${JSON.stringify(outside(p, p.closest('.fxp-group')))})`
          : overlaps(p.querySelector('.fxp-param__label'), val) ? 'runs into its label'
          : null;
        return { name, text, problem };
      }), [root, defs]);

      scene = '1-empty';
      await reset();
      await page.waitForTimeout(200);
      await shoot(scene);
      await checkFirstScreen();
      // The start line follows the selected lane, leaves on an arm (AUTO REC's listen included) and comes
      // back when that arm is cancelled before it records; the first take ends it for good, also one
      // cleared in the frame that committed it: CLEAR ALL leaves it gone, and so does a reload (checked
      // last in this context). The install's marker says which: owed, then played.
      {
        const startNow = async () => (await firstLook()).start.join('|');
        const marker = () => page.evaluate(() => localStorage.getItem('lf.guitarFirst'));
        const allEmpty = () => [0, 1, 2, 3, 4].map((i) => laneEvent(i, lane('Empty')));
        const seen = {};
        seen.owed = await marker() === '1';
        await emit({ events: [{ Selected: { frame: 0, lane: 2 } }] });
        seen.selected3 = await startNow() === startOn(2);
        await emit({ events: [{ Selected: { frame: 0, lane: 0 } }, laneEvent(0, lane('Recording', { armed: true })), transport(0, true, 120)] });
        seen.armed = await startNow() === startOn(-1);
        await emit({ events: [laneEvent(0, lane('Recording', { autoArmed: true })), transport(0, false, 120)] });
        seen.listening = await startNow() === startOn(-1);
        await emit({ events: [laneEvent(0, lane('Empty')), transport(0, false, 120)] });
        seen.cancelled = await startNow() === startOn(0);
        seen.stillOwed = await marker() === '1';
        await emit({ events: [laneEvent(0, lane('Recording')), transport(0, true, 120)] });
        seen.recording = await startNow() === startOn(-1);
        // The first take commits and is cleared inside one feed frame (a catch-up frame carries both): the
        // loop existed, so the line is over although no rendered state ever showed it.
        await emit({ events: [laneEvent(0, lane('Playing', { length: RATE * 2, canReverse: true })), laneEvent(0, lane('Empty')), transport(0, false, 120)] });
        seen.tookAndCleared = await startNow() === startOn(-1);
        seen.played = await marker() === 'played';
        await emit({ events: [laneEvent(0, lane('Playing', { length: RATE * 2, canReverse: true })), transport(RATE * 2, true, 120)] });
        seen.took = await startNow() === startOn(-1);
        await emit({ events: [...allEmpty(), transport(0, false, 120)] });
        seen.clearedAll = await startNow() === startOn(-1);
        if (Object.values(seen).some((v) => !v)) fail(`${tag} ${scene}: the start line ${JSON.stringify(seen)} (owed; on lane 3 once selected; gone while armed and listening; back after the arm is cancelled, still owed; gone while the first take records; gone, the marker played, after a take committed and cleared in one frame; gone while a later take plays and after CLEAR ALL)`);
      }
      // The first synth picked shows the keyboard where it returns (the bottom), once.
      await add('A', 'Lead');
      await page.waitForTimeout(100);
      {
        const f = await firstLook();
        if (f.kbd !== 'bottom' || f.slots[0]?.units !== 'Lead') fail(`${tag} ${scene}: picking Lead in slot A leaves the keyboard ${f.kbd} and slot A ${JSON.stringify(f.slots[0])}`);
      }
      // A reload over an empty engine: the first take ended the start line for good on this install.
      await page.reload();
      await page.waitForFunction(() => '__lf' in window && window.__lf.native.opened.length === 1, undefined, { timeout: 30_000 });
      seq = 0;
      await reset();
      await page.waitForTimeout(200);
      {
        const f = await firstLook();
        const marker = await page.evaluate(() => localStorage.getItem('lf.guitarFirst'));
        if (f.start.some(Boolean) || marker !== 'played') fail(`${tag} ${scene}: after a reload the start line reads ${JSON.stringify(f.start)} and the marker ${JSON.stringify(marker)} (no line, played)`);
      }
      for (const e of errors) fail(`${tag} ${e.scene}: console error: ${e.text.slice(0, 300)}`);
      errors.length = 0;
      await context.close();

      // A returning player: the same empty looper as before the guitar-first rule.
      scene = '1r-returning';
      [context, page] = await openPage();
      seq = 0;
      await reset();
      await page.waitForTimeout(200);
      await shoot(scene);
      {
        const f = await firstLook();
        if (f.kbd !== kbd || f.slots.some((s) => s.units) || f.start.some(Boolean)) fail(`${tag} ${scene}: ${JSON.stringify(f)}`);
      }
      // The tempo is free before a loop: its numeral is not dimmed (13-jam holds the locked side).
      const freeBpm = await bpmLook();
      if (!freeBpm.shown || freeBpm.locked || freeBpm.color === freeBpm.dim) fail(`${tag} ${scene}: the free BPM numeral reads ${JSON.stringify(freeBpm)} (not locked, not --dim)`);
      // The piano ribbon's octave labels read 11 px at the chrome's size step.
      if (kbd === 'bottom') {
        const labels = await sized('.kb__label');
        if (!labels.length || labels.some((l) => !l.ok)) fail(`${tag} ${scene}: the keyboard's octave labels are not 11 px × --ui: ${JSON.stringify(labels)}`);
      }

      // The first take counts in one bar (4 beats), then records from the counted downbeat.
      scene = '4-count-in';
      await emit({
        events: [laneEvent(0, lane('Recording', { armed: true })), transport(0, true, 120), { Beat: { frame: 0, beatInBar: 0, countLeft: 4, clicked: true } }],
        anchor: anchorAt(0),
      });
      await page.waitForTimeout(400);
      await shoot(scene);

      // One second into the take (it started on the counted downbeat, a bar after the press).
      scene = '2-first-take-recording';
      const bar120 = 2 * RATE;
      await emit({
        events: [laneEvent(0, lane('Recording'), bar120), { Beat: { frame: bar120, beatInBar: 0, countLeft: 0, clicked: true } }],
        anchor: anchorAt(bar120 + RATE),
        peaks: [wave(0, Math.ceil(RATE / PEAK_FRAMES))],
      });
      await page.waitForTimeout(400);
      await shoot(scene);

      // Lane 1 plays a two-bar loop at 60 BPM (8 s), a second in; lane 2 is a later take ARMED for the next
      // boundary, ~7 s away.
      scene = '3-armed-waiting';
      await emit(loopFrame({ count: 1, playing: [0], bpm: 60, bars: 2 }));
      await emit({ events: [laneEvent(1, lane('Recording', { armed: true }))] });
      await page.waitForTimeout(700);
      await shoot(scene);
      const red = await page.evaluate(() => {
        // --rec read from the live stylesheet, so a palette retune never turns this check vacuous
        const probe = document.createElement('i');
        probe.style.color = 'var(--rec)';
        document.body.append(probe);
        const REC = getComputedStyle(probe).color.match(/\d+/g).slice(0, 3).map(Number);
        probe.remove();
        const near = (canvas) => {
          const c = document.createElement('canvas');
          c.width = canvas.width; c.height = canvas.height;
          const g = c.getContext('2d');
          g.drawImage(canvas, 0, 0);
          const d = g.getImageData(0, 0, c.width, c.height).data;
          let n = 0;
          for (let p = 0; p < d.length; p += 4) {
            if (d[p + 3] > 128 && Math.abs(d[p] - REC[0]) < 40 && Math.abs(d[p + 1] - REC[1]) < 50 && Math.abs(d[p + 2] - REC[2]) < 50) n++;
          }
          return n;
        };
        const canvases = document.querySelectorAll('.lp-lane canvas');
        return { armed: window.__lf.looper.trackInfo(1).armed, rec: REC.join(','), lane2RecPixels: near(canvases[1]), lane3RecPixels: near(canvases[2]) };
      });
      console.log(JSON.stringify({ tag, scene, ...red }));
      if (!red.armed) fail(`${tag} ${scene}: lane 2 was no longer armed at measurement`);
      else if (red.lane2RecPixels > REC_PIXEL_LIMIT) fail(`${tag} ${scene}: A3 armed lane 2 canvas has ${red.lane2RecPixels} rec-red pixels while waiting (limit ${REC_PIXEL_LIMIT}; empty lane 3 has ${red.lane3RecPixels})`);
      await emit({ events: [laneEvent(1, lane('Empty'))] });

      scene = '5-fx-five-lanes';
      await emit(loopFrame({ count: 5, playing: [] }));
      await page.getByRole('button', { name: 'Track 1 FX', exact: true }).click();
      await page.getByRole('group', { name: 'FX, Track 1', exact: true }).waitFor();
      await page.waitForTimeout(250);
      await shoot(scene);
      const clr = await page.evaluate(() => [1, 2, 3, 4, 5].map((n) => {
        const el = [...document.querySelectorAll('button')].find((b) => b.getAttribute('aria-label') === `Track ${n} clear`);
        if (!el) return { lane: n, fraction: 0, missing: true };
        const r = el.getBoundingClientRect();
        let left = Math.max(0, r.left), right = Math.min(innerWidth, r.right);
        let top = Math.max(0, r.top), bottom = Math.min(innerHeight, r.bottom);
        for (let a = el.parentElement; a; a = a.parentElement) {
          const s = getComputedStyle(a), b = a.getBoundingClientRect();
          if (s.overflowX !== 'visible') { left = Math.max(left, b.left); right = Math.min(right, b.right); }
          if (s.overflowY !== 'visible') { top = Math.max(top, b.top); bottom = Math.min(bottom, b.bottom); }
        }
        const fraction = Math.max(0, right - left) * Math.max(0, bottom - top) / (r.width * r.height);
        return { lane: n, fraction: Math.round(fraction * 1000) / 1000, top: Math.round(r.top), bottom: Math.round(r.bottom), visibleBottom: Math.round(bottom) };
      }));
      console.log(JSON.stringify({ tag, scene, clr }));
      // The drawer at rest is one key row, so five 57 px lanes fit beside it even in the ~380 px
      // container of 1000x700 with the keyboard shown.
      for (const c of clr) {
        if (c.missing) fail(`${tag} ${scene}: A4 Track ${c.lane} clear is missing`);
        else if (c.fraction < 0.999) fail(`${tag} ${scene}: A4 Track ${c.lane} clear is ${Math.round(c.fraction * 100)}% visible (button ${c.top}..${c.bottom}px, clipped at ${c.visibleBottom}px)`);
      }

      // Lane 1 playing with all five of its FX engaged: their params share ONE row under the keys (walk
      // a12: each FX once stacked its params under its key, a 176 px drawer at 1000x700 that left lane 4 a
      // sliver and lane 5 out of view). The drawer stays under 110 px, every FX param's range at least
      // 91 px wide (its width at 1000 px), and all five lanes lie wholly inside the unscrolled lane stack,
      // at 1000x700 with the keyboard shown too: there the tight rung (looper.css, params open in a short
      // stack) takes the 35 px the 57 px lane floor left lane 5 cut by.
      scene = '5b-fx-all-on';
      await emit(loopFrame({ count: 5, playing: [0] }));
      const fxKeys = ['Filter', 'Pitch', 'Stutter', 'Delay', 'Reverb'].map((fx) => page.getByRole('button', { name: `${fx}, track 1`, exact: true }));
      for (const key of fxKeys) await key.click();
      await page.waitForFunction(() => document.querySelectorAll('.lp-drawer .fxp-params .fxp-param').length >= 8);
      await page.waitForTimeout(250);
      await shoot(scene);
      const allFx = await page.evaluate(() => {
        const stack = document.querySelector('.lp__lanes'), s = stack.getBoundingClientRect();
        const box = (r) => [Math.round(r.top - s.top), Math.round(r.bottom - s.top)];
        return {
          scrollTop: stack.scrollTop,
          stack: Math.round(s.height),
          drawer: Math.round(document.querySelector('.lp-drawer').getBoundingClientRect().height * 10) / 10,
          inside: [...document.querySelectorAll('.lp-lane')].map((l) => { const r = l.getBoundingClientRect(); return r.top >= s.top - 0.5 && r.bottom <= s.bottom + 0.5; }),
          lanes: [...document.querySelectorAll('.lp-lane')].map((l) => box(l.getBoundingClientRect())),
          ranges: [...document.querySelectorAll('.lp-drawer .fxp-params .fxp-param__range')].map((r) => [r.getAttribute('aria-label'), Math.round(r.getBoundingClientRect().width)]),
        };
      });
      console.log(JSON.stringify({ tag, scene, ...allFx }));
      if (!(allFx.drawer < 110)) fail(`${tag} ${scene}: the drawer with all five FX engaged is ${allFx.drawer} px tall (under 110 px: one params row)`);
      for (const [name, w] of allFx.ranges) if (!(w >= 91)) fail(`${tag} ${scene}: ${name} is ${w} px wide (at least 91 px)`);
      const hidden = allFx.inside.flatMap((ok, i) => (ok ? [] : [i + 1]));
      if (allFx.scrollTop !== 0 || hidden.length) fail(`${tag} ${scene}: lane ${hidden.join(', ') || '(none)'} not wholly inside the lane stack (scrollTop ${allFx.scrollTop}; lanes ${JSON.stringify(allFx.lanes)} in ${allFx.stack} px)`);
      // Every param read-out carries the unit its definition implies (FxPanel.tsx `formatVal`), speaks it,
      // and fits its box: at the defaults shot, then at each param's widest read-out.
      const drawerDefs = await page.evaluate(() => import('/src/ui/state/fx-metadata.ts').then(({ FX_META, FX_PARAM_DEFS }) =>
        Object.fromEntries(FX_META.flatMap((m) => FX_PARAM_DEFS[m.kind].map((d) => [`Track 1 ${m.label.toLowerCase()} ${d.label.toLowerCase()}`, d])))));
      const DRAWER_WIDEST = [[0, 'cutoff', 9900], [0, 'q', 14], [1, 'semitones', -12], [3, 'feedback', 0.95], [3, 'mix', 1], [4, 'amount', 1]];
      const drawerVals = { shot: await readouts('.lp-drawer', drawerDefs) };
      const dubVal = await page.locator('.lp-drawer .fxp-dub .fxp-param__val').evaluate((el) => ({ text: el.textContent, fits: el.scrollWidth <= el.clientWidth + 0.5 }));
      const setFx = (values) => page.evaluate(async (values) => {
        const { looper } = await import('/src/ui/state/audio.ts');
        for (const [fx, key, v] of values) looper.setFxParam(0, fx, key, v);
      }, values);
      await setFx(DRAWER_WIDEST);
      await page.waitForTimeout(200);
      drawerVals.widest = await readouts('.lp-drawer', drawerDefs);
      await setFx(DRAWER_WIDEST.map(([fx, key]) => [fx, key, Object.values(drawerDefs).find((d) => d.key === key).default]));
      console.log(JSON.stringify({ tag, scene, drawerVals, dubVal }));
      for (const [when, vals] of Object.entries(drawerVals)) {
        if (vals.length !== 8) fail(`${tag} ${scene}: ${vals.length} FX params in the drawer (${when}), not 8`);
        for (const v of vals) if (v.problem) fail(`${tag} ${scene}: ${v.name} reads ${JSON.stringify(v.text)} (${when}): ${v.problem}`);
      }
      if (!/^(?:REPLACE|\d{1,3} %)$/.test(dubVal.text) || !dubVal.fits) fail(`${tag} ${scene}: DUB FEEDBACK reads ${JSON.stringify(dubVal)}`);
      for (const key of fxKeys) await key.click();
      await page.waitForFunction(() => !document.querySelector('.lp-drawer .fxp-params'));
      await emit(loopFrame({ count: 5, playing: [] }));
      await page.getByRole('button', { name: 'Track 1 FX', exact: true }).click();

      // Help opens on its reference; its manual (and About) is a tab away. Each logs how far it scrolls
      // and which panel shows.
      const helpState = () => page.evaluate(() => {
        const h = document.querySelector('#lf-help-popover .help');
        // The other tab's panel is laid out but unseen, so the check reads `visibility` too.
        const seen = (el) => el.checkVisibility({ visibilityProperty: true });
        const panel = [...h.querySelectorAll('[role="tabpanel"]')].find(seen);
        const shown = [...h.querySelectorAll('[role="tabpanel"]')].filter(seen).map((p) => p.id);
        const about = [...h.querySelectorAll('.help__h')].some((el) => el.textContent === 'About this build' && seen(el));
        // HOLD is a learned MIDI REC/DUB's option: it reads only beside MIDI LEARN, never beside the
        // keystroke pedals, whose release stops nothing.
        const hold = [...h.querySelectorAll('.help__note')].filter((el) => el.textContent === 'HOLD')
          .map((el) => `${el.closest('[role="tabpanel"]')?.id}${el.closest('.help__sec')?.textContent.includes('MIDI LEARN') ? '' : ' (no MIDI LEARN)'}`);
        // The Pedals section names the bar's switches as the bar's legends read (TAP, never "tap tempo").
        // A key that carries its value reads by its legend (`.k-key__l`), its value line apart.
        const bar = [...document.querySelectorAll('.cmd button')].filter((b) => b.checkVisibility()).map((b) => (b.querySelector('.k-key__l') ?? b).textContent.trim());
        const pedals = [...h.querySelectorAll('#lf-help-manual .help__sec')].find((sec) => sec.textContent.includes('MIDI LEARN'));
        const pedalNotes = [...(pedals?.querySelectorAll('.help__note') ?? [])].map((el) => el.textContent);
        const switches = ['TAP', 'CLICK', 'END STOP', 'FIXED'].map((name) => `${name}${pedalNotes.includes(name) ? '' : ' (not named)'}${bar.includes(name) ? '' : ' (not in the bar)'}`);
        // AUTO REC's line may point at the SENS word only where the bar shows it (it drops it when narrow).
        const autoRec = [...h.querySelectorAll('#lf-help-manual li')].find((li) => li.textContent.startsWith('AUTO REC'))?.textContent ?? '';
        const sensWord = [...document.querySelectorAll('.cmd .k-key__l, .cmd .k-key__v')].some((el) => el.textContent === 'SENS' && el.checkVisibility());
        const sensClaim = /SENS beside it/.test(autoRec) && !sensWord ? 'says SENS sits beside AUTO REC, which the bar does not show' : '';
        // What scrolls (Help, or the panel that shows), how tall Help stands, and whether the selected tab
        // is still under the pointer with everything scrolled to its foot.
        const scroll = Math.max(h.scrollHeight - h.clientHeight, panel ? panel.scrollHeight - panel.clientHeight : 0);
        const height = Math.round(h.getBoundingClientRect().height * 10) / 10;
        for (const el of [h, panel]) if (el) el.scrollTop = el.scrollHeight;
        const tab = h.querySelector('[role="tab"][aria-selected="true"]'), t = tab.getBoundingClientRect();
        const tabHit = document.elementFromPoint((t.left + t.right) / 2, (t.top + t.bottom) / 2);
        const tabInReach = !!tabHit && tab.contains(tabHit);
        for (const el of [h, panel]) if (el) el.scrollTop = 0;
        return { shown, about, hold, switches, sensClaim, height, tabInReach, scroll };
      });
      scene = '6-help';
      await page.evaluate(() => window.__lf.ui.openHelp());
      await page.waitForTimeout(250);
      await shoot(scene);
      const ref = await helpState();
      console.log(JSON.stringify({ tag, scene, ...ref }));
      if (ref.shown.join() !== 'lf-help-reference') fail(`${tag} ${scene}: Help opened on ${ref.shown.join() || 'no panel'}, not the reference`);
      else if (ref.scroll > 0) fail(`${tag} ${scene}: the reference scrolls ${ref.scroll} px (it must fit unscrolled at every size)`);
      scene = '6-help-manual';
      await page.getByRole('tab', { name: 'Manual', exact: true }).click();
      await page.waitForTimeout(150);
      await shoot(scene);
      const manual = await helpState();
      console.log(JSON.stringify({ tag, scene, ...manual }));
      if (manual.shown.join() !== 'lf-help-manual' || !manual.about) fail(`${tag} ${scene}: the Manual tab shows ${manual.shown.join() || 'no panel'}${manual.about ? '' : ', without About this build'}`);
      if (manual.hold.join() !== 'lf-help-manual') fail(`${tag} ${scene}: HOLD reads in ${manual.hold.join(', ') || 'no panel'}, not once in the manual beside MIDI LEARN`);
      const unnamed = manual.switches.filter((s) => s.includes('('));
      if (unnamed.length) fail(`${tag} ${scene}: the Manual's Pedals section does not name the bar's switches as the bar does: ${unnamed.join(', ')}`);
      if (manual.sensClaim) fail(`${tag} ${scene}: the Manual's AUTO REC line ${manual.sensClaim}`);
      // One height for both tabs (the taller one's, under the popover's cap), and the tabs stay in reach
      // with the Manual scrolled to its foot.
      if (Math.abs(manual.height - ref.height) > 0.5) fail(`${tag} ${scene}: Help resizes on a tab switch (${ref.height} px on Reference, ${manual.height} px on Manual)`);
      if (!manual.tabInReach) fail(`${tag} ${scene}: the Manual scrolled to its foot takes the tabs with it`);
      await page.evaluate(() => window.__lf.ui.closeHelp());

      scene = '7-audio-settings';
      await page.evaluate(() => window.__lf.ui.openSettings());
      await page.getByRole('group', { name: 'Audio Settings', exact: true }).waitFor();
      await page.waitForTimeout(250);
      await shoot(scene);
      await page.evaluate(() => window.__lf.ui.closeSettings());

      // The lanes' tightest states side by side: lane 1 dubbed (UNDO lit, so its right cluster shows
      // every button), lane 2 ENDING (a stop pending at the loop end), lane 3 showing a refused UNDO's
      // cue in its well (the cue lasts 1.6 s: gates.ts CUE_MS); lanes 4 and 5 stopped.
      scene = '16-tight-lanes';
      const tight = loopFrame({ count: 5, playing: [0, 1, 2] });
      const tightMaster = tight.events[0].Transport.master;
      await emit(tight);
      await emit({ events: [
        laneEvent(0, lane('Playing', { length: tightMaster, canReverse: true, canUndo: true })),
        laneEvent(1, lane('Playing', { length: tightMaster, canReverse: true, stopAt: tightMaster })),
        { Refused: { frame: 0, lane: 2, reason: 'NoUndo' } },
      ] });
      await page.waitForTimeout(300);
      await shoot(scene);
      // A reload's reset frame from an engine that remembers every record mode on (FIXED at 4 bars), then
      // the five stopped lanes of scene 5 with the drawer closed. RETAKE over a loop greys FIXED out.
      scene = '14-modes-on';
      await reset([{ SetMetronome: true }, { SetFixedLength: true }, { SetFixedBars: 4 }, { SetRetake: true }, { SetAutoRecord: true }, { SetLoopEndStop: true }]);
      await emit(loopFrame({ count: 5, playing: [] }));
      await page.waitForTimeout(250);
      await shoot(scene);
      const modes = await page.evaluate(() => ['Metronome click', 'Fixed take length', 'Retake', 'Auto record', 'Stop playing loops at loop end']
        .filter((name) => document.querySelector(`button[aria-label="${name}"]`)?.getAttribute('aria-pressed') !== 'true'));
      console.log(JSON.stringify({ tag, scene, off: modes }));
      if (modes.length) fail(`${tag} ${scene}: not shown ON: ${modes.join(', ')}`);
      // FIXED is disabled under RETAKE over a loop.
      const fixedFace = await page.evaluate(() => {
        const el = document.querySelector('button[aria-label="Fixed take length"]');
        return { disabled: el.disabled };
      });
      console.log(JSON.stringify({ tag, scene, fixedFace }));
      if (!fixedFace.disabled) fail(`${tag} ${scene}: FIXED is not greyed out under RETAKE over a loop`);

      // The take chain set up: FIXED 4 on an empty looper, lanes 1-3 chained (CHAIN lit, the calm well
      // line), lanes 4-5 not (CHAIN unlit). Then the chain running: lane 1 plays its 4 bars, lane 2 records
      // its chain take three seconds in (the engine selected it), lane 3 reads NEXT.
      scene = '17-chain-set';
      await reset([{ SetFixedLength: true }, { SetFixedBars: 4 }]);
      await emit({ events: [0, 1, 2].map((i) => laneEvent(i, lane('Empty', { chained: true }))) });
      // scene 16's refused UNDO cue outlives scene 14 (gates.ts CUE_MS): wait it out
      await page.waitForFunction(() => !document.querySelector('.lp-lane__wellmsg.is-cue'), undefined, { timeout: 5000 });
      await page.waitForTimeout(250);
      await shoot(scene);
      scene = '18-chain-running';
      const chainMaster = 4 * 2 * RATE; // 4 bars at 120 BPM
      await emit({
        events: [
          transport(chainMaster, true, 120),
          laneEvent(0, lane('Playing', { length: chainMaster, canReverse: true })),
          laneEvent(1, lane('Recording', { chained: true }), chainMaster),
          { Selected: { frame: chainMaster, lane: 1 } },
        ],
        anchor: anchorAt(chainMaster + 3 * RATE),
        peaks: [wave(0, Math.ceil(chainMaster / PEAK_FRAMES)), wave(1, Math.ceil((3 * RATE) / PEAK_FRAMES), Math.ceil(chainMaster / PEAK_FRAMES))],
      });
      await page.waitForTimeout(400);
      await shoot(scene);

      // The drum ribbon's pad keys read 11 px at the chrome's size step (no scene shoots the drum synth).
      if (kbd === 'bottom') {
        await reset(); // a take would hold the synth's add back
        await page.evaluate(() => window.__lf.selectSynth(window.__lf.activeSlot(), 'drum'));
        await page.waitForSelector('.kb__pads');
        const padKeys = await sized('.kb__pad-key');
        if (padKeys.length !== 16 || padKeys.some((l) => !l.ok)) fail(`${tag} ${scene}: the drum pads' key labels are not 11 px × --ui: ${JSON.stringify(padKeys)}`);
      }
      await context.close();

      [context, page] = await openPage(true);
      seq = 0;
      await reset();

      // LIVE on the empty slot A: the guitar dry, at a working level (about -12 dBFS).
      scene = '8b-first-launch-live';
      await liveKey('A', false).click();
      await liveKey('A', true).waitFor();
      await emit({ meter: { peak: [0.25, 0], clip: [false, false], record: 0.25 } });
      await page.waitForTimeout(250);
      await shoot(scene);
      await checkFirstScreen();

      // The amp-sim added in slot A: an effect is no synth, so the keyboard still waits.
      scene = '8c-first-launch-amp-sim';
      await add('A', 'Fake Amp');
      await liveKey('A', true).waitFor();
      await emit({ meter: { peak: [0.25, 0], clip: [false, false], record: 0.25 } });
      await page.waitForTimeout(250);
      await shoot(scene);
      await checkFirstScreen('Fake Amp');
      for (const e of errors) fail(`${tag} ${e.scene}: console error: ${e.text.slice(0, 300)}`);
      errors.length = 0;
      await context.close();

      // The rest of the Windows app's scenes as a returning player .
      let consume;
      [context, page, consume] = await openPage();
      seq = 0;
      await reset();

      scene = '9-amp-sim-live';
      await add('A', 'Fake Amp');
      await liveKey('A', true).waitFor();
      await page.locator('.slot--a .plate__ed[aria-pressed="true"]').waitFor({ state: 'attached' });
      // A guitar played at a working level (about -12 dBFS): the input meters have something to show.
      await emit({ meter: { peak: [0.25, 0], clip: [false, false], record: 0.25 } });
      await page.waitForTimeout(250);
      await shoot(scene);
      await checkReach();

      scene = '10-amp-sim-idle';
      await page.getByRole('button', { name: 'Live input for slot A', exact: true, pressed: true }).click();
      await page.getByRole('button', { name: 'Live input for slot A', exact: true, pressed: false }).waitFor();
      await page.waitForTimeout(250);
      await shoot(scene);

      // Live again, and a first take one second in while the guitar runs hot: one block clipped a moment
      // ago, the input now near -3 dBFS, so the input meters show the level and any clip hold.
      scene = '9b-live-take-hot';
      await page.getByRole('button', { name: 'Live input for slot A', exact: true, pressed: false }).click();
      await page.getByRole('button', { name: 'Live input for slot A', exact: true, pressed: true }).waitFor();
      await emit({
        events: [transport(0, true, 120), laneEvent(0, lane('Recording'), 2 * RATE), { Beat: { frame: 2 * RATE, beatInBar: 0, countLeft: 0, clicked: true } }],
        anchor: anchorAt(3 * RATE),
        peaks: [wave(0, Math.ceil(RATE / PEAK_FRAMES))],
        meter: { peak: [1.02, 0], clip: [true, false], record: 1.02 },
      });
      await page.waitForTimeout(150);
      await emit({ meter: { peak: [0.7, 0], clip: [false, false], record: 0.7 } });
      await page.waitForTimeout(300);
      await shoot(scene);

      // Mid-jam over a two-bar loop at 120 BPM, a second into it, the guitar live through slot A.
      scene = '13-jam';
      {
        const master = 4 * RATE;
        const bins = Math.ceil(master / PEAK_FRAMES);
        const loop = { length: master, canReverse: true };
        await emit({
          events: [transport(master, true, 120),
            laneEvent(0, lane('Playing', loop)),
            laneEvent(1, lane('Playing', { ...loop, canUndo: true })),
            laneEvent(2, lane('Overdubbing', loop)),
            laneEvent(3, lane('Playing', loop)),
            laneEvent(4, lane('Playing', { ...loop, fading: true, stopAt: 3 * master })),
            { Selected: { frame: 0, lane: 2 } }],
          anchor: anchorAt(RATE),
          peaks: [0, 1, 2, 3, 4].map((i) => wave(i, bins)),
          meter: { peak: [0.25, 0], clip: [false, false], record: 0.25 },
        });
        // FILTER and DELAY engaged on lane 2 (the drawer's bypass keys' setter; the fake reports the Mix).
        await page.evaluate(async () => {
          const { looper } = await import('/src/ui/state/audio.ts');
          looper.setFxBypass(1, 0, false);
          looper.setFxBypass(1, 3, false);
        });
        await page.evaluate(() => window.__lf.looper.setMute(3, true));
        await page.waitForTimeout(400);
        await shoot(scene);
        const jam = await page.evaluate(async () => {
          const { looper } = await import('/src/ui/state/audio.ts');
          const lanes = [...document.querySelectorAll('.lp-lane')];
          const pills = (n) => ['rev', 'undo', 'edit'].filter((k) => lanes[n]?.querySelector(`.lp-pb--${k}:not(:disabled)`));
          return {
            words: lanes.map((l) => l.querySelector('.lp-lane__state')?.textContent),
            lane2Pills: pills(1),
            lane2Fx: [0, 1, 2, 3, 4].filter((k) => !looper.fxBypassShown(1, k)),
            drawerOpen: !!document.querySelector('[role="group"][aria-label^="FX, Track"]'),
          };
        });
        console.log(JSON.stringify({ tag, scene, ...jam }));
        const words = ['PLAYING', 'PLAYING', 'OVERDUB', 'MUTED', 'FADING'];
        if (jam.words.join() !== words.join()) fail(`${tag} ${scene}: lanes read ${jam.words.join(', ')}, not ${words.join(', ')}`);
        if (jam.lane2Pills.join() !== 'rev,undo,edit') fail(`${tag} ${scene}: lane 2 enables ${jam.lane2Pills.join(', ') || 'no pills'}, not rev, undo, edit`);
        if (jam.lane2Fx.join() !== '0,3') fail(`${tag} ${scene}: lane 2 has FX ${jam.lane2Fx.join(', ') || 'none'} engaged, not filter and delay`);
        if (jam.drawerOpen) fail(`${tag} ${scene}: the FX drawer is open`);

        // The selection: lane 3's number lights warm white, the brightest in the heads; a sounding lane's rests
        // --legend (playing, fading) and a muted one's --faint; the selected slot's
        // letter lights warm white, the other's resting --faint. Forced colours flatten that, so there one system outline marks the
        // lane (on its overlay, over the glass) and the slot.
        const sel = await page.evaluate(() => {
          const lanes = [...document.querySelectorAll('.lp-lane')];
          const look = (el) => { const cs = getComputedStyle(el); return `${cs.color} ${cs.fontWeight}`; };
          return {
            nums: lanes.map((l) => look(l.querySelector('.lp-lane__num'))),
            labels: lanes.map((l) => l.querySelector('.lp-lane__num').textContent),
            slotId: [document.querySelector('.slot--active .slot__id, .slot--active .slot__fold-id'), document.querySelector('.slot:not(.slot--active) .slot__id, .slot:not(.slot--active) .slot__fold-id')].map((el) => (el ? getComputedStyle(el).color : null)),
          };
        });
        const LIT = 'rgb(255, 243, 224) 500', ON = 'rgb(195, 200, 207) 500', MUTED = 'rgb(138, 144, 152) 500';
        const nums = [ON, ON, LIT, MUTED, ON];
        if (sel.nums.join() !== nums.join()) fail(`${tag} ${scene}: the lane numbers read ${sel.nums.join(' | ')}, not ${nums.join(' | ')}`);
        if (sel.labels.join() !== '1,2,3,4,5') fail(`${tag} ${scene}: the lane numbers are ${sel.labels.join(', ')}, not 1-5`);
        // The tempo is locked under a loop: its numeral reads --dim (1-empty holds the free side).
        const lockedBpm = await bpmLook();
        if (!lockedBpm.locked || lockedBpm.color !== lockedBpm.dim) fail(`${tag} ${scene}: the locked BPM numeral reads ${JSON.stringify(lockedBpm)} (locked, --dim)`);
        scene = '13c-jam-forced-colours';
        await page.emulateMedia({ forcedColors: 'active' });
        await page.waitForTimeout(150);
        // The lane's outline is on a generated overlay over the whole row; another lane has none.
        const forced = await page.evaluate(() => {
          const o = (el, pseudo) => {
            const cs = getComputedStyle(el, pseudo);
            return { content: cs.content, position: cs.position, inset: `${cs.top} ${cs.right} ${cs.bottom} ${cs.left}`, outline: `${cs.outlineWidth} ${cs.outlineStyle}`, z: Number(cs.zIndex) };
          };
          return { well: Number(getComputedStyle(document.querySelector('.lp-lane.is-selected .lp-lane__well')).zIndex), lane: o(document.querySelector('.lp-lane.is-selected'), '::after'), other: o(document.querySelector('.lp-lane:not(.is-selected)'), '::after'), slot: o(document.querySelector('.slot--active')) };
        });
        await shoot(scene);
        await page.emulateMedia({ forcedColors: 'none' });
        const laneOk = forced.lane.content !== 'none' && forced.lane.position === 'absolute' && forced.lane.inset === '0px 0px 0px 0px' && forced.lane.outline === '2px solid' && forced.lane.z > forced.well;
        if (!laneOk || !forced.other.outline.endsWith(' none') || forced.slot.outline !== '2px solid') fail(`${tag} ${scene}: forced colours outline the selected lane ${JSON.stringify(forced.lane)}, another ${forced.other.outline}, the selected slot ${forced.slot.outline} (an absolute overlay at 0px with 2px solid above the well's z-index ${forced.well}, none, 2px solid)`);

        // The same jam with lane 2's EDIT menu open over the lanes.
        scene = '13b-jam-edit';
        await page.getByRole('button', { name: 'Edit track 2', exact: true }).click();
        const menu = page.getByRole('dialog', { name: 'Edit track 2' });
        await menu.waitFor();
        await page.waitForTimeout(150);
        await shoot(scene);
        // Read by name: folded (under 1200 px) the menu leads with REV and UNDO (the lane's own keys there
        // are hidden), and COPY, WIDE and TRIM keep their states.
        const items = await menu.getByRole('button').evaluateAll((els) => Object.fromEntries(els.map((el) => [el.getAttribute('aria-label'), el.disabled])));
        const edits = ['Copy track 2 to the first empty track', 'Copy track 2 wide to the first empty track', 'Trim track 2'].map((n) => items[n]);
        if (edits.join() !== 'true,true,false') fail(`${tag} ${scene}: COPY, WIDE, TRIM disabled ${edits.join(', ')}, not true, true, false`);
        const folded = ['Track 2 reverse', 'Track 2 undo or redo the last overdub or trim'].filter((n) => n in items);
        if (folded.length !== (width < 1200 ? 2 : 0)) fail(`${tag} ${scene}: the menu carries ${folded.length} of REV and UNDO at ${width} px, not ${width < 1200 ? 2 : 0}`);
        await page.keyboard.press('Escape');
        await menu.waitFor({ state: 'detached' });
      }

      const dismissToasts = () => page.evaluate(async () => {
        const notify = await import('/src/notify.ts');
        for (const t of notify.toasts()) notify.dismissToast(t.id);
      });

      // The crowded slot beside a quiet one: the amp-sim live in A, B empty (input, LIVE).
      scene = '15-slots-paired';
      // a narrow row folds slot B to one plate: a press shows its line, and slot A's folds in turn
      const showSlot = async (letter) => {
        const fold = page.getByRole('button', { name: new RegExp(`^Show slot ${letter}`) });
        if (await fold.count()) await fold.click();
      };
      await showSlot('B');
      await liveKey('B', false).waitFor();
      await showSlot('A');
      await page.getByRole('button', { name: 'Live input for slot A', exact: true, pressed: true }).waitFor();
      await page.waitForTimeout(250);
      await shoot(scene);
      await checkReach();

      // The amp-sim in both slots, live: the file's editor belongs to slot A's, loaded first (D29).
      scene = '15b-slots-refused';
      await emit({ events: [laneEvent(2, lane('Playing', { length: 4 * RATE, canReverse: true }))] }); // no take: the editor opens
      await showSlot('B');
      await add('B', 'Fake Amp');
      await showSlot('B');
      await liveKey('B', true).waitFor();
      await page.locator('.slot--b .unit-err').waitFor(); // the chain's first plugin opens its editor: refused
      consume('[chain] open editor refused');
      errors.splice(0, errors.length, ...errors.filter((e) => !e.text.startsWith('[chain] open editor refused')));
      await dismissToasts();
      await page.waitForTimeout(250);
      await shoot(scene);
      await checkReach();

      for (const e of errors) fail(`${tag} ${e.scene}: console error: ${e.text.slice(0, 300)}`);
      await context.close();
    }
  }

  const order = (s) => scenes.indexOf(s.scene);
  const rows = viewports.flatMap(([w, h]) => placements.map((kbd) => {
    const cells = shots.filter((s) => s.viewport === `${w}x${h}` && s.kbd === kbd).sort((a, b) => order(a) - order(b))
      .map((s) => `<figure><a href="${s.file}"><img src="${s.file}" loading="lazy"></a><figcaption>${s.scene}</figcaption></figure>`).join('');
    return `<h2>${w}x${h}, keyboard ${kbd}</h2><div class="row">${cells}</div>`;
  })).join('\n');
  await writeFile(`${outDir}/index.html`, `<!doctype html><meta charset="utf-8"><title>BleepLoop contact sheet</title>
<style>body{background:#111;color:#ddd;font:13px system-ui;margin:16px}.row{display:flex;gap:8px;overflow-x:auto}
figure{margin:0;flex:0 0 auto}img{width:320px;border:1px solid #333;display:block}h2{font-size:14px;margin:18px 0 6px}</style>
<h1>BleepLoop contact sheet</h1><p>${new Date().toISOString()} · ${failures.length} FAIL</p>
${failures.length ? `<pre>${failures.map((f) => `FAIL ${f}`).join('\n').replace(/</g, '&lt;')}</pre>` : ''}
${rows}
`);
  console.log(`${shots.length} screenshots + index.html in ${outDir}`);
  if (failures.length) throw new Error(`${failures.length} FAIL`);
});
