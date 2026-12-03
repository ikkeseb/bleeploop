// `appimage-chain.mjs APP CHAIN_FIXTURES --migrate BASELINE [--no-legacy]`: the bundled-origin migration test.
// BASELINE is a legacy release AppImage (one built before the chain took the ordinary profile), APP the
// candidate; both run as staged copies on one private profile, driven only through WebDriver at
// `tauri://localhost` (no DEV hook, no localStorage written by the runner):
//   M0  the baseline on a fresh profile, no chain switch: its build label (About, Copy diagnostics) and the
//       transport levels the sound checks assume (master 50 %, click 0);
//   M1  the legacy setup built through the baseline's own UI: slot A's picker → LF Test Gain (CLAP), its own
//       editor clicked by XTEST to GAIN 1.5, the slot's volume to 0.8 by its keys, the input ECHO send on
//       at 1/16 with feedback 0 (both moved off their defaults); slot B's picker → Organ. After the exit the
//       runner reads back what the old UI stored: its localStorage on disk and the slot tone;
//   M2  the baseline's clean exit: `tauri_localhost_0.localstorage` exists, no rig.json;
//   U   the candidate's first launch with BLEEPLOOP_TEST_CHAIN=1 on that profile: rig.json holds the
//       upgrade (slot A [LF Test Gain, ECHO] at volume 0.8, the ECHO's values migrated; slot B [SYNTH Organ]),
//       the gain's unit tone at 1.5, the plates and slot A's fader show it, the pulse through the gain and
//       ECHO is the exact prediction (0.1 × 1.5 × 0.8 × master, the echo at half 125 ms later), a key plays
//       the Organ in slot B, and the legacy keys are still stored;
//   LOCK a second launch of the candidate on the profile is refused (`single_instance_linux.rs`);
//   R   one reopen: the same units under the same ids, the same record, tone and sound.
// --no-legacy (the control) skips M1: exactly the upgrade checks below fail.
import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { swings } from './chain-sources.mjs';
import { toneGain } from './chain-signal-check.mjs';

/** The checks that need the legacy setup; `--no-legacy` must fail exactly these. */
const UPGRADE = ['U.record', 'U.tone', 'U.plates', 'U.fader', 'U.sound.ch1', 'U.sound.ch2', 'U.organ', 'U.organ-pitch', 'U.keys-kept',
  'R.plates', 'R.record', 'R.tone', 'R.sound.ch1', 'R.sound.ch2', 'R.organ'];
export const MIGRATE_CONTROLS = { '--no-legacy': UPGRADE };

const GAIN_ID = 'dev.bleeploop.test-gain';
const LEVEL = 0.8;
/** The ECHO send as the legacy setup leaves it: on, time 1/16 (index 3, from 1/4), feedback 0 (from 0.4),
 * level at its default 0.5. */
const ECHO = { echoFeedback: 0, echoLevel: 0.5, echoTime: 3 };
/** `SYNTHS` order (src/ui/state/instruments.ts): Organ is the fifth. */
const ORGAN = 4;
const C4 = 440 * 2 ** ((60 - 69) / 12);
/** The legacy keys the old UI must have stored, and the candidate must keep (unit contract §6). */
const LEGACY_KEYS = (home) => ({
  'lf.inputSend.echo': '1', 'lf.inputSend.echoTime': '3', 'lf.inputSend.echoFeedback': '0', 'lf.slotSource.1': 'organ',
  'lf.rigRecall': (v) => { try { const r = JSON.parse(v); return r?.[0]?.format === 'clap' && r[0].id === GAIN_ID && r[0].path === join(home, '.clap/LfTestGain.clap') && r[1] === null; } catch { return false; } },
  'lf.pluginGain.0.*': (v) => Number(v) === LEVEL,
  'lf.masterVolume': '0.5',
});

