// scripts/win-journey/journey.mjs: a player's way from the released v0.10.0 to the chain build and back,
// on one Windows machine with a sound device and real plugins. It writes what each stage showed
// (out/report.json, screenshots, exports, logs) and prints what differs between stages; a person judges.
//
//   node scripts/win-journey/journey.mjs --released=<app.exe> --trial=<exe> --out=<folder> [--rig=surge]

import { spawn, spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { App, hashTree, ps, sleep, stems, treeDiff, writeTone } from './app.mjs';
import { doubleClick, trialFolder } from './start-folder.mjs';

const arg = Object.fromEntries(process.argv.slice(2).map((a) => a.replace(/^--/, '').split(/=(.*)/s).slice(0, 2)));
const out = resolve(arg.out ?? 'out');
mkdirSync(out, { recursive: true });
const OLD = 'com.bleeploop.app';
const NEW = 'com.bleeploop.trial';
const local = process.env.LOCALAPPDATA;
const released = () => new App({ name: 'v0100', exe: resolve(arg.released), id: OLD, port: 9333, out, chain: false });
const HALF = `${NEW}.kopi`; // the start file's name for a copy that is not whole yet
const folder = trialFolder(resolve(out, '..', 'BleepLoop \u017elu\u0165'), existsSync(resolve(arg.trial)) ? resolve(arg.trial) : null);
const trial = () => new App({ name: 'trial', exe: join(folder, 'BleepLoop Trial.exe'), id: NEW, port: 9333, out, chain: true, start: (env) => doubleClick(folder, env) });
const trialRuns = () => ps(`@(Get-Process -Name 'BleepLoop Trial' -ErrorAction SilentlyContinue).Count`);
/** The start file while v0.10.0 is open: its window stays with its answer, and nothing else happens. */
async function refused(app, key) {
  await step(`the start file while v0.10.0 is open (${key})`, async () => {
    const made = existsSync(join(local, NEW));
    const pid = doubleClick(folder);
    await sleep(8000);
    app.desktop(`start-refused-${key}`);
    const window = ps(`@(Get-Process -Id ${pid} -ErrorAction SilentlyContinue).Count`);
    spawnSync('taskkill', ['/T', '/F', '/PID', String(pid)]);
    const got = { windowsWaiting: window, trialRuns: trialRuns(), madeACopy: existsSync(join(local, NEW)) !== made || existsSync(join(local, HALF)), v0100Answers: (await app.lanes()).length === 5 };
    if (window !== '1' || got.trialRuns !== '0' || got.madeACopy || !got.v0100Answers) throw Error(JSON.stringify(got));
    return got;
  }, app);
}

/** Two rigs: this repo's amp in A and the Organ in B; a real third-party VST3 with an editor in A, the amp in B. */
const SURGE = arg.rig === 'surge';
const MAIN = SURGE ? 'Surge XT Effects' : 'BleepLoop Amp';
const ADDED = SURGE ? 'BleepLoop Amp' : 'Surge XT Effects';

const report = { steps: [] };
const save = () => writeFileSync(join(out, 'report.json'), JSON.stringify(report, null, 1));
/** Print a line and keep it. */
const say = (line) => {
  console.log(line);
  report.steps.push(line);
  save();
};
const show = (label, value) => say(`${label}: ${JSON.stringify(value)}`);
/** One step: a failure is printed and the journey goes on. */
async function step(name, fn, app) {
  const t0 = Date.now();
  try {
    const r = await fn();
    say(`ok   ${name} (${Date.now() - t0} ms)${r === undefined ? '' : `: ${typeof r === 'string' ? r : JSON.stringify(r)}`}`);
    return r;
  } catch (e) {
    say(`FAIL ${name}: ${String(e instanceof Error ? e.message : e).split('\n').slice(0, 6).join(' | ')}`);
    if (app?.page) {
      await app.shot(`FAIL-${name.replace(/[^a-z0-9]+/gi, '-').slice(0, 40)}`);
      await app.escape().catch(() => {});
      await app.escape().catch(() => {});
    }
    return undefined;
  }
}
/** Every leaf that differs between two snapshots. */
function diff(a, b, path = '', acc = []) {
  if (a !== null && b !== null && typeof a === 'object' && typeof b === 'object') {
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) diff(a[k], b[k], path ? `${path}.${k}` : k, acc);
  } else if (a !== b) acc.push(`${path}: ${JSON.stringify(a)} -> ${JSON.stringify(b)}`);
  return acc;
}
function showDiff(label, a, b, skip = []) {
  if (!a || !b) return say(`${label}: a side is missing`);
  const d = diff(a, b).filter((l) => !skip.some((s) => l.startsWith(s)));
  say(`DIFF ${label}: ${d.length}`);
  for (const l of d) say(`     ${l.slice(0, 400)}`);
}
async function snapped(app, key) {
  await step(`snapshot ${key}`, async () => {
    report[key] = await app.snap();
    report[key].params = { A: await app.params('A').catch((e) => String(e)), B: await app.params('B').catch((e) => String(e)) };
    save();
    await app.shot(key);
    const { slots, page, glitches, badLog, pageErrors } = report[key];
    show('     slots', slots);
    show('     page', { ...page, storage: undefined });
    show('     params', report[key].params);
    show('     jam', report[key].jam);
    show('     log', { glitches, badLog, pageErrors });
    show('     update', report[key].update);
  }, app);
  return report[key];
}
async function closed(app, why) {
  await step(`close ${app.name} ${why}`, () => app.close());
}
async function exported(app, key) {
  return step(`export ${key}`, async () => {
    const said = await app.exportTo(join(out, `${key}.zip`));
    report[`stems-${key}`] = stems(join(out, `${key}.zip`));
    save();
    return { said: said.slice(0, 160), tracks: report[`stems-${key}`].tracks, other: report[`stems-${key}`].other };
  }, app);
}
/** A 1-bar take of slot A's live input on lane `i`, or of the Organ chord on slot B. */
async function takeInput(app, i) {
  return step(`take of slot A's live input on track ${i + 1}`, async () => {
    await app.showSlot('A');
    await app.setPressed('Live input for slot A', true);
    await sleep(5000); // an echo's and a delay's build-up
    const presses = await app.record(i);
    return { presses, lanes: await app.lanes() };
  }, app);
}
/** On tracks 4 and 5: slot A with its effects, without them, and slot B's organ, each exported. */
async function takes(app, key) {
  await step('FIXED 1 bar', () => app.fixedOneBar(), app);
  await takeInput(app, 3);
  await step('ECHO and REVERB off', () => app.effects(false), app);
  await takeInput(app, 4);
  await step('ECHO and REVERB on', () => app.effects(true), app);
  await stopAll(app);
  await exported(app, `${key}-takes`);
  if (SURGE) return;
  await step('clear track 5', () => app.clearLane(4), app);
  await takeChord(app, 4);
  await stopAll(app);
  await exported(app, `${key}-organ`);
}
/** A 4-bar take on track 5 over the 1-bar loop, the jam then four times as long. */
async function fourBars(app) {
  return step('a 4-bar take on track 5 over the 1-bar loop', async () => {
    if ((await app.lanes())[4] !== 'empty') await app.clearLane(4);
    const key = app.btn('Fixed take length');
    for (let k = 0; k < 3; k++) await key.press('ArrowUp');
    await app.page.evaluate(() => /** @type {HTMLElement | null} */ (document.activeElement)?.blur());
    const presses = await app.record(4, 40_000);
    return { bars: await key.locator('.k-key__v').textContent(), presses, after: await app.lanes(), glitches: app.glitches(), stalls: await app.stalls() };
  }, app);
}
/** 40 s of playing live over the loops: what the release log counted. */
async function soak(app) {
  return step('40 s live over the loops', async () => {
    await app.showSlot('A');
    await app.setPressed('Live input for slot A', true);
    await app.page.locator('button[aria-label="Play all tracks"]').click();
    const from = app.log().length;
    await sleep(40_000);
    const lines = app.log().slice(from).filter((l) => /audio glitch/.test(l));
    const sum = (re) => lines.reduce((n, l) => n + Number(l.match(re)?.[1] ?? 0), 0);
    await stopAll(app);
    await app.setPressed('Live input for slot A', false);
    return { stalls: await app.stalls(), seconds: lines.length, starves: sum(/join_starves=(\d+)/), trims: sum(/join_trims=(\d+)/), overBudget: sum(/over_budget=(\d+)/), blockP50: lines.map((l) => l.match(/p50<(\d+)/)?.[1]).join(' ') };
  }, app);
}
async function takeChord(app, i) {
  if (SURGE) return undefined; // no synth in this rig
  return step(`take of slot B's organ chord on track ${i + 1}`, async () => {
    await app.showSlot('A');
    await app.setPressed('Live input for slot A', false);
    await app.showSlot('B');
    await app.btn('Activate slot B').click();
    await app.page.evaluate(() => /** @type {HTMLElement | null} */ (document.activeElement)?.blur());
    const keys = ['a', 'd', 'g', 'k'];
    for (const k of keys) await app.page.keyboard.down(k);
    await sleep(1500);
    let presses = 0;
    try {
      presses = await app.record(i);
    } finally {
      for (const k of keys) await app.page.keyboard.up(k);
    }
    return { presses, lanes: await app.lanes() };
  }, app);
}
async function stopAll(app) {
  const stop = app.page.locator('button[aria-label="Stop all tracks"]');
  if (await stop.count()) await stop.click();
  await sleep(800);
}
async function up(app, why) {
  if (!existsSync(app.exe)) {
    say(`no exe for ${app.name}: skipped`);
    return false;
  }
  const ok = await step(`start ${app.name} ${why}`, () => app.launch());
  if (!ok) {
    app.desktop('did-not-start');
    for (const l of app.log().slice(-20)) say(`     ${l}`);
    return false;
  }
  await step('the engine opens a device', async () => (await app.waitLog(/\[engine_io\] \w+ running: /, 40)) ?? 'no device line in the log', app);
  await sleep(6000); // the scan, the rig's recall, the jam's restore
  return true;
}

