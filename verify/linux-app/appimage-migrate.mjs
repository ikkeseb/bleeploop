// `appimage-chain.mjs APP CHAIN_FIXTURES --migrate BASELINE [--no-legacy]`: the bundled-origin migration test.
// BASELINE is a legacy release AppImage (one built before the chain took the ordinary profile), APP the
// candidate; both run as staged copies on one private profile, driven only through WebDriver at
// `tauri://localhost` (no DEV hook, no localStorage written by the runner):
//   M0  the baseline on a fresh profile, BLEEPLOOP_TEST_CHAIN=0 (a baseline old enough is legacy anyway; builds since the switch went ignore it and are no baseline): the release identity both binaries must show
//       (`releaseIdentity`: About, Copy diagnostics' "(release build)") and the transport levels the sound
//       checks assume (master 50 %, click 0);
//   M1  the legacy setup built through the baseline's own UI: slot A's picker → LF Test Gain (CLAP), its own
//       editor clicked by XTEST to GAIN 1.5, the slot's volume to 0.8 by its keys, the input ECHO send on
//       at 1/16 with feedback 0 (both moved off their defaults); slot B's picker → Organ, and a key on it
//       captured: the Organ reference the upgrade's note is compared with (a Lead scores 0.62 against it).
//       After the exit the runner reads back what the old UI stored: its localStorage on disk (the snapshot
//       the candidate must keep) and the slot tone;
//   M2  the baseline's clean exit: `tauri_localhost_0.localstorage` exists, no rig.json;
//   U   the candidate's first launch on that profile, as a player's (the chain is its default) (`--commit` names its
//       commit): rig.json holds the upgrade (slot A [LF Test Gain, ECHO] at volume 0.8, the ECHO's values
//       migrated; slot B [SYNTH Organ]), the gain's unit tone (or its pin) at 1.5, the plates (seated, by
//       name) and slot A's fader show it, the pulse through the gain and ECHO is the exact prediction (0.1 ×
//       1.5 × 0.8 × master, the echo's own level at half 125 ms later), a key on slot B plays the baseline's
//       Organ (its spectrum against the reference), and every migration-relevant legacy key is still stored
//       as the baseline left it, in the page and again on disk after the candidate's exit;
//   LOCK a second launch of the candidate on the profile is refused (`single_instance_linux.rs`);
//   R   one reopen: the same units under the same ids and names, seated, the same record, tone, fader and
//       sound, and the Organ's note the upgrade's.
// --no-legacy (the control) skips M1: exactly the upgrade checks below fail.
import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { SAME_INSTRUMENT, channels, rms, similarity, spectrum, swings } from './chain-sources.mjs';
import { toneGain } from './chain-signal-check.mjs';

/** The checks that need the legacy setup; `--no-legacy` must fail exactly these. */
const UPGRADE = ['U.record', 'U.tone', 'U.plates', 'U.fader', 'U.sound.ch1', 'U.sound.ch2', 'U.organ', 'U.organ-pitch', 'U.keys-kept', 'C.keys-kept',
  'R.plates', 'R.record', 'R.tone', 'R.fader', 'R.sound.ch1', 'R.sound.ch2', 'R.organ'];
export const MIGRATE_CONTROLS = { '--no-legacy': UPGRADE };
/** Every check id a migration run reports (`appimage-chain.mjs` fails a run that misses one); `--no-legacy`
 * skips M1's. */
const LEGACY_SETUP = ['M1.gain', 'M1.level', 'M1.echo', 'M1.organ', 'M1.organ-ref', 'M1.stored', 'M1.tone'];
export const MIGRATE_EXPECTED = (control) => [
  'APP.appimage', 'M0.appimage', 'L.session-baseline', 'L.page-baseline', 'M0.identity', 'M0.levels', ...(control === '--no-legacy' ? [] : LEGACY_SETUP),
  'M2.close', 'M2.storage', 'L.session-candidate', 'L.page-candidate', 'C.identity', 'C.chain', 'U.record', 'U.tone', 'U.plates', 'U.fader',
  'U.sound.ch1', 'U.sound.ch2', 'U.organ', 'U.organ-pitch', 'U.organ-release', 'U.keys-kept', 'LOCK.refused', 'C.close', 'C.keys-kept',
  'L.session-reopen', 'L.page-reopen', 'R.plates', 'R.record', 'R.tone', 'R.fader', 'R.sound.ch1', 'R.sound.ch2', 'R.organ', 'L.end'];

