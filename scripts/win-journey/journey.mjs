// scripts/win-journey/journey.mjs: a player's way from the released v0.10.0 to the chain build and back,
// on one Windows machine with a sound device and real plugins. It writes what each stage showed
// (out/report.json, screenshots, exports, logs) and prints what differs between stages; a person judges.
//
//   node scripts/win-journey/journey.mjs --released=<app.exe> --trial=<exe> --out=<folder>

import { spawn } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { App, hashTree, ps, sleep, stems, treeDiff, writeTone } from './app.mjs';

const arg = Object.fromEntries(process.argv.slice(2).map((a) => a.replace(/^--/, '').split(/=(.*)/s).slice(0, 2)));
const out = resolve(arg.out ?? 'out');
mkdirSync(out, { recursive: true });
const OLD = 'com.bleeploop.app';
const NEW = 'com.bleeploop.trial';
const local = process.env.LOCALAPPDATA;
const released = () => new App({ name: 'v0100', exe: resolve(arg.released), id: OLD, port: 9333, out, chain: false });
const trial = () => new App({ name: 'trial', exe: resolve(arg.trial), id: NEW, port: 9334, out, chain: true });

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
    if (app?.page) await app.shot(`FAIL-${name.replace(/[^a-z0-9]+/gi, '-').slice(0, 40)}`);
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
    save();
    await app.shot(key);
    const { slots, page, glitches, badLog, pageErrors } = report[key];
    show('     slots', slots);
    show('     page', { ...page, storage: undefined });
    show('     jam', report[key].jam);
    show('     log', { glitches, badLog, pageErrors });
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
    return { said: said.slice(0, 120), tracks: report[`stems-${key}`].tracks, other: report[`stems-${key}`].other };
  }, app);
}
/** A 1-bar take of slot A's live input on lane `i`, or of the Organ chord on slot B. */
async function takeInput(app, i) {
  return step(`take of slot A's live input on track ${i + 1}`, async () => {
    await app.showSlot('A');
    await app.setPressed('Live input for slot A', true);
    await sleep(1500);
    await app.record(i);
    return app.lanes();
  }, app);
}
async function takeChord(app, i) {
  return step(`take of slot B's organ chord on track ${i + 1}`, async () => {
    await app.showSlot('A');
    await app.setPressed('Live input for slot A', false);
    await app.showSlot('B');
    await app.btn('Activate slot B').click();
    await app.page.evaluate(() => /** @type {HTMLElement | null} */ (document.activeElement)?.blur());
    const keys = ['a', 'd', 'g', 'k'];
    for (const k of keys) await app.page.keyboard.down(k);
    await sleep(500);
    try {
      await app.record(i);
    } finally {
      for (const k of keys) await app.page.keyboard.up(k);
    }
    return app.lanes();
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
const player = spawn('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', 'scripts/win-journey/tone.ps1', '-Wav', wav, '-Device', 'CABLE'], { stdio: ['ignore', 'pipe', 'pipe'] });
player.stdout.on('data', (d) => say(`tone: ${String(d).trim()}`));
player.stderr.on('data', (d) => say(`tone (stderr): ${String(d).trim().slice(0, 300)}`));
await sleep(5000);

// ── 3. v0.10.0: the rig ─────────────────────────────────────────────────────────────────────────
say('== v0.10.0: a player makes his rig');
let app = released();
if (!(await up(app, 'for the first time'))) {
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
  const input = await pick('Audio input device', /^CABLE Output \((?!\d+- )/);
  const output = await pick('Output device', /^CABLE (Input|In 16).*\(\d+- /);
  await app.closeSettings();
  return { input, output };
}, app);
show('     devices now', await app.devices().catch((e) => String(e)));

await step('the amp in slot A', async () => {
  await app.showSlot('A');
  const src = app.page.locator('select[aria-label="Source for slot A"]');
  await app.page.waitForFunction(() => /BleepLoop Amp/.test(document.querySelector('select[aria-label="Source for slot A"]')?.textContent ?? ''), undefined, { timeout: 90_000 });
  show('     sources', await src.locator('option').allTextContents());
  const key = await src.locator('option', { hasText: 'BleepLoop Amp' }).first().getAttribute('value');
  await src.selectOption(key);
  await app.page.locator('.slot--a .plate:not(.plate--empty)', { hasText: 'BleepLoop Amp' }).first().waitFor({ timeout: 30_000 });
  await sleep(2000);
}, app);
await app.shot('amp-loaded');
await step("the amp's Gain, Treble and Mid", async () => {
  await app.btn('Menu for slot A').click();
  await app.page.getByRole('menuitemcheckbox', { name: 'Parameters' }).click();
  await sleep(500);
  for (const [n, v] of [['Gain', 8.2], ['Treble', 2.5], ['Mid', 7.1]]) await app.setRange(app.page.locator(`#slot-0-params input[aria-label="${n}"]`), v);
  return app.page.locator('#slot-0-params input').evaluateAll((xs) => xs.map((x) => `${x.getAttribute('aria-label')} ${/** @type {HTMLInputElement} */ (x).value}`));
}, app);
await app.shot('amp-parameters');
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
await step('the Organ in slot B, its level', async () => {
  await app.showSlot('B');
  await app.page.locator('select[aria-label="Source for slot B"]').selectOption('organ');
  await sleep(1500);
  await app.showSlot('B');
  await app.setRange(app.page.locator('input[aria-label="Volume for slot B"]'), 0.75);
}, app);
await step('FIXED 1 bar, master 80', async () => {
  await app.fixedOneBar();
  const m = app.page.locator('[aria-label="Master volume"]');
  for (let i = 0; i < 100 && Number(await m.getAttribute('aria-valuenow')) > 80; i++) await m.press('ArrowDown');
}, app);
await takeInput(app, 0);
await app.shot('take-1');
await takeChord(app, 1);
await step("track 2's fader", () => app.setRange(app.page.locator('input[aria-label="Track 2 volume"]'), 70), app);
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
  await closed(app, 'before the copy');
}
showDiff('v0.10.0 made -> opened again', report.made, report.old, ['jam.records.latest.saved']);
const hashes = hashTree(join(local, OLD));
report.hashes = hashes;
say(`the released app's folder: ${Object.keys(hashes).length} files`);

// ── 4. the copy and the trial build ─────────────────────────────────────────────────────────────
const copy = () =>
  step('copy the folder', () => {
    rmSync(join(local, NEW), { recursive: true, force: true });
    cpSync(join(local, OLD), join(local, NEW), { recursive: true });
    return `${treeDiff(hashes, hashTree(join(local, NEW))).length} files differ from the original`;
  });
say('== the trial build on the copy');
await copy();
app = trial();
if (await up(app, 'on the copy')) {
  await snapped(app, 'trial');
  showDiff('v0.10.0 -> trial', report.old, report.trial, ['slots', 'rig', 'page.toasts']);
  show('     rig.json', report.trial?.rig);
  await step("the amp's parameters in the trial", async () => {
    await app.showSlot('A');
    await app.page.locator('.slot--a .unit[data-kind="plugin"] .unit__name').first().click();
    await sleep(1500);
    const got = await app.page.locator('.infx-pop:visible input[type="range"]').evaluateAll((xs) => xs.map((x) => `${x.getAttribute('aria-label')} ${/** @type {HTMLInputElement} */ (x).value}`));
    await app.shot('amp-parameters');
    await app.escape();
    return got;
  }, app);
  await exported(app, 'trial-jam');
  await step('the jam plays', async () => {
    await app.page.locator('button[aria-label="Play all tracks"]').click();
    await sleep(2500);
    return app.lanes();
  }, app);
  await stopAll(app);
  // the same playing through the new build: does it sound the same?
  await takeInput(app, 2);
  await takeChord(app, 3);
  await stopAll(app);
  await exported(app, 'trial-takes');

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
    await app.page.getByRole('menuitem', { name, exact: true }).first().click();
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
  await step('add Surge XT Effects while the loops play', async () => {
    const units = await addPlugin('Surge XT Effects');
    await sleep(4000);
    app.desktop('surge-added');
    await app.shot('surge-added');
    return { units, lanes: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step('its editor: close, open, close', async () => {
    const ed = app.btn('Editor for Surge XT Effects');
    const states = [];
    if (!(await ed.count())) return 'no editor key on the plate (compact)';
    for (let i = 0; i < 3; i++) {
      await ed.click();
      await sleep(3000);
      states.push(await ed.getAttribute('aria-pressed'));
      if (i === 0) app.desktop('surge-editor-after-1');
      if (i === 1) app.desktop('surge-editor-after-2');
    }
    if (states.at(-1) === 'true') {
      await ed.click();
      await sleep(1500);
    }
    return { states, glitches: app.glitches() };
  }, app);
  await step('move it in front of the amp', async () => {
    const units = [];
    for (let i = 0; i < 6; i++) {
      units.push((await unitsA()).map((u) => u.split(',')[0]).join(' > '));
      if (units.at(-1).startsWith('Surge')) break;
      await menu('Surge XT Effects', 'Move left');
      await sleep(1500);
    }
    await app.shot('surge-in-front');
    return { units, lanes: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step('remove it', async () => {
    await menu('Surge XT Effects', 'Remove');
    await app.page.waitForFunction(() => ![...document.querySelectorAll('.slot--a .unit')].some((u) => /Surge/.test(u.getAttribute('aria-label') ?? '')), undefined, { timeout: 20_000 });
    await sleep(1500);
    return { units: await unitsA(), lanes: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step('turn a knob on the amp, remove the amp, add it again', async () => {
    const read = async () => {
      await app.page.locator('.slot--a .unit[data-kind="plugin"] .unit__name').first().click();
      await sleep(1200);
      const got = await app.page.locator('.infx-pop:visible input[type="range"]').evaluateAll((xs) => xs.slice(0, 5).map((x) => `${x.getAttribute('aria-label')} ${/** @type {HTMLInputElement} */ (x).value}`));
      return got;
    };
    const before = await read();
    await app.setRange(app.page.locator('.infx-pop:visible input[aria-label="Bass"]'), 8);
    await app.escape();
    await sleep(2500);
    await menu('BleepLoop Amp', 'Remove');
    await app.page.waitForFunction(() => ![...document.querySelectorAll('.slot--a .unit')].some((u) => /BleepLoop Amp/.test(u.getAttribute('aria-label') ?? '')), undefined, { timeout: 20_000 });
    await sleep(1000);
    await app.shot('amp-removed');
    const units = await addPlugin('BleepLoop Amp');
    await sleep(2500);
    const toasts = await app.toasts();
    const after = await read();
    await app.escape();
    await app.shot('amp-back');
    return { before, after, units, toasts, live: await app.pressed('Live input for slot A'), lanes: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step('dub over the jam, and a new take on track 5', async () => {
    await app.page.locator('.lp-lane').nth(0).locator('.lp-core').click();
    await sleep(3500);
    const during = await app.lanes();
    await app.page.locator('.lp-lane').nth(0).locator('.lp-core').click();
    await sleep(2500);
    await app.record(4);
    return { during, after: await app.lanes(), glitches: app.glitches() };
  }, app);
  await step('another input and a lower master', async () => {
    await app.page.locator('select[aria-label="Input for slot A"]').selectOption('1');
    const m = app.page.locator('[aria-label="Master volume"]');
    for (let i = 0; i < 100 && Number(await m.getAttribute('aria-valuenow')) > 55; i++) await m.press('ArrowDown');
    return { input: await app.page.locator('select[aria-label="Input for slot A"]').inputValue(), master: await m.getAttribute('aria-valuenow') };
  }, app);
  await stopAll(app);
  await step('Copy diagnostics', async () => {
    await app.btn('Help').click();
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
  await snapped(app, 'back');
  showDiff('v0.10.0 before -> after the trial', report.old, report.back);
  await exported(app, 'v0100-back');
  await takeInput(app, 2);
  await takeChord(app, 3);
  await stopAll(app);
  await exported(app, 'v0100-back-takes');
  await closed(app, 'at the end');
}

// ── 7. the upgrade in place, by another road ────────────────────────────────────────────────────
say('== the trial build on a fresh copy');
await step('copy the untouched folder over the used one', () => {
  rmSync(join(local, NEW), { recursive: true, force: true });
  cpSync(kept, join(local, NEW), { recursive: true });
  return `${treeDiff(hashes, hashTree(join(local, NEW))).length} files differ from the original`;
});
app = trial();
if (await up(app, 'on a fresh copy')) {
  await snapped(app, 'fresh');
  showDiff('trial first copy -> fresh copy', report.trial, report.fresh);
  await exported(app, 'trial-fresh');
  await closed(app, 'at the end');
}

for (const [name, id] of [['v0100', OLD], ['trial', NEW]]) {
  const logs = join(local, id, 'logs');
  if (existsSync(logs)) cpSync(logs, join(out, `logs-${name}`), { recursive: true });
}
rmSync(wav, { force: true });
player.kill();
void devices;
save();
process.exit(0);