// ── the signal ──────────────────────────────────────────────────────────────────────────────────
const wav = join(out, 'tone.wav');
writeTone(wav);
const player = spawn('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', 'scripts/win-journey/tone.ps1', '-Wav', wav, '-Device', 'Speakers (VB'], { stdio: ['ignore', 'pipe', 'pipe'] });
player.stdout.on('data', (d) => say(`tone: ${String(d).trim()}`));
player.stderr.on('data', (d) => say(`tone (stderr): ${String(d).trim().slice(0, 300)}`));
await sleep(5000);

// ── 3. v0.10.0: the rig ─────────────────────────────────────────────────────────────────────────
say('== v0.10.0: a player makes his rig');
let app = released();
if (!(await up(app, 'for the first time'))) {
  await app.close();
  player.kill();
  process.exit(1);
}
await app.shot('first-launch');
const devices = await step('read the devices', () => app.devices(), app);
await step('pick the input and the output', async () => {
  await app.openSettings();
  // The tone plays into the first cable; the app reads that cable and plays into the other one.
  const pick = async (label, want) => {
    const s = app.page.locator(`select[aria-label="${label}"]`);
    const opts = await s.locator('option').evaluateAll((os) => os.map((o) => ({ v: /** @type {HTMLOptionElement} */ (o).value, t: o.textContent ?? '' })));
    const hit = opts.filter((o) => o.v).find((o) => want.test(o.t)) ?? null;
    if (hit) await s.selectOption(hit.v);
    await sleep(2500);
    return hit?.t ?? 'none';
  };
  const input = await pick('Audio input device', /^CABLE Output/);
  const output = await pick('Output device', /Scream/);
  await app.closeSettings();
  return { input, output };
}, app);
show('     devices now', await app.devices().catch((e) => String(e)));