export async function migrate(api) {
  const { record, step, launchApp, closeApp, log, until, sleep, attr, byLabel, blur, dismiss, held, capture, waveform, silent, sounding, KEYS } = api;
  const { paths, home, baseline, app, control, rig, PULSE, MASTER, EDITOR, EDITOR_GAIN } = api;
  const wd = () => api.wd;
  const exec = (script, args) => wd().exec(script, args);
  const storageFile = paths.storage;
  const json = JSON.stringify;

  /** Every `lf.*` key of the profile's WebKit localStorage, read from its SQLite file (read-only). */
  const storageOnDisk = () => {
    if (!existsSync(storageFile)) return null;
    const out = execFileSync('sqlite3', ['-readonly', storageFile, "select key || char(9) || hex(value) from ItemTable where key like 'lf.%'"], { encoding: 'utf8' });
    return Object.fromEntries(out.split('\n').filter(Boolean).map((l) => { const [k, hex] = l.split('\t'); return [k, Buffer.from(hex, 'hex').toString('utf16le')]; }));
  };
  /** Each expected legacy key in `storage` (a `*` key: any key with that prefix), the ones that differ. */
  const legacyMisses = (storage) => Object.entries(LEGACY_KEYS(home)).flatMap(([key, want]) => {
    const keys = key.endsWith('*') ? Object.keys(storage ?? {}).filter((k) => k.startsWith(key.slice(0, -1))) : [key];
    const ok = keys.length > 0 && keys.every((k) => (typeof want === 'function' ? want(storage?.[k] ?? '') : storage?.[k] === want));
    return ok ? [] : [`${key}=${json(keys.map((k) => storage?.[k] ?? null))}`];
  });
  const tone = (file) => { try { return existsSync(file) ? toneGain(readFileSync(file)) : 'no file'; } catch (e) { return e.message; } };
  /** A unit's tone: `unit-<id>.tone`, else its pin `unit-<id>.pin` (the tone it started from, `tone.rs`): the
   * file it reads and its GAIN. */
  const unitTone = (id) => {
    const file = [`unit-${id}.tone`, `unit-${id}.pin`].find((f) => existsSync(join(paths.tones, f)));
    return file ? { file, gain: tone(join(paths.tones, file)) } : { file: `no unit-${id}.tone or .pin`, gain: null };
  };
  const tones = () => (existsSync(paths.tones) ? readdirSync(paths.tones) : []);
  /** A slot's plates in the chain's line. */
  const platesOf = (letter) => exec(`return [...document.querySelectorAll('.slot--${letter} .unit')].map((e) => ({ kind: e.dataset.kind, id: Number(e.dataset.unit),
    state: e.dataset.state, name: e.querySelector('.plate__name')?.textContent.trim() ?? null }))`);
  /** The `n`th (from 1) element matching `css`, found and clicked; found again while the page re-renders it
   * under the click (a restoring chain does: WebDriver's "stale element reference"). */
  const clickNth = async (css, n = 1) => {
    for (let i = 0; ; i++) {
      try {
        const found = (await wd().findAll(css))[n - 1];
        if (!found) throw new Error(`no such element: ${css} #${n}`);
        return await wd().click(found);
      } catch (error) {
        if (i >= 10 || !/stale element|no such element/.test(error.message)) throw error;
        await sleep(100);
      }
    }
  };
  /** Slot `letter`'s line shown (a narrow row folds the other slot into a "Show slot" button). */
  const showSlot = async (letter) => {
    if (await exec(`return !!document.querySelector('.slot--${letter.toLowerCase()} .slot__line .slot__id')`)) return;
    // The fold button can go between this look and the click (the restoring row re-renders): a line that
    // shows by then needs no click.
    if (await exec(`return !!document.querySelector('[aria-label^="Show slot ${letter}"]')`)) {
      await clickNth(`[aria-label^="Show slot ${letter}"]`).catch(async (error) => {
        if (!(await exec(`return !!document.querySelector('.slot--${letter.toLowerCase()} .slot__line .slot__id')`))) throw error;
      });
    }
  };
  /** An option of the `<select>` labelled `label`, clicked (WebDriver selects it and fires its change). */
  const pick = async (label, match) => {
    const index = await until(`the ${label} option`, async () => (await exec(`const s = document.querySelector('select[aria-label="${label}"]');
      return s ? [...s.options].findIndex((o) => (${match})(o)) + 1 : 0`)) || null, 30000);
    await clickNth(`select[aria-label="${label}"] option`, index);
  };
  const live = async (letter, on) => {
    const label = `Live input for slot ${letter}`;
    if ((await attr(label, 'aria-pressed')) !== String(on)) await wd().click(await byLabel(label));
    await until(`slot ${letter} LIVE ${on}`, async () => (await attr(label, 'aria-pressed')) === String(on), 3000);
  };
  const volumeOf = (letter) => exec('return document.querySelector(`input[aria-label="Volume for slot ${arguments[0]}"]`)?.value ?? null', [letter]);
  /** The pulse through G (1.5) and ECHO at slot A's volume: checkSignal's echo-only prediction against the
   * dry pulse at 0.1 × master (P1 measures it exact on the same rig). */
  const DRY = [PULSE * MASTER, PULSE * MASTER];
  const throughGainAndEcho = async (id, tag) => {
    await live('A', true);
    waveform(id, `the pulse through LF Test Gain at ${EDITOR_GAIN} and the ECHO, at volume ${LEVEL}: the exact waveform`, capture(tag), 'ring-bypassed', EDITOR_GAIN * LEVEL, [...DRY]);
  };
  /** A key on slot B's Organ: slot A's input off (its pulse would sound too), slot B chosen as a player
   * chooses it, the keyboard shown; sounding while held, its strongest partial on C4's harmonic series. */
  const organ = async (id, tag, withPitch) => {
    await live('A', false);
    await showSlot('B');
    await clickNth((await exec('return !!document.querySelector(\'[aria-label="Activate slot B"]\')')) ? '[aria-label="Activate slot B"]' : '.slot--b');
    if (!(await exec('return !!document.querySelector(".kb__keys")'))) {
      await wd().click(await wd().find('.tool--kbd'));
      await until('the on-screen keyboard', () => exec('return !!document.querySelector(".kb__keys")'), 5000);
    }
    const note = await held(async () => sounding(id, 'a key (KeyA) plays slot B\'s Organ on both channels', capture(tag)));
    if (withPitch) {
      const w = note.s.map(swings);
      const f = note.s.map(api.peakHz);
      const harmonic = f.map((v) => v / C4);
      record(`${id}-pitch`, "it is a note on C4's harmonic series (the Organ's strongest partial), swinging both ways",
        harmonic.every((h) => Math.round(h) >= 1 && Math.abs(h / Math.round(h) - 1) < 0.01) && w.every((x) => x.ok),
        `strongest partial ${harmonic.map((h, ch) => `ch ${ch + 1} ${f[ch].toFixed(2)} Hz = ${h.toFixed(3)} × C4`).join(', ')}; ${w.map((x) => x.detail).join('; ')}`);
      await sleep(1500);
      silent(`${id}-release`, 'silence 1.5 s after the release', capture(`${tag}-released`));
    }
  };
  /** What the candidate's launch shows of the upgrade: its record's units and the plates. */
  let upgrade = null;

  // ── M0: the baseline, fresh profile, no chain switch ──────────────────────────────────────────────────
  record('M0.appimage', 'BASELINE is an AppImage (type 2)', baseline.appimage, `${baseline.source}, sha256 ${baseline.sha256}`);
  await launchApp('baseline', { binary: baseline.path, chain: false, ready: '.slot--a' });
  if (!wd()) throw new Error('no session on the baseline');
  await step('M0', 'the baseline', async () => {
    const page = await exec('return { origin: location.origin, lf: typeof window.__lf, chain: window.__LF_TEST_CHAIN__ === true }');
    const { label, copied } = await api.buildLabel();
    log(`BASELINE build label: ${label}`);
    record('M0.identity', 'the baseline: a release build at tauri://localhost with no chain switch, its About label recorded',
      page.origin === 'tauri://localhost' && page.lf === 'undefined' && !page.chain && api.LABEL.test(label) && copied.split('\n')[0] === `${label} (release build)`,
      `${json(page)}; About ${json(label)}; diagnostics ${json(copied.split('\n')[0])}`);
    const levels = await api.transportLevels();
    record('M0.levels', 'the master at 50 % and the click at 0 through the transport\'s own knobs', levels.masterOk && levels.clickOk, `${levels.master}; ${levels.click}`);
  });

  // ── M1: the legacy setup through the old binary's own UI ──────────────────────────────────────────────
  if (control === '--no-legacy') log('negative control: no legacy setup built (M1 skipped)');
  else {
    await step('M1', 'the legacy setup', async () => {
      // Slot A: LF Test Gain from its picker. A fresh pick of an effect goes live and opens its editor itself.
      await showSlot('A');
      await pick('Source for slot A', `(o) => { try { const [f, , id] = JSON.parse(o.value); return f === 'clap' && id === '${GAIN_ID}'; } catch { return false; } }`);
      await until('LF Test Gain loaded in slot A', () => exec('return !!document.querySelector(\'[aria-label="Editor for slot A"]\')'), 20000);
      const opened = await until("the gain's editor open", async () => ((await attr('Editor for slot A', 'aria-pressed')) === 'true' ? 'true' : null), 10000).catch(() => attr('Editor for slot A', 'aria-pressed'));
      const slider = '[aria-label="Parameters for slot A"] input[aria-label="Gain"]';
      const before = await until('the gain drawer', () => exec(`return document.querySelector('${slider}')?.value ?? null`), 5000);
      let clicked;
      try {
        clicked = execFileSync(api.click, [EDITOR.width, EDITOR.height, EDITOR.x].map(String), { env: rig.env, timeout: 8000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
      } catch (e) {
        clicked = `click failed: ${e.stderr?.toString().trim() ?? e.message}`;
      }
      const after = await until(`the drawer at ${EDITOR_GAIN}`, async () => { const v = await exec(`return document.querySelector('${slider}')?.value ?? null`); return Number(v) === EDITOR_GAIN && v; }, 3000)
        .catch(() => exec(`return document.querySelector('${slider}')?.value ?? null`));
      // The editor closed as a player closes it: its slot menu's Editor entry.
      await wd().click(await byLabel('Menu for slot A'));
      const item = await until('the Editor item', async () => (await exec('return [...document.querySelectorAll(\'[role="menuitemcheckbox"]\')].findIndex((e) => e.textContent.trim() === "Editor") + 1')) || null, 5000);
      await wd().click((await wd().findAll('[role="menuitemcheckbox"]'))[item - 1]);
      const closed = await until('the editor closed', async () => ((await attr('Editor for slot A', 'aria-pressed')) === 'false' ? 'false' : null), 5000).catch(() => attr('Editor for slot A', 'aria-pressed'));
      record('M1.gain', `LF Test Gain picked in slot A, its editor opened by the pick, clicked by XTEST to GAIN ${EDITOR_GAIN} (the drawer follows), closed from its menu`,
        opened === 'true' && clicked.startsWith('Clicked') && Number(after) === EDITOR_GAIN && Number(before) !== EDITOR_GAIN && closed === 'false',
        `editor ${opened} after the pick; ${clicked}; drawer ${before} → ${after}; editor ${closed} after its menu item`);
      // Slot A's volume to 0.8 by its own keys (the range steps 0.01).
      const volume = await byLabel('Volume for slot A');
      for (let i = 0; i < 160 && Math.abs(Number(await volumeOf('A')) - LEVEL) > 1e-9; i++) await wd().sendKeys(volume, Number(await volumeOf('A')) > LEVEL ? KEYS.arrowDown : KEYS.arrowUp);
      const level = await volumeOf('A');
      record('M1.level', `slot A's volume at ${LEVEL} by its keys`, Number(level) === LEVEL, `Volume for slot A reads ${level}`);
      await blur();
      // The input ECHO send: on, time 1/16, feedback 0, from its plate (or the folded IN FX plate's popover).
      if (!(await exec('return !!document.querySelector(\'[aria-label="Input echo"]\')?.offsetParent'))) await wd().click(await byLabel('Input effects'));
      await until('the ECHO lamp', () => exec('return !!document.querySelector(\'[aria-label="Input echo"]\')?.offsetParent'), 3000);
      if ((await attr('Input echo', 'aria-pressed')) !== 'true') await wd().click(await byLabel('Input echo'));
      await until('the ECHO send on', async () => (await attr('Input echo', 'aria-pressed')) === 'true', 3000);
      if (!(await exec('return !!document.querySelector(\'[aria-label="Echo time"]\')'))) await wd().click(await byLabel('Settings for input Echo'));
      await pick('Echo time', '(o) => o.textContent.trim() === "1/16"');
      await wd().sendKeys(await byLabel('Echo fbk'), KEYS.home);
      await sleep(150);
      const echo = await exec(`const q = (l) => document.querySelector('[aria-label="' + l + '"]'); const t = q('Echo time');
        return { on: q('Input echo')?.getAttribute('aria-pressed'), time: t.value + ' (' + t.selectedOptions[0]?.textContent.trim() + ')', feedback: q('Echo fbk')?.value, level: q('Echo level')?.value }`);
      await dismiss('#lf-infx-echo, #lf-infx-popover');
      await blur();
      record('M1.echo', 'the input ECHO send on at 1/16 with feedback 0 (its level at the default 0.5), read from its own controls',
        echo.on === 'true' && echo.time === '3 (1/16)' && Number(echo.feedback) === 0 && Number(echo.level) === 0.5, json(echo));
      // Slot B: Organ from its picker.
      await showSlot('B');
      await pick('Source for slot B', '(o) => o.value === "organ"');
      const organSet = await until('slot B playing the Organ', () => exec('return document.querySelector(\'select[aria-label="Source for slot B"]\')?.value === "organ"'), 10000).catch(() => false);
      record('M1.organ', 'slot B\'s picker on Organ', organSet === true, `slot B source ${await exec('return document.querySelector(\'select[aria-label="Source for slot B"]\')?.value ?? null')}`);
      await api.shot('m1-legacy-setup');
    });
  }

  // ── M2: the baseline's clean exit; what the old UI stored ─────────────────────────────────────────────
  await step('M2', 'the baseline\'s exit', async () => {
    // The legacy app holds no rig.lock: its profile lock is the single-instance lock.
    const closed = await closeApp({ lock: paths.instanceLock });
    record('M2.close', 'the baseline exits cleanly through app_confirm_close', closed.ok, closed.detail);
    record('M2.storage', 'the profile holds tauri_localhost_0.localstorage and no rig.json (nor rig.dev.json)',
      existsSync(storageFile) && !existsSync(paths.record) && !existsSync(paths.devRecord), `localstorage ${existsSync(storageFile)}, rig.json ${existsSync(paths.record)}, rig.dev.json ${existsSync(paths.devRecord)}`);
    if (control !== '--no-legacy') {
      const stored = storageOnDisk();
      log(`the baseline's lf.* keys on disk: ${json(stored)}`);
      const misses = legacyMisses(stored);
      record('M1.stored', "the old UI stored each non-default value (its localStorage on disk after the exit): the recall, the volume, the ECHO send, Organ, the master",
        misses.length === 0, misses.length ? `missing or different: ${misses.join('; ')}` : json(Object.fromEntries(Object.entries(stored).filter(([k]) => /rigRecall|pluginGain|inputSend\.echo|slotSource|masterVolume/.test(k)))));
      const slot0 = tones().find((f) => /^slot0-[0-9a-f]{16}\.tone$/.test(f));
      const gain = slot0 ? tone(join(paths.tones, slot0)) : 'no slot0 tone';
      record('M1.tone', `slot A's tone on disk (slot0-*.tone) holds GAIN ${EDITOR_GAIN}`, gain === EDITOR_GAIN, `${tones().join(', ') || 'no tones'}: ${gain}`);
    }
  });

  // ── U: the candidate's first launch on that profile ───────────────────────────────────────────────────
  await launchApp('candidate', { ready: '.slot--a' });
  if (!wd()) throw new Error('no session on the candidate');
  await step('U', 'the upgrade', async () => {
    const page = await exec('return { origin: location.origin, lf: typeof window.__lf, chain: window.__LF_TEST_CHAIN__ === true }');
    const { label } = await api.buildLabel();
    log(`candidate build label: ${label}`);
    record('C.identity', 'the candidate: a release build at tauri://localhost, its About label recorded', page.origin === 'tauri://localhost' && page.lf === 'undefined' && api.LABEL.test(label),
      `${json(page)}; About ${json(label)}; APP sha256 ${app.sha256}`);
    record('C.chain', 'the chain switch reached the candidate\'s page', page.chain, json(page));
    const shape = (r) => {
      const [a, b] = r?.slots ?? [];
      const [g, e] = a?.units ?? [];
      const s = b?.units?.[0];
      return { a: a?.units?.map((u) => u.kind), b: b?.units?.map((u) => u.kind), g, e, s, aVolume: a?.volume, pending: (r?.slots ?? []).some((x) => x.pending?.length) };
    };
    const good = (r) => {
      const x = shape(r);
      return json(x.a) === json(['plugin', 'echo']) && json(x.b) === json(['synth']) && x.g.plugin?.format === 'clap' && x.g.plugin.id === GAIN_ID &&
        x.g.plugin.path === join(home, '.clap/LfTestGain.clap') && x.g.bypass === false && json(x.e.params) === json(ECHO) && x.e.bypass === false &&
        x.s.params?.instrument === ORGAN && x.s.bypass === false && x.aVolume === LEVEL && !x.pending;
    };
    const written = await until('rig.json written with the upgrade', () => good(api.readRecord()) && api.readRecord(), 15000).catch(() => api.readRecord());
    record('U.record', `the first launch writes rig.json with the upgrade: slot A [LF Test Gain, ECHO ${json(ECHO)}] at volume ${LEVEL}, slot B [SYNTH Organ]`,
      good(written), json(written));
    const [g, e] = written?.slots?.[0]?.units ?? [];
    const s = written?.slots?.[1]?.units?.[0];
    upgrade = { ids: [g?.id, e?.id, s?.id], record: written };
    const gTone = g?.id ? unitTone(g.id) : { file: 'no unit', gain: null };
    record('U.tone', `LF Test Gain's unit reads its legacy tone: GAIN ${EDITOR_GAIN}`, gTone.gain === EDITOR_GAIN, `${gTone.file}: ${gTone.gain}; tones ${tones().join(', ')}`);
    const seated = (letter, n) => until(`slot ${letter}'s ${n} plate(s) seated`, async () => { const p = await platesOf(letter); return p.length === n && p.every((x) => x.state === 'seated') && p; }, 15000).catch(() => platesOf(letter));
    await showSlot('A');
    const a = await seated('a', 2);
    await showSlot('B');
    const b = await seated('b', 1);
    record('U.plates', 'the plates show it: slot A [LF Test Gain, ECHO], slot B [Organ], under the record\'s ids',
      json(a.map((p) => [p.kind, p.id])) === json([['plugin', g?.id], ['echo', e?.id]]) && a[0].name === 'LF Test Gain' && json(b.map((p) => [p.kind, p.id])) === json([['synth', s?.id]]) && /Organ/.test(b[0].name ?? ''),
      `A ${json(a)}; B ${json(b)}`);
    await showSlot('A');
    const fader = await volumeOf('A');
    record('U.fader', `slot A's fader reads ${LEVEL}`, Number(fader) === LEVEL, `Volume for slot A ${fader}`);
    await throughGainAndEcho('U.sound', 'u-gain-echo');
    await organ('U.organ', 'u-organ', true);
    const kept = await exec('return Object.fromEntries(Object.keys(localStorage).filter((k) => k.startsWith("lf.")).map((k) => [k, localStorage.getItem(k)]))');
    const misses = legacyMisses(kept);
    record('U.keys-kept', 'the legacy keys are still stored after the upgrade (kept one release)', misses.length === 0, misses.length ? `missing or different: ${misses.join('; ')}` : 'all present');
  });

  // ── LOCK: a second launch on the profile is refused ───────────────────────────────────────────────────
  await step('LOCK', 'a second launch', async () => {
    const first = api.current?.pid;
    const child = api.leader('second-launch', app.path, [], { ...rig.env, BLEEPLOOP_TEST_CHAIN: '1' });
    const session = api.sessions.at(-1);
    for (const end = Date.now() + 15000; Date.now() < end && child.exitCode === null && child.signalCode === null;) await sleep(100);
    const out = existsSync(join(api.run, 'second-launch.log')) ? readFileSync(join(api.run, 'second-launch.log'), 'utf8').trim() : '';
    const status = child.exitCode ?? child.signalCode ?? 'still running after 15 s';
    const left = await api.endSession(session);
    record('LOCK.refused', 'a second launch of the candidate on the profile is refused and exits, the first app still running',
      status === 0 && /already running for this profile/.test(out) && api.alive(first) && !left.length,
      `exit ${status}; output ${json(out.split('\n').slice(-3))}; first app ${first} alive ${api.alive(first)}; its session left ${left.join(',') || 'none'}`);
  });
  await step('C', 'the candidate\'s exit', async () => {
    const closed = await closeApp();
    record('C.close', 'the candidate exits cleanly through app_confirm_close', closed.ok, closed.detail);
  });

  // ── R: one reopen ─────────────────────────────────────────────────────────────────────────────────────
  await launchApp('reopen', { ready: '.slot--a' });
  if (!wd()) throw new Error('no session on the reopen');
  await step('R', 'the reopen', async () => {
    const want = upgrade?.ids ?? [];
    const restored = (letter, n) => until(`slot ${letter}'s ${n} plate(s) seated`, async () => { const p = await platesOf(letter); return p.length === n && p.every((x) => x.state === 'seated') && p; }, 15000).catch(() => platesOf(letter));
    await showSlot('A');
    const a = await restored('a', 2);
    await showSlot('B');
    const b = await restored('b', 1);
    record('R.plates', 'the reopen shows the same units under the same ids: slot A [LF Test Gain, ECHO], slot B [Organ]',
      want.length === 3 && want.every(Boolean) && json([...a, ...b].map((p) => [p.kind, p.id])) === json([['plugin', want[0]], ['echo', want[1]], ['synth', want[2]]]),
      `upgrade ${json(want)}; now A ${json(a.map((p) => [p.kind, p.id]))}, B ${json(b.map((p) => [p.kind, p.id]))}`);
    const now = api.readRecord();
    record('R.record', 'rig.json after the reopen is the upgrade\'s record', upgrade?.record?.slots?.[0]?.units?.length === 2 && json(now) === json(upgrade.record), json(now));
    const gTone = want[0] ? unitTone(want[0]) : { file: 'no unit', gain: null };
    record('R.tone', `LF Test Gain's unit still reads GAIN ${EDITOR_GAIN} from its tone`, gTone.gain === EDITOR_GAIN, `${gTone.file}: ${gTone.gain}; tones ${tones().join(', ')}`);
    await showSlot('A');
    await throughGainAndEcho('R.sound', 'r-gain-echo');
    await organ('R.organ', 'r-organ', false);
  });
  if (wd()) {
    const closed = await closeApp();
    record('L.end', 'the reopen ends cleanly through app_confirm_close', closed.ok, closed.detail);
  }
}