const GAIN_ID = 'dev.bleeploop.test-gain';
const LEVEL = 0.8;
/** The ECHO send as the legacy setup leaves it: on, time 1/16 (index 3, from 1/4), feedback 0 (from 0.4),
 * level at its default 0.5. */
const ECHO = { echoFeedback: 0, echoLevel: 0.5, echoTime: 3 };
/** `SYNTHS` order (src/ui/state/instruments.ts): Organ is the fifth. */
const ORGAN = 4;
const C4 = 440 * 2 ** ((60 - 69) / 12);
/** The legacy keys the old UI must have stored for this setup, and the candidate must keep (unit contract
 * §6), the plugin gain under its exact key (`lf.pluginGain.<slot>.<JSON [format, path, id]>`). */
const LEGACY_KEYS = (home) => ({
  'lf.inputSend.echo': '1', 'lf.inputSend.echoTime': '3', 'lf.inputSend.echoFeedback': '0', 'lf.inputSend.echoLevel': '0.5',
  'lf.slotSource.0': 'off', 'lf.slotSource.1': 'organ',
  'lf.rigRecall': (v) => { try { const r = JSON.parse(v); return r?.[0]?.format === 'clap' && r[0].id === GAIN_ID && r[0].path === join(home, '.clap/LfTestGain.clap') && r[1] === null; } catch { return false; } },
  [`lf.pluginGain.0.${JSON.stringify(['clap', join(home, '.clap/LfTestGain.clap'), GAIN_ID])}`]: (v) => Number(v) === LEVEL,
  'lf.masterVolume': '0.5',
});
/** The keys the upgrade reads (`instrument.ts`, `rig-record.ts`, `rig-recall.ts`; unit contract §6): each
 * one the baseline stored must still hold the baseline's value. */
const MIGRATION_KEY = /^lf\.(rigRecall|rigRecallInFlight|pluginGain\..+|inputSend\..+|slotSource\..+|synthGain\..+|slotInputGain\..+|guitarFirst|masterVolume)$/;