await step(`${MAIN} in slot A`, async () => {
  await app.showSlot('A');
  const src = app.page.locator('select[aria-label="Source for slot A"]');
  await app.page.waitForFunction(() => /BleepLoop Amp.*Surge XT/.test(document.querySelector('select[aria-label="Source for slot A"]')?.textContent ?? ''), undefined, { timeout: 90_000 });
  show('     sources', await src.locator('option').allTextContents());
  const key = await src.locator('option', { hasText: MAIN }).first().getAttribute('value');
  await src.selectOption(key);
  await app.page.locator('.slot--a .plate:not(.plate--empty)', { hasText: MAIN }).first().waitFor({ timeout: 30_000 });
  await sleep(4000);
}, app);
await app.shot('plugin-loaded');
if (SURGE) {
  app.desktop('plugin-loaded');
  await step('close its editor', async () => {
    const ed = app.btn('Editor for slot A');
    const open = await ed.getAttribute('aria-pressed');
    if (open === 'true') await ed.click();
    await sleep(1500);
    return `it was ${open}`;
  }, app);
}
await step('three of its parameters', async () => {
  await app.btn('Menu for slot A').click();
  await app.page.getByRole('menuitemcheckbox', { name: 'Parameters' }).click();
  await sleep(500);
  const names = SURGE ? ['Input Channel', 'Feedback/EQ Feedback', 'Output Mix'] : ['Gain', 'Treble', 'Mid'];
  for (const [i, n] of names.entries()) {
    const r = app.page.locator(`#slot-0-params input[aria-label="${n}"]`).first();
    await app.setRange(r, SURGE ? [0.3, 0.35, 0.81][i] : [8.2, 2.5, 7.1][i]);
  }
  return app.params('A');
}, app);
await app.shot('plugin-parameters');
await step("slot A's level and input", async () => {
  await app.setRange(app.page.locator('input[aria-label="Volume for slot A"]'), 0.62);
  await app.page.locator('select[aria-label="Input for slot A"]').selectOption('0');
  await sleep(500);
}, app);
await step('ECHO and REVERB on, with their values', async () => {
  const got = {};
  for (const [id, label] of [['echo', 'Echo'], ['reverb', 'Reverb']]) {
    const plate = app.btn(`Settings for input ${label}`);
    const folded = (await plate.count()) === 0;
    if (folded) await app.btn('Input effects').click();
    await app.setPressed(`Input ${label.toLowerCase()}`, true);
    if (!folded) await plate.click();
    const box = folded ? app.page.locator('#lf-infx-popover') : app.page.locator(`#lf-infx-${id}`);
    await box.waitFor({ state: 'visible' });
    for (const sel of await box.locator(`select[aria-label^="${label} "]`).all()) await sel.selectOption({ index: 2 }).catch(() => sel.selectOption({ index: 0 }));
    for (const [i, r] of (await box.locator(`input[aria-label^="${label} "]`).all()).entries()) {
      const { min, max, step: st } = await r.evaluate((e) => ({ min: Number(e.min), max: Number(e.max), step: Number(e.step) }));
      const v = min + Math.round(((max - min) * [0.37, 0.71, 0.29][i % 3]) / st) * st;
      await app.setRange(r, Number(v.toFixed(4)));
    }
    got[id] = await box.locator('input, select').evaluateAll((xs) => xs.map((x) => `${x.getAttribute('aria-label')} ${/** @type {HTMLInputElement} */ (x).value}`));
    await app.shot(`${id}-settings`);
    await app.escape();
    await sleep(300);
  }
  return got;
}, app);
await step(`${SURGE ? ADDED : 'the Organ'} in slot B, its level`, async () => {
  await app.showSlot('B');
  const src = app.page.locator('select[aria-label="Source for slot B"]');
  await src.selectOption(SURGE ? await src.locator('option', { hasText: ADDED }).first().getAttribute('value') : 'organ');
  await sleep(1500);
  await app.showSlot('B');
  await app.setRange(app.page.locator('input[aria-label="Volume for slot B"]'), 0.75);
  if (SURGE) {
    await app.btn('Menu for slot B').click();
    await app.page.getByRole('menuitemcheckbox', { name: 'Parameters' }).click();
    await sleep(500);
    await app.setRange(app.page.locator('#slot-1-params input[aria-label="Gain"]'), 3.4);
    await sleep(2000);
  }
}, app);
await step('FIXED 1 bar, master 80', async () => {
  await app.fixedOneBar();
  const m = app.page.locator('[aria-label="Master volume"]');
  for (let i = 0; i < 100 && Number(await m.getAttribute('aria-valuenow')) > 80; i++) await m.press('ArrowDown');
}, app);
await takeInput(app, 0);
await app.shot('take-1');
await takeChord(app, 1);
await step('ECHO and REVERB off', () => app.effects(false), app);
await takeInput(app, 2);
await step('ECHO and REVERB on', () => app.effects(true), app);
await step("track 3's fader", () => app.setRange(app.page.locator('input[aria-label="Track 3 volume"]'), 70), app);
await sleep(1500);
await stopAll(app);
await exported(app, 'v0100-made');
await sleep(4000); // the autosave
await snapped(app, 'made');
await closed(app, 'with the rig made');