export async function migrate(api) {
  const { record, step, launchApp, closeApp, log, until, sleep, attr, byLabel, blur, dismiss, held, capture, waveform, silent, KEYS } = api;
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
  /** Each expected legacy key in `storage` that is missing or differs. */
  const legacyMisses = (storage) => Object.entries(LEGACY_KEYS(home)).flatMap(([key, want]) => {
    const v = storage?.[key];
    const ok = v !== undefined && (typeof want === 'function' ? want(v) : v === want);
    return ok ? [] : [`${key}=${json(v ?? null)}`];
  });
  /** The baseline's own on-disk `lf.*` keys after its exit (M2): what the candidate must keep. */
  let snapshot = null;
  /** Whether `storage` keeps the legacy setup: every expected legacy key, and every migration-relevant key
   * of the baseline's snapshot at the baseline's value (an expected key's miss named once). */
  const kept = (storage) => {
    const relevant = Object.keys(snapshot ?? {}).filter((k) => MIGRATION_KEY.test(k));
    const misses = [...legacyMisses(storage), ...relevant.filter((k) => !(k in LEGACY_KEYS(home)) && storage?.[k] !== snapshot[k]).map((k) => `${k}=${json(storage?.[k] ?? null)} (baseline ${json(snapshot[k])})`)];
    return { ok: snapshot !== null && !misses.length, detail: `${relevant.length} migration-relevant baseline keys compared${snapshot ? '' : ' (no baseline snapshot)'}; ${misses.length ? `missing or different: ${misses.join('; ')}` : 'all kept'}` };
  };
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
  /** A capture's level and timbre per channel: RMS, peak, the spectrum (`chain-sources.mjs`). */
  const voice = (pcm) => {
    const s = channels(pcm, 48000);
    return { s, r: s.map(rms), p: s.map((c) => c.reduce((m, v) => Math.max(m, Math.abs(v)), 0)), spec: s.map((c) => spectrum(c, 48000)) };
  };
  const per = (values, fmt) => values.map((v, ch) => `ch ${ch + 1} ${fmt(v)}`).join(', ');
  const soundsOn = (v) => v.r.every((x) => x > api.SOUNDING) && v.p.every((x) => x < 1);
  const loudness = (v) => `RMS ${per(v.r, (x) => x.toFixed(5))}, peaks ${per(v.p, (x) => x.toFixed(4))} (sounding above ${api.SOUNDING})`;
  /** The baseline's own Organ, played in M1 (the reference), and the upgrade's (the reopen's reference). */
  let organRef = null, upgradeOrgan = null;
  /** A key (KeyA) on slot B: slot A's input off (its pulse would sound too), slot B chosen as a player
   * chooses it, the keyboard shown; the held note's capture. */
  const playB = async (tag) => {
    await showSlot('A');
    await live('A', false);
    await showSlot('B');
    await clickNth((await exec('return !!document.querySelector(\'[aria-label="Activate slot B"]\')')) ? '[aria-label="Activate slot B"]' : '.slot--b');
    if (!(await exec('return !!document.querySelector(".kb__keys")'))) {
      await wd().click(await wd().find('.tool--kbd'));
      await until('the on-screen keyboard', () => exec('return !!document.querySelector(".kb__keys")'), 5000);
    }
    return voice(await held(async () => capture(tag)));
  };
  /** Slot B's note against `ref` (the instrument it must be): sounding on both channels, its spectrum within
   * SAME_INSTRUMENT of the reference's; with `withPitch` its strongest partial on C4's harmonic series and
   * silence after the release. Answers the note when it passed. */
  const organ = async (id, tag, ref, refName, withPitch) => {
    const note = await playB(tag);
    const sim = ref ? note.spec.map((c, ch) => similarity(c, ref.spec[ch])) : null;
    const ok = soundsOn(note) && !!sim && sim.every((v) => v >= SAME_INSTRUMENT);
    record(id, `a key (KeyA) plays slot B's Organ on both channels: sounding, its spectrum ${refName}'s`, ok,
      `${loudness(note)}; spectral similarity to ${refName} ${sim ? per(sim, (v) => v.toFixed(4)) : 'none (that reference did not sound, or was not verified)'} (≥ ${SAME_INSTRUMENT})`);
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
    return ok ? note : null;
  };
  /** What the candidate's launch shows of the upgrade: its record's units and the plates. */
  let upgrade = null;
  /** Slots A and B's plates are the upgrade: each seated, of its kind, under its id and name. */
  const platesAre = (a, b, ids) => ids.every(Boolean) && json([...a, ...b].map((p) => [p.kind, p.id, p.name, p.state])) ===
    json([['plugin', ids[0], 'LF Test Gain', 'seated'], ['echo', ids[1], 'ECHO', 'seated'], ['synth', ids[2], 'Organ', 'seated']]);

  // ── M0: the baseline, fresh profile, no chain switch ──────────────────────────────────────────────────
  record('M0.appimage', 'BASELINE is an AppImage (type 2)', baseline.appimage, `${baseline.source}, sha256 ${baseline.sha256}`);
  await launchApp('baseline', { binary: baseline.path, chain: false, ready: '.slot--a' });
  if (!wd()) throw new Error('no session on the baseline');
  await step('M0', 'the baseline', async () => {
    const id = await api.releaseIdentity();
    log(`BASELINE build label: ${id.label}`);
    record('M0.identity', 'the baseline: the release identity (tauri://localhost, no __lf, About, Copy diagnostics\' "(release build)"), the one-plugin seats drawn',
      id.ok && !id.page.chain, id.detail);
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
      // The Organ reference: the baseline's own Organ, a key on slot B (slot A's LIVE, which no key stores,
      // back on after).
      const ref = await playB('m1-organ-ref');
      await showSlot('A');
      await live('A', true);
      organRef = soundsOn(ref) ? ref : null;
      record('M1.organ-ref', "the baseline's Organ in slot B sounds under a key on both channels: the reference", !!organRef, loudness(ref));
    });
  }

  // ── M2: the baseline's clean exit; what the old UI stored ─────────────────────────────────────────────
  await step('M2', 'the baseline\'s exit', async () => {
    // The legacy app holds no rig.lock: its profile lock is the single-instance lock.
    const closed = await closeApp({ lock: paths.instanceLock });
    record('M2.close', 'the baseline exits cleanly through app_confirm_close', closed.ok, closed.detail);
    record('M2.storage', 'the profile holds tauri_localhost_0.localstorage and no rig.json (nor rig.dev.json)',
      existsSync(storageFile) && !existsSync(paths.record) && !existsSync(paths.devRecord), `localstorage ${existsSync(storageFile)}, rig.json ${existsSync(paths.record)}, rig.dev.json ${existsSync(paths.devRecord)}`);
    const stored = storageOnDisk();
    snapshot = stored;
    log(`the baseline's lf.* keys on disk: ${json(stored)}`);
    if (control !== '--no-legacy') {
      const misses = legacyMisses(stored);
      record('M1.stored', "the old UI stored each non-default value (its localStorage on disk after the exit): the recall, the volume, the ECHO send, Organ, the master",
        misses.length === 0, misses.length ? `missing or different: ${misses.join('; ')}` : json(Object.fromEntries(Object.entries(stored).filter(([k]) => k in LEGACY_KEYS(home)))));
      const slot0 = tones().find((f) => /^slot0-[0-9a-f]{16}\.tone$/.test(f));
      const gain = slot0 ? tone(join(paths.tones, slot0)) : 'no slot0 tone';
      record('M1.tone', `slot A's tone on disk (slot0-*.tone) holds GAIN ${EDITOR_GAIN}`, gain === EDITOR_GAIN, `${tones().join(', ') || 'no tones'}: ${gain}`);
    }
  });

  // ── U: the candidate's first launch on that profile ───────────────────────────────────────────────────
  await launchApp('candidate', { ready: '.slot--a' });
  if (!wd()) throw new Error('no session on the candidate');
  await step('U', 'the upgrade', async () => {
    const id = await api.releaseIdentity(api.expectCommit);
    const page = id.page;
    log(`candidate build label: ${id.label}`);
    record('C.identity', `the candidate: the release identity (tauri://localhost, no __lf, About${api.expectCommit ? ` naming ${api.expectCommit}` : ''}, Copy diagnostics' "(release build)")`,
      id.ok, `${id.detail}; APP sha256 ${app.sha256}`);
    record('C.chain', 'the candidate\'s page draws the chain', page.chain, json(page));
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
    record('U.plates', 'the plates show it, seated: slot A [LF Test Gain, ECHO], slot B [Organ], under the record\'s ids',
      platesAre(a, b, [g?.id, e?.id, s?.id]), `A ${json(a)}; B ${json(b)}`);
    await showSlot('A');
    const fader = await volumeOf('A');
    record('U.fader', `slot A's fader reads ${LEVEL}`, Number(fader) === LEVEL, `Volume for slot A ${fader}`);
    await throughGainAndEcho('U.sound', 'u-gain-echo');
    upgradeOrgan = await organ('U.organ', 'u-organ', organRef, "the baseline's Organ (M1)", true);
    const inPage = kept(await exec('return Object.fromEntries(Object.keys(localStorage).filter((k) => k.startsWith("lf.")).map((k) => [k, localStorage.getItem(k)]))'));
    record('U.keys-kept', 'the legacy keys are still stored after the upgrade as the baseline left them (kept one release), in the page', inPage.ok, inPage.detail);
  });

  // ── LOCK: a second launch on the profile is refused ───────────────────────────────────────────────────
  await step('LOCK', 'a second launch', async () => {
    const first = api.current?.pid;
    const child = api.leader('second-launch', app.path, [], rig.env);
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
    const onDisk = kept(storageOnDisk());
    record('C.keys-kept', 'after the candidate\'s exit its localStorage on disk still holds the legacy keys as the baseline left them', onDisk.ok, onDisk.detail);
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
    record('R.plates', 'the reopen shows the same units, seated, under the same ids and names: slot A [LF Test Gain, ECHO], slot B [Organ]',
      want.length === 3 && platesAre(a, b, want), `upgrade ${json(want)}; now A ${json(a)}, B ${json(b)}`);
    const now = api.readRecord();
    record('R.record', 'rig.json after the reopen is the upgrade\'s record', upgrade?.record?.slots?.[0]?.units?.length === 2 && json(now) === json(upgrade.record), json(now));
    const gTone = want[0] ? unitTone(want[0]) : { file: 'no unit', gain: null };
    record('R.tone', `LF Test Gain's unit still reads GAIN ${EDITOR_GAIN} from its tone`, gTone.gain === EDITOR_GAIN, `${gTone.file}: ${gTone.gain}; tones ${tones().join(', ')}`);
    await showSlot('A');
    const fader = await volumeOf('A');
    record('R.fader', `slot A's fader still reads ${LEVEL} after the reopen`, Number(fader) === LEVEL, `Volume for slot A ${fader}`);
    await throughGainAndEcho('R.sound', 'r-gain-echo');
    await organ('R.organ', 'r-organ', upgradeOrgan, "the upgrade's verified Organ (U.organ)", false);
  });
  if (wd()) {
    const closed = await closeApp();
    record('L.end', 'the reopen ends cleanly through app_confirm_close', closed.ok, closed.detail);
  }
}