// ── v0.10.0 again: what it brings back by itself is the measure ────────────────────────────────
say('== v0.10.0 opened again: the measure');
app = released();
if (await up(app, 'again')) {
  await snapped(app, 'old');
  await exported(app, 'v0100-old');
  await soak(app);
  await refused(app, 'first');
  await closed(app, 'before the copy');
}
showDiff('v0.10.0 made -> opened again', report.made, report.old, ['jam.records.latest.saved']);
const hashes = hashTree(join(local, OLD));
report.hashes = hashes;
say(`the released app's folder: ${Object.keys(hashes).length} files`);

// ── 4. the copy and the trial build ─────────────────────────────────────────────────────────────
say('== the trial build, started by its start file, with half a copy lying there');
rmSync(join(local, NEW), { recursive: true, force: true });
mkdirSync(join(local, HALF, 'left over'), { recursive: true });
writeFileSync(join(local, HALF, 'left over', 'x'), 'x');
writeFileSync(join(local, HALF, 'rig.json'), 'half');
app = trial();
if (await up(app, 'on the copy')) {
  await step('the copy and the page', () => {
    const own = treeDiff(Object.fromEntries(Object.entries(hashes).filter(([f]) => !f.startsWith('EBWebView/'))), hashTree(join(local, NEW), 'EBWebView'));
    app.desktop('first-start');
    const pages = ps(`Get-CimInstance Win32_Process | Where-Object { $_.Name -in 'msedge.exe', 'chrome.exe', 'firefox.exe' -and $_.CommandLine -notmatch '--type=' } | ForEach-Object { "$($_.ProcessId) $($_.CommandLine)" }`);
    for (const l of pages.split(/\r?\n/).filter(Boolean)) spawnSync('taskkill', ['/T', '/F', '/PID', l.split(' ')[0]]);
    return { halfLeft: existsSync(join(local, HALF)), leftOver: existsSync(join(local, NEW, 'left over')), outsideTheWebview: own, pages };
  }, app);
  await snapped(app, 'trial');
  showDiff('v0.10.0 -> trial', report.old, report.trial, ['slots', 'rig', 'page.toasts']);
  show('     rig.json', report.trial?.rig);
  await step("its plugin's parameters, open", async () => {
    await app.params('A', true);
    await app.shot('plugin-parameters');
    await app.escape();
  }, app);
  await exported(app, 'trial-jam');
  await step('the jam plays', async () => {
    await app.page.locator('button[aria-label="Play all tracks"]').click();
    await sleep(2500);
    return app.lanes();
  }, app);
  await stopAll(app);
  await soak(app);
  // the same playing through the new build: does it sound the same?
  await takes(app, 'trial');

  // ── 5. what a player does ───────────────────────────────────────────────────────────────────
  say('== the trial build, used');
  const unitsA = () => app.page.locator('.slot--a .unit').evaluateAll((us) => us.map((u) => `${u.getAttribute('aria-label')} [${/** @type {HTMLElement} */ (u).dataset.state}]`));
  const menu = async (name, item) => {
    await app.page.locator(`button[aria-label^="Menu for ${name} in slot A"]`).first().click();
    await app.page.locator('.slot-menu:visible').getByText(item, { exact: true }).click();
  };
  const addPlugin = async (name) => {
    const before = (await unitsA()).length;
    await app.btn("Add to slot A's chain").click();
    await sleep(500);
    await app.page.getByRole('menuitem', { name: new RegExp(`^${name}`) }).first().click();
    await app.page.waitForFunction((n) => {
      const us = [...document.querySelectorAll('.slot--a .unit')];
      return us.length > n && us.every((u) => ['seated', 'failed'].includes(/** @type {HTMLElement} */ (u).dataset.state ?? ''));
    }, before, { timeout: 60_000 });
    return unitsA();
  };
  await step('live and the loops play', async () => {
    await app.showSlot('A');
    await app.setPressed('Live input for slot A', true);
    await app.page.locator('button[aria-label="Play all tracks"]').click();
    await sleep(1500);
    return { lanes: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step(`add ${ADDED} while the loops play`, async () => {
    const units = await addPlugin(ADDED);
    await sleep(4000);
    app.desktop('effect-added');
    await app.shot('effect-added');
    return { units, lanes: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step("the third-party plugin's own window: open, close, open", async () => {
    const states = [];
    const entry = async () => {
      await app.page.locator('button[aria-label^="Menu for Surge XT Effects in slot A"]').first().click();
      return app.page.locator('.slot-menu:visible [data-key="editor"]');
    };
    for (let i = 0; i < 3; i++) {
      await (await entry()).click();
      await sleep(2500);
      states.push(await (await entry()).getAttribute('aria-checked'));
      await app.escape();
      app.desktop(`editor-${i + 1}`);
    }
    return { states, lanes: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step('move it to the front', async () => {
    const units = [];
    for (let i = 0; i < 6; i++) {
      units.push((await unitsA()).map((u) => u.split(',')[0]).join(' > '));
      if (units.at(-1).startsWith(ADDED)) break;
      await menu(ADDED, 'Move left');
      await sleep(1500);
    }
    await app.shot('effect-in-front');
    return { units, lanes: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step('remove it', async () => {
    await menu(ADDED, 'Remove');
    await app.page.waitForFunction((n) => ![...document.querySelectorAll('.slot--a .unit')].some((u) => (u.getAttribute('aria-label') ?? '').startsWith(n)), ADDED, { timeout: 20_000 });
    await sleep(1500);
    return { units: await unitsA(), lanes: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step(`turn a knob on ${MAIN}, remove it, add it again`, async () => {
    const before = await app.params('A', true);
    const knob = Object.keys(before ?? {})[1];
    const max = await app.page.locator(`.infx-pop:visible input[aria-label="${knob}"]`).first().getAttribute('max');
    await app.setRange(app.page.locator(`.infx-pop:visible input[aria-label="${knob}"]`).first(), Number(max) * 0.8);
    await app.escape();
    await sleep(2500);
    await menu(MAIN, 'Remove');
    await app.page.waitForFunction((n) => ![...document.querySelectorAll('.slot--a .unit')].some((u) => (u.getAttribute('aria-label') ?? '').startsWith(n)), MAIN, { timeout: 20_000 });
    await sleep(1000);
    await app.shot('plugin-removed');
    const units = await addPlugin(MAIN);
    await sleep(3000);
    app.desktop('plugin-back');
    const toasts = await app.toasts();
    const after = await app.params('A');
    await app.shot('plugin-back');
    return { knob, before, after, units, toasts, live: await app.pressed('Live input for slot A'), lanes: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step(`remove ${MAIN} and add it, 12 times`, async () => {
    const seen = [];
    for (let i = 0; i < 12; i++) {
      const at = app.log().length;
      await menu(MAIN, 'Remove');
      await app.page.waitForFunction((n) => ![...document.querySelectorAll('.slot--a .unit')].some((u) => (u.getAttribute('aria-label') ?? '').startsWith(n)), MAIN, { timeout: 20_000 });
      await sleep(400);
      await addPlugin(MAIN);
      await sleep(1200);
      const log = app.log().slice(at);
      const tag = await app.page.locator('.slot--a .unit-err').allTextContents();
      seen.push(log.some((l) => /editor_open slot 0: attached/.test(l)) ? 'its window opened' : (tag[0] ?? 'nothing').replace(/\d{4,}/, 'N'));
    }
    return { seen, glitches: app.glitches(), lanes: await app.lanes(), stalls: await app.stalls() };
  }, app);
  await step('dub over the jam', async () => {
    const core = app.page.locator('.lp-lane').nth(0).locator('.lp-core');
    await core.click();
    await sleep(3500);
    const during = await app.lanes();
    await core.click();
    await sleep(2500);
    return { during, after: await app.lanes(), toasts: (await app.toasts()).slice(-1), glitches: app.glitches() };
  }, app);
  await fourBars(app);
  await step('another input and a lower master', async () => {
    await app.page.locator('select[aria-label="Input for slot A"]').selectOption('1');
    const m = app.page.locator('[aria-label="Master volume"]');
    for (let i = 0; i < 100 && Number(await m.getAttribute('aria-valuenow')) > 55; i++) await m.press('ArrowDown');
    return { input: await app.page.locator('select[aria-label="Input for slot A"]').inputValue(), master: await m.getAttribute('aria-valuenow') };
  }, app);
  await stopAll(app);
  await step('Copy diagnostics', async () => {
    await app.btn('Help').click();
    await app.page.getByRole('tab', { name: 'Manual' }).click();
    await app.page.getByText('Copy diagnostics').first().click();
    await sleep(800);
    await app.escape();
    return ps('Get-Clipboard -Raw');
  }, app);
  await exported(app, 'trial-used');
  await sleep(4000);
  await snapped(app, 'used');
  await closed(app, 'after use');

  app = trial();
  if (await up(app, 'again')) {
    await snapped(app, 'reopened');
    await exported(app, 'trial-reopened');
    await closed(app, 'after reopening');
  }
  showDiff('trial as left -> opened again', report.used, report.reopened);
} else if (app.pid) {
  await app.close().catch(() => {});
}

// ── 6. back to v0.10.0 ──────────────────────────────────────────────────────────────────────────
say('== back to v0.10.0');
const before = treeDiff(hashes, hashTree(join(local, OLD)));
say(`the released app's folder since it was closed: ${before.length} files changed ${before.join(', ')}`);
// The untouched folder once more, before v0.10.0 writes in it again (stage 7).
const kept = join(out, '..', 'kept-old');
rmSync(kept, { recursive: true, force: true });
cpSync(join(local, OLD), kept, { recursive: true });
app = released();
if (await up(app, 'after the trial')) {
  await refused(app, 'later');
  await snapped(app, 'back');
  showDiff('v0.10.0 before -> after the trial', report.old, report.back);
  await exported(app, 'v0100-back');
  await takes(app, 'v0100-back');
  await step('live', async () => {
    await app.showSlot('A');
    await app.setPressed('Live input for slot A', true);
  }, app);
  await fourBars(app);
  await stopAll(app);
  await exported(app, 'v0100-back-long');
  await closed(app, 'at the end');
}

// ── 7. the upgrade in place, by another road ────────────────────────────────────────────────────
say('== the trial build on a fresh copy');
await step('the untouched folder back, the used copy away', () => {
  if (existsSync(join(local, NEW, 'logs'))) cpSync(join(local, NEW, 'logs'), join(out, 'logs-trial-used'), { recursive: true });
  if (existsSync(join(local, OLD, 'logs'))) cpSync(join(local, OLD, 'logs'), join(out, 'logs-v0100'), { recursive: true });
  for (const id of [OLD, NEW]) rmSync(join(local, id), { recursive: true, force: true });
  cpSync(kept, join(local, OLD), { recursive: true });
  return `${treeDiff(hashes, hashTree(join(local, OLD))).length} files differ from the original`;
});
app = trial();
if (await up(app, 'on a fresh copy')) {
  await snapped(app, 'fresh');
  showDiff('trial first copy -> fresh copy', report.trial, report.fresh);
  await exported(app, 'trial-fresh');
  await closed(app, 'at the end');
  say(`the released app's folder after it: ${treeDiff(hashes, hashTree(join(local, OLD))).length} files changed`);
}

const logs = join(local, NEW, 'logs');
if (existsSync(logs)) cpSync(logs, join(out, 'logs-trial'), { recursive: true });
rmSync(wav, { force: true });
player.kill();
void devices;
save();
process.exit(0);
