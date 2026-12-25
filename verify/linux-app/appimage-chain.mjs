// From the repo root: node verify/linux-app/appimage-chain.mjs APP CHAIN_FIXTURES [CONTROL] [--migrate BASELINE]
//   [--commit SHA] [--out DIR]
// APP is the release AppImage: this runner drives the package itself, as a player gets it. It runs a private
// copy staged in the run's directory (hashed against the given file, which is never executed in place); a run
// passes only when APP is an AppImage (type 2), so a bare binary can still run (a debug build's red P0) but
// never prints PASS. CHAIN_FIXTURES holds the fixtures `sh verify/linux-plugins/build.sh CHAIN_FIXTURES
// --chain` builds (LF Test Gain and LF Test Tone, CLAP). Needs /usr/bin/WebKitWebDriver (package
// webkitgtk-6.0), PipeWire with its JACK library (`pw-jack`), dbus-daemon, flock, sqlite3 (--migrate), cc
// with the JACK and X11/XTest headers, and XVFB in the environment: the absolute path of the machine's
// guarded Xvfb wrapper (one that refuses a display already live), as appimage-smoke.sh takes it. The run
// fails before starting any display when XVFB is unset or not an executable file; it never takes `Xvfb`
// from PATH, and refuses a display below 150 itself.
//
// The release-mode chain run: the app's own page at its bundled origin, driven by W3C WebDriver
// (`webdriver.mjs`), never `window.__lf`, a dev server or a DEV hook. It reads what a release build exposes:
// the DOM, the profile on disk (`rig.json`, the unit tones, the release log) and the private sink's monitor
// (`chain-signal.c`, one 0.1 pulse into the app's first JACK input). The chain runs on the ordinary profile
// by default, as every Linux build runs it (`src-tauri/src/lib.rs`). Every check runs on both channels where it measures
// sound, an exact level within 1e-4 relative (a waveform's direct pulse and its echo repeat each); every check
// is recorded and the run goes on. Two launches on one private profile:
//   P0  a release build at the bundled origin: `tauri://localhost`, no `window.__lf`, Help → About's build
//       label, Copy diagnostics' "(release build)", the release log's start and scan lines, and the app's
//       answer to the kernel's realtime limit;
//   P1  RING MOD and ECHO from slot A's `+` menu, set by their faces' knobs, then ECHO dragged ahead: the
//       plates' order, and the sink against `checkSignal`'s prediction for each order;
//   P2  LF Test Gain (CLAP) added behind them: the same waveform at half, then the built-ins' lamps off and
//       the pulse at 0.1 × 0.5 × master;
//   P3  SYNTH (Lead) at the head from the `+` menu: a fresh profile's keyboard hidden right before the pick
//       and shown by it; played by a WebDriver key (trusted KeyA): sounding while held at KeyA's C4, silent
//       1.5 s after the release;
//   P4  LF Test Tone at the head: a held key gives 0.1 × tone × gain × master × limiter makeup, DC;
//   P5  a one-bar FIXED take of a held Lead note: the transport's engine-fed LOOP readout says one bar, and it
//       replays with no key held, at the live level and timbre; a take the engine dropped while the device's own
//       counters show frames lost in its window is taken again (at most RETAKES times, each logged as RETAKE);
//   P6  LF Test Gain's own editor clicked by XTEST (`chain-click.c`): its drawer reads GAIN 1.5 and the pulse
//       is 0.1 × 1.5 × master with the editor still open;
//   P7  the lamps back on, then a clean exit (`app_confirm_close`: the app gone before its session ends, exit
//       0, its lock freed, no native shutdown failure in the launch's own driver log, which carries the app's
//       stdout) and a relaunch on the same profile: after the exit `rig.json` is the whole chain (units,
//       params, the plugin's identity) and no `rig.dev.json` exists, the gain's tone decodes to 1.5; after the
//       relaunch the plates return seated with the same ids, names, order and lamps, `rig.json` is still that
//       whole record, the restored gain still reads 1.5, and the sink gives the same waveform at 1.5.
// Every sink capture but the take's is taken again while the device's own counters grew across it (RECAPTURE, at
// most RETAKES times; a missed period breaks that second, not the chain); every check judges the last one.
// The levels assume the master at 0.5 and the click at 0, set through the transport's own knobs, and slot A's
// LIVE pressed (it starts off on every launch), the private graph's 48 kHz and the default 120 BPM, 4/4.
// --migrate BASELINE: the bundled-origin migration test instead (`appimage-migrate.mjs`): a legacy setup built
// by BASELINE's own UI, upgraded on APP's first launch.
//
// Each mode has a fixed list of the check ids it must report (`EXPECTED`): a PASS or a CONTROL HELD needs every
// one of them, and nothing else, reported (RUN.complete records it). CONTROL, each holding only when exactly
// its named checks (by id) fail, every other check passes and nothing errors:
//   --no-key          no key is pressed: the held notes, KeyA's pitch, the DC, the live take and its replay;
//   --drop-record     rig.json is deleted before the relaunch: the restored plates, record, tone and sound;
//   --no-automation   TAURI_WEBVIEW_AUTOMATION is left unset: no WebDriver session within the bound, the
//                     new-session ended by its own timeout while the app ran in the rig's own driver session
//                     (and logged its start); nothing after is driven;
//   --no-legacy       (with --migrate) no legacy setup is built: exactly the upgrade checks fail.
// --commit SHA: Help → About must name that commit (the candidate's, with --migrate). --out DIR: the run's
// directory (default: a new one under the system temp dir); it keeps the staged copies, profile, logs,
// captures (`<step>.f32`), screenshots and results.json.
// Exit: 0 every check passed; 1 a check failed (or a CONTROL HELD); 2 a CONTROL DID NOT HOLD; 3 a process or a
// mount of this run was left, or a session could not be verified empty, after teardown (no verdict then).
// Every child runs as its own session; each is ended by its session id and confirmed gone, the app first
// through its own graceful close.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { accessSync, chmodSync, closeSync, constants, copyFileSync, existsSync, mkdirSync, mkdtempSync, openSync, readdirSync, readFileSync, readlinkSync, readSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { isAbsolute, join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { LIMITER_MAKEUP, channels, pulseError, rms, similarity, spectrum, swings, SAME_INSTRUMENT } from './chain-sources.mjs';
import { MIGRATE_CONTROLS, MIGRATE_EXPECTED, migrate } from './appimage-migrate.mjs';
import { checkSignalChannel, toneGain } from './chain-signal-check.mjs';
import { Driver, KEYS, driverReady, el, freePort, launch } from './webdriver.mjs';

// ── Arguments ───────────────────────────────────────────────────────────────────────────────────────────
const argv = process.argv.slice(2);
const option = (name) => {
  const i = argv.indexOf(name);
  if (i < 0) return undefined;
  const [, value] = argv.splice(i, 2);
  assert(value, `${name} takes a value`);
  return value;
};
const expectCommit = option('--commit');
const outArg = option('--out');
const baselineArg = option('--migrate');
const [appArg, fixtures, control] = argv;
assert(appArg && existsSync(appArg) && fixtures && existsSync(join(fixtures, 'clap')) && (!baselineArg || existsSync(baselineArg)),
  'Arguments: APP CHAIN_FIXTURES [CONTROL] [--migrate BASELINE] [--commit SHA] [--out DIR]');
/** Each control and the exact checks (by id) it must fail; every other check must pass, and nothing may error. */
const CONTROLS = baselineArg ? MIGRATE_CONTROLS : {
  '--no-key': ['P3.sounds', 'P3.pitch', 'P3.swings', 'P3.keys', 'P4.dc', 'P5.live', 'P5.replay-sounds', 'P5.replay-is-take'],
  '--drop-record': ['P7.plates', 'P7.record-after', 'P7.tone-after', 'P7.after.ch1', 'P7.after.ch2'],
  '--no-automation': ['L.session-launch-1'],
};
assert(control === undefined || CONTROLS[control], `Unknown control ${control}; one of ${Object.keys(CONTROLS).join(', ')}`);
/** Every check id each mode reports; a missing or an unexpected one fails the run (RUN.complete). */
const PLAIN = ['APP.appimage', 'L.session-launch-1', 'L.page-launch-1', 'P0.origin', 'P0.no-lf', 'P0.chain', 'P0.about', 'P0.diagnostics', 'P0.log', 'P0.rt-limit',
  'SETUP.live', 'SETUP.master', 'SETUP.click', 'P1.dry-pulse', 'P1.dry.ch1', 'P1.dry.ch2', 'P1.knobs', 'P1.added', 'P1.ring-echo.ch1', 'P1.ring-echo.ch2',
  'P1.dragged', 'P1.echo-ring.ch1', 'P1.echo-ring.ch2', 'P2.added', 'P2.wave.ch1', 'P2.wave.ch2', 'P2.pulse', 'P3.keyboard', 'P3.head', 'P3.sounds',
  'P3.pitch', 'P3.swings', 'P3.release', 'P3.keys', 'P4.head', 'P4.dc', 'P4.release', 'P5.head', 'P5.fixed', 'P5.live', 'P5.lane', 'P5.length',
  'P5.replay-sounds', 'P5.replay-is-take', 'P5.stopped', 'P5.stopped-silent', 'P6.live', 'P6.pulse', 'P6.editor', 'P7.before.ch1', 'P7.before.ch2',
  'P7.saved', 'P7.close', 'P7.record', 'P7.tone', 'L.session-launch-2', 'L.page-launch-2', 'P7.plates', 'P7.record-after', 'P7.master',
  'P7.after.ch1', 'P7.after.ch2', 'P7.tone-after', 'L.end'];
const EXPECTED = baselineArg ? MIGRATE_EXPECTED(control) : control === '--no-automation' ? ['APP.appimage', 'L.session-launch-1', 'A.timeout', 'A.alive', 'A.ran'] : PLAIN;
/** The Xvfb the rig starts: XVFB, required (never `Xvfb` from PATH), checked before any display starts. */
const XVFB = process.env.XVFB;
assert(XVFB && isAbsolute(XVFB) && statSync(XVFB, { throwIfNoEntry: false })?.isFile() && (() => { try { accessSync(XVFB, constants.X_OK); return true; } catch { return false; } })(),
  `XVFB must be the absolute path of the machine's guarded Xvfb wrapper, an executable file (got ${XVFB === undefined ? 'nothing' : JSON.stringify(XVFB)}); no display was started`);
const repo = resolve(import.meta.dirname, '../..');

// ── What the checks expect ──────────────────────────────────────────────────────────────────────────────
const MASTER = 0.5, PULSE = 0.1, GAIN = 0.5, EDITOR_GAIN = 1.5, TONE = 0.1 * 0.5;
const RATE = 48000;
/** An exact level's relative tolerance: the saved green captures sat within 4e-8 (the pulses) and 1.6e-5 (the
 * tone's DC from frame 1024) of their predictions, so a fixture 0.1 % off fails. */
const EXACT = 1e-4;
/** KeyA's note: C4 (MIDI 60) at the keyboard's starting octave (`Keyboard.tsx` COMPUTER_MAP, keyboardOctave). */
const KEY_A_HZ = 440 * 2 ** ((60 - 69) / 12);
/** The take FIXED at one bar, as the transport's engine-fed LOOP readout titles it (120 BPM, 4/4). */
const ONE_BAR = 'Master loop length: 1 bar, 2.0 s';
/** Silence at the monitor; a held SYNTH note's RMS is above SOUNDING (chain-sources.mjs's bounds). */
const SILENT = 1e-4, SOUNDING = 1e-3;
// P5's retakes: a take dropped while the device itself lost frames (a VM's missed periods) is taken again.
const RETAKES = 3;
/** A DC level's first JACK cycle can be empty while the helper's links come up. */
const SETTLE = 1024;
/** LF Test Gain's editor: its view's size, and the click at 75 % of its width that sets GAIN 1.5. */
const EDITOR = { width: 300, height: 80, x: 225 };
const BOUND = { session: 30000, start: 20000 };

// ── The run's directory, the profile, the helpers ───────────────────────────────────────────────────────
const dir = outArg ? resolve(outArg) : mkdtempSync(join(tmpdir(), 'bleeploop-appimage-chain-'));
mkdirSync(dir, { recursive: true });
assert.equal(readdirSync(dir).length, 0, `The run's directory must be empty: ${dir}`);
const started = Date.now();
const stamp = () => `${((Date.now() - started) / 1000).toFixed(1).padStart(6)} s`;
const log = (...a) => console.log(stamp(), ...a);
log('Run files:', dir);
/** A private copy of `source` in the run's directory, the copy hashed against it: the runner never executes a
 * given file in place (an installed AppImage stays untouched). `appimage`: an ELF with the AppImage type-2
 * magic (`AI\x02` at offset 8); a release run needs it to pass. */
function stage(source, name) {
  const to = join(dir, name);
  copyFileSync(source, to);
  chmodSync(to, 0o755);
  const hash = (file) => createHash('sha256').update(readFileSync(file)).digest('hex');
  const sha256 = hash(to);
  assert.equal(sha256, hash(source), `The copy of ${source} differs from it`);
  const head = Buffer.alloc(11);
  const fd = openSync(to, 'r');
  readSync(fd, head, 0, 11, 0);
  closeSync(fd);
  const appimage = head.subarray(0, 4).equals(Buffer.from('\x7fELF', 'latin1')) && head.subarray(8, 11).equals(Buffer.from('AI\x02', 'latin1'));
  log(`${name}: a copy of ${source}, sha256 ${sha256}, ${appimage ? 'an AppImage (type 2)' : 'NOT an AppImage'}`);
  return { path: to, source, sha256, appimage };
}
const app = stage(resolve(appArg), 'APP');
const baseline = baselineArg ? stage(resolve(baselineArg), 'BASELINE') : null;
const signal = join(dir, 'chain-signal');
const click = join(dir, 'chain-click');
const cc = ['-std=gnu11', '-O2', '-Wall', '-Wextra', '-Werror'];
execFileSync('cc', [...cc, join(repo, 'verify/linux-app/chain-signal.c'), '-o', signal, '-ljack']);
execFileSync('cc', [...cc, join(repo, 'verify/linux-app/chain-click.c'), '-o', click, '-lX11', '-lXtst']);

const home = join(dir, 'home');
const run = join(dir, 'run');
mkdirSync(join(home, '.clap'), { recursive: true });
mkdirSync(run, { mode: 0o700 });
chmodSync(run, 0o700);
for (const name of ['LfTestGain.clap', 'LfTestTone.clap']) copyFileSync(join(fixtures, 'clap', name), join(home, '.clap', name));
// The scanner always includes the two system roots for each format: a populated one would change the menus.
for (const prefix of ['/usr/lib', '/usr/local/lib']) {
  for (const format of ['clap', 'vst3']) {
    const root = join(prefix, format);
    assert(!existsSync(root) || readdirSync(root).length === 0, `The private run requires an empty system plugin root: ${root}`);
  }
}
// The environment is built from scratch: nothing inherited but PATH and LANG.
const base = {
  PATH: process.env.PATH, LANG: process.env.LANG ?? 'C.UTF-8',
  HOME: home, XDG_CONFIG_HOME: join(home, '.config'), XDG_DATA_HOME: join(home, '.local/share'), XDG_CACHE_HOME: join(home, '.cache'),
  XDG_STATE_HOME: join(home, '.local/state'), XDG_RUNTIME_DIR: run, PIPEWIRE_RUNTIME_DIR: run, PIPEWIRE_REMOTE: 'pipewire-0',
  PIPEWIRE_CONFIG_DIR: '/usr/share/pipewire', DISABLE_RTKIT: '1',
};
const data = join(base.XDG_DATA_HOME, 'com.bleeploop.app');
const paths = { log: join(data, 'logs/bleeploop.log'), record: join(data, 'rig.json'), devRecord: join(data, 'rig.dev.json'), lock: join(data, 'rig.lock'),
  instanceLock: join(data, 'single-instance.lock'), storage: join(data, 'localstorage/tauri_localhost_0.localstorage'), tones: join(data, 'tones') };
const logLines = () => (existsSync(paths.log) ? readFileSync(paths.log, 'utf8').split('\n').filter(Boolean) : []);
const readRecord = () => { try { return JSON.parse(readFileSync(paths.record, 'utf8')); } catch { return null; } };
const alive = (pid) => { try { return !readFileSync(`/proc/${pid}/stat`, 'utf8').includes(') Z '); } catch { return false; } };
/** Whether nobody holds the lock `file` (an absent file counts as held by nobody, and is never created). */
const lockFreeAt = (file = paths.lock) => { if (!existsSync(file)) return true; try { execFileSync('flock', ['-n', '-x', file, 'true']); return true; } catch { return false; } };

// ── Processes: each child its own session, ended by its session id ──────────────────────────────────────
const sessions = [];
function leader(name, cmd, args, env, extraFds = []) {
  const out = openSync(join(run, `${name}.log`), 'a');
  const child = spawn(cmd, args, { env, detached: true, stdio: ['ignore', out, out, ...extraFds] });
  sessions.push({ name, pid: child.pid, child });
  log(`started ${name}, session ${child.pid}`);
  return child;
}
/** The pids in session `sid`. pgrep's status 1 is "none"; any other failure throws (an unverified session
 * is never reported empty). */
const inSession = (sid) => {
  try {
    return execFileSync('pgrep', ['-s', String(sid)], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim().split('\n').filter(Boolean).map(Number);
  } catch (error) {
    if (error.status === 1) return [];
    throw new Error(`pgrep -s ${sid} failed (status ${error.status}): ${error.stderr?.toString().trim() || error.message}`);
  }
};
async function endSession(s, bound = 3000) {
  try {
    for (const p of inSession(s.pid)) try { process.kill(p, 'SIGTERM'); } catch {}
    for (const end = Date.now() + bound; inSession(s.pid).length && Date.now() < end;) await sleep(100);
    for (const p of inSession(s.pid)) try { process.kill(p, 'SIGKILL'); } catch {}
    for (const end = Date.now() + 2000; inSession(s.pid).length && Date.now() < end;) await sleep(100);
  } catch (error) {
    // The session cannot be listed: its leader's process group is signalled anyway, so nothing of the rig
    // outlives the run, and the session stays unverified (the caller's teardown fails).
    groupKill(s.pid, 'SIGTERM');
    await sleep(bound);
    groupKill(s.pid, 'SIGKILL');
    throw error;
  }
  const left = inSession(s.pid);
  if (!left.length) sessions.splice(sessions.indexOf(s), 1);
  return left;
}
const groupKill = (pgid, signal) => { try { process.kill(-pgid, signal); } catch {} };
process.on('exit', () => {
  for (const s of sessions) {
    try { for (const p of inSession(s.pid)) process.kill(p, 'SIGKILL'); } catch { groupKill(s.pid, 'SIGKILL'); }
  }
});
process.on('SIGTERM', () => process.exit(143));
process.on('SIGINT', () => process.exit(130));

// ── Checks: recorded, the run goes on ───────────────────────────────────────────────────────────────────
// Each check has an id, `<family>.<name>`: the controls name the exact ids they must fail.
const checks = [];
function record(id, name, ok, detail = '', error = false) {
  const family = id.split('.')[0];
  assert(!checks.some((c) => c.id === id), `check id ${id} recorded twice`);
  checks.push({ id, family, name, ok: !!ok, error, detail });
  log(`${ok ? 'ok   ' : error ? 'ERROR' : 'FAIL '} ${id} ${name}${detail ? ` (${detail})` : ''}`);
}
/** One step: an exception is that family's error (the checks it could not reach say nothing), then the run goes on. */
async function step(family, what, body) {
  try {
    await body();
  } catch (error) {
    record(`${family}.steps`, `${what}: the steps ran`, false, String(error?.stack ?? error).split('\n').slice(0, 6).join(' | '), true);
    await shot(`error-${family}`);
  }
}
const per = (values, fmt) => values.map((v, ch) => `ch ${ch + 1} ${fmt(v)}`).join(', ');

// ── Sound: chain-signal.c's one second at the sink's monitor (a 0.1 pulse into in_1 at 0.25 s) ──────────
function captureOnce(tag) {
  const pcm = execFileSync('pw-jack', [signal, String(RATE)], { env: { ...rig.env, BLEEPLOOP_CHAIN_PROBE_RUNTIME: run }, timeout: 8000, maxBuffer: 2e6, stdio: ['ignore', 'pipe', 'pipe'] });
  writeFileSync(join(dir, `${tag}.f32`), pcm);
  return pcm;
}
/** The capture, taken again (at most RETAKES times, each logged as RECAPTURE) while the app's own JACK
 * client missed frames across it (`engine_status` missingFrames): a period a shared VM's client missed
 * breaks that second's waveform, not the chain. A graph xrun alone retries nothing (PipeWire counts the
 * whole graph's, and the app may have lost no frame). Every check judges the last capture; a capture
 * with no missed frame is never repeated. */
async function capture(tag) {
  for (let n = 1; ; n++) {
    const before = await deviceCounters();
    const pcm = captureOnce(n > 1 ? `${tag}-${n}` : tag);
    const after = await deviceCounters();
    const lost = before && after ? { missingFrames: after.missingFrames - before.missingFrames, xruns: after.xruns - before.xruns } : null;
    if (!lost || lost.missingFrames <= 0 || n > RETAKES) return pcm;
    log(`RECAPTURE ${n}/${RETAKES} ${tag}: ${lost.missingFrames} frames missed and ${lost.xruns} xruns in its window`);
  }
}
const dry = [];
/** `checkSignal`'s prediction for `phase` at `scale`, one check per channel (`<id>.ch1`, `<id>.ch2`), the
 * direct level and the echo repeat's level each exact (`EXACT`) against `against` (the dry pulse P1
 * measured, unless given). */
function waveform(id, name, pcm, phase, scale = 1, against = dry) {
  for (let ch = 0; ch < 2; ch++) {
    try {
      record(`${id}.ch${ch + 1}`, `${name}, ch ${ch + 1}`, true, checkSignalChannel(pcm, ch, phase, against, scale, { level: EXACT, repeatLevel: EXACT }));
    } catch (error) {
      record(`${id}.ch${ch + 1}`, `${name}, ch ${ch + 1}`, false, error.message);
    }
  }
}
function pulse(id, name, pcm, expected) {
  const found = channels(pcm, RATE).map((c) => pulseError(c, RATE, expected));
  record(id, name, found.every((f) => f.error <= expected * EXACT),
    `want ${expected.toFixed(5)} within ${EXACT} relative: ${per(found, (f) => `level ${f.level?.toFixed(7) ?? '-'} max error ${f.error.toExponential(2)}`)}`);
}
function silent(id, name, pcm) {
  const p = channels(pcm, RATE).map((c) => c.reduce((m, v) => Math.max(m, Math.abs(v)), 0));
  record(id, name, p.every((v) => v < SILENT), `peaks ${per(p, (v) => v.toExponential(2))} (silent below ${SILENT})`);
}
function sounding(id, name, pcm) {
  const s = channels(pcm, RATE);
  const r = s.map(rms), p = s.map((c) => c.reduce((m, v) => Math.max(m, Math.abs(v)), 0));
  record(id, name, r.every((v) => v > SOUNDING) && p.every((v) => v < 1), `RMS ${per(r, (v) => v.toFixed(5))}, peaks ${per(p, (v) => v.toFixed(4))} (sounding above ${SOUNDING})`);
  return { r, spec: s.map((c) => spectrum(c, RATE)), s };
}
function dc(id, name, pcm, expected) {
  const s = channels(pcm, RATE);
  const e = s.map((c) => c.subarray(SETTLE).reduce((m, v) => Math.max(m, Math.abs(v - expected)), 0));
  record(id, name, e.every((v) => v <= expected * EXACT),
    `want ${expected.toFixed(6)} from frame ${SETTLE} within ${EXACT} relative: ${per(s, (c) => `mean ${(c.reduce((a, v) => a + v, 0) / c.length).toFixed(7)}`)}; max error ${per(e, (v) => v.toExponential(2))}`);
}
/** A note's strongest partial: the 2^14-point spectrum's peak bin, refined by a direct DFT within ±4 Hz at
 * 0.05 Hz over the capture's middle 32000 frames (Hann-windowed). */
function peakHz(s) {
  const spec = spectrum(s, RATE);
  let k = 1;
  for (let i = 2; i < spec.length; i++) if (spec[i] > spec[k]) k = i;
  const coarse = (k * RATE) / 16384;
  const seg = s.subarray(8000, 40000);
  const w = seg.map((v, i) => v * (0.5 - 0.5 * Math.cos((2 * Math.PI * i) / (seg.length - 1))));
  let best = coarse, top = -1;
  for (let hz = coarse - 4; hz <= coarse + 4; hz += 0.05) {
    let re = 0, im = 0;
    const step = (2 * Math.PI * hz) / RATE;
    for (let i = 0; i < w.length; i++) { re += w[i] * Math.cos(step * i); im += w[i] * Math.sin(step * i); }
    const m = re * re + im * im;
    if (m > top) { top = m; best = hz; }
  }
  return best;
}
/** The held note's pitch on both channels: its strongest partial within 1 % of `hz` (a semitone is 5.9 %). */
function pitch(id, name, held, hz) {
  const f = held.s.map(peakHz);
  record(id, name, f.every((v) => Math.abs(v / hz - 1) < 0.01), `want ${hz.toFixed(2)} Hz: ${per(f, (v) => `${v.toFixed(2)} Hz`)}`);
}

// ── The rig: PipeWire with two null sinks, a D-Bus with no service directories, Xvfb through the guard ──
const rig = {};
async function rigUp() {
  const pw = leader('pipewire', 'pipewire', [], { ...base, XDG_CONFIG_HOME: run });
  for (let i = 0; !existsSync(join(run, 'pipewire-0')); i++) {
    assert(i < 200 && pw.exitCode === null, 'Private PipeWire socket missing');
    await sleep(25);
  }
  for (const [node, media] of [['fixture_out', 'Audio/Sink'], ['fixture_src', 'Audio/Source/Virtual']]) {
    execFileSync('pw-cli', ['create-node', 'adapter', `{ factory.name=support.null-audio-sink node.name=${node} node.description=${node} media.class=${media} object.linger=true audio.position=[ FL FR ] adapter.auto-port-config={ mode=dsp monitor=true position=preserve } }`], { env: base, timeout: 5000 });
  }
  // The stock session config activates xdg-document-portal and gvfsd, which mount FUSE folders in the runtime dir.
  const bus = join(run, 'bus');
  const conf = join(run, 'bus.conf');
  writeFileSync(conf, `<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path=${bus}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
`);
  leader('dbus', 'dbus-daemon', [`--config-file=${conf}`, '--nofork', '--nosyslog'], base);
  for (let i = 0; !existsSync(bus); i++) { assert(i < 200, 'Private D-Bus socket missing'); await sleep(25); }
  // XVFB (the guarded wrapper) on a display from 150 up, named explicitly (a bare -displayfd starts at :0
  // and can take a live desktop's abstract socket); Xvfb still writes the number it took to the fd.
  let n = 150;
  while (existsSync(`/tmp/.X11-unix/X${n}`) || existsSync(`/tmp/.X${n}-lock`)) n++;
  const displayFile = join(run, 'display');
  const x = leader('xvfb', XVFB, [`:${n}`, '-displayfd', '3', '-screen', '0', '1600x1000x24', '-nolisten', 'tcp'], base, [openSync(displayFile, 'w')]);
  for (let i = 0; !readFileSync(displayFile, 'utf8').trim(); i++) { assert(i < 400 && x.exitCode === null, 'No Xvfb display'); await sleep(25); }
  const display = Number(readFileSync(displayFile, 'utf8').trim());
  assert(display >= 150, `Xvfb took :${display}: refused (the desktop's range is below 150)`);
  rig.env = { ...base, DISPLAY: `:${display}`, DBUS_SESSION_BUS_ADDRESS: `unix:path=${bus}`, GDK_BACKEND: 'x11', LIBGL_ALWAYS_SOFTWARE: '1',
    WEBKIT_DISABLE_DMABUF_RENDERER: '1', NO_AT_BRIDGE: '1', LP_NUM_THREADS: '1' };
  log(`rig up: display :${display} by ${XVFB}, runtime ${run}`);
}

// ── A launch: a driver, a session, the app ──────────────────────────────────────────────────────────────
// The binary the driver starts: a shell that runs the app named in its environment (data, never shell text)
// and records the app's pid and exit status (the driver sees only its own child). The app ends first,
// through its own close, so nothing ever signals this shell.
const wrapper = join(dir, 'app.sh');
writeFileSync(wrapper, `#!/bin/sh
app=$BLEEPLOOP_RIG_APP out=$BLEEPLOOP_RIG_DIR
unset BLEEPLOOP_RIG_APP BLEEPLOOP_RIG_DIR
"$app" "$@" &
child=$!
echo "$child" > "$out/app-$$.pid"
wait "$child"
echo "$?" > "$out/app-$$.status"
`);
chmodSync(wrapper, 0o755);
const DRIVER = '/usr/bin/WebKitWebDriver';
/** The log line of a native shutdown that failed or overran its bound (`engine_io/mode.rs` `shutdown_within`):
 * the process exits anyway, so its exit status alone cannot tell. Read from the launch's own driver log
 * (the app's stdout carries every log line), never by slicing the release log, which rotates. */
const SHUTDOWN_FAILED = /the engine did not shut down within|no thread for the engine's shutdown/;
let wd = null; // the live session's driver
let current = null; // { tag, driver session, wrapper pid, app pid }
/** Each launched app's AppImage mount (`/tmp/.mount_…`), for the teardown's check. */
const ownMounts = new Set();
const appPidFiles = () => readdirSync(dir).filter((f) => /^app-\d+\.pid$/.test(f));

/** A driver of our own: started by its absolute path on a free port, accepted only once it holds the port's
 * listener itself; on a collision (another listener won the bind) its session is ended and another port tried. */
async function startDriver(tag, env) {
  for (let attempt = 1; ; attempt++) {
    const port = await freePort();
    const child = leader(`driver-${tag}${attempt > 1 ? `-${attempt}` : ''}`, DRIVER, [`--port=${port}`, '--host=127.0.0.1'], env);
    const session = sessions.at(-1);
    const url = `http://127.0.0.1:${port}`;
    try {
      await driverReady(url, child, port);
      return { url, session };
    } catch (error) {
      log(`driver for ${tag}, attempt ${attempt}: ${error.message}`);
      const left = await endSession(session);
      if (left.length) throw new Error(`the failed driver's session ${session.pid} left ${left.join(',')}`);
      if (attempt >= 5) throw error;
    }
  }
}

/** One launch of `binary` (the staged APP unless given) through a driver of its own: `automation` puts
 * TAURI_WEBVIEW_AUTOMATION on it, `chain` false BLEEPLOOP_TEST_CHAIN=0 (an older baseline's one-plugin seats; builds since ignore it); the page counts as loaded once `ready` shows
 * (slot A's `+` bay: the chain's line). */
async function launchApp(tag, { automation = true, binary = app.path, chain = true, ready = '.slot--a .unit-add' } = {}) {
  const env = { ...rig.env, BLEEPLOOP_RIG_APP: binary, BLEEPLOOP_RIG_DIR: dir, ...(chain ? {} : { BLEEPLOOP_TEST_CHAIN: '0' }),
    ...(automation ? { TAURI_WEBVIEW_AUTOMATION: 'true' } : {}) };
  const { url, session: driverSession } = await startDriver(tag, env);
  const linesBefore = logLines().length;
  const pidFilesBefore = new Set(appPidFiles());
  const driver = new Driver(url);
  current = { tag, session: driverSession, linesBefore };
  const t = Date.now();
  let session = null, error = null;
  try {
    session = await driver.newSession(launch(wrapper), BOUND.session);
  } catch (e) {
    error = e;
  }
  // The app's pid from its wrapper's file (the session names the wrapper; without one, the file this launch added).
  const wrap = session?.capabilities?.['webkit:processID'] ?? Number(/\d+/.exec(appPidFiles().find((f) => !pidFilesBefore.has(f)) ?? '')?.[0]);
  current.wrapper = wrap || null;
  current.pid = wrap && existsSync(join(dir, `app-${wrap}.pid`)) ? Number(readFileSync(join(dir, `app-${wrap}.pid`), 'utf8')) : null;
  const ownSession = current.pid !== null && alive(current.pid) && inSession(driverSession.pid).includes(current.pid);
  try {
    const mount = /^\/tmp\/\.mount_[^/]+/.exec(readlinkSync(`/proc/${current.pid}/exe`))?.[0];
    if (mount) ownMounts.add(mount);
  } catch {}
  record(`L.session-${tag}`, `${tag}: a WebDriver session within ${BOUND.session / 1000} s`, !!session,
    session ? `session ${session.sessionId} in ${Date.now() - t} ms, ${session.capabilities.browserName} ${session.capabilities.browserVersion}, app pid ${current.pid}` : `${error?.name}: ${error?.message}`);
  if (!automation) {
    record('A.timeout', `${tag}: new-session ended by its own ${BOUND.session / 1000} s bound, no other error`, error?.name === 'TimeoutError', `${error?.name}: ${error?.message}`);
    record('A.alive', `${tag}: the app alive in the rig's own driver session at that moment`, ownSession, `app pid ${current.pid}, driver session ${driverSession.pid}`);
  }
  // The app's start and scan in the release log, whether or not a session attached.
  const fresh = () => logLines().slice(linesBefore);
  for (const end = Date.now() + BOUND.start; Date.now() < end && !(fresh().some((l) => l.includes('BleepLoop v')) && fresh().some((l) => l.includes('[scan]')));) await sleep(100);
  current.lines = fresh();
  wd = session ? driver : null;
  if (wd) {
    const page = await until('the page', () => wd.exec('return document.readyState === "complete" && !!document.querySelector(arguments[0])', [ready]), 15000).catch((e) => e.message);
    record(`L.page-${tag}`, `${tag}: the page loaded (${ready} shown)`, page === true, page === true ? '' : page);
  }
  return current;
}

/** The clean end: `app_confirm_close` from the page; the app's pid gone (only then the session is deleted:
 * deleting it with the app alive SIGKILLs it), its profile lock (`lock`: rig.lock unless given) held before
 * and free after, exit status 0, and no native shutdown failure in this launch's driver log; then the driver.
 * Answers what it saw. */
async function closeApp({ lock = paths.lock } = {}) {
  const c = current;
  const lockFree = (f = lock) => lockFreeAt(f);
  const lockName = lock.split('/').pop();
  const lockHeld = !lockFree();
  const t = Date.now();
  const fired = await wd.fireAndLose('window.__TAURI_INTERNALS__.invoke("app_confirm_close").then(() => 0, () => 0); return "invoked"');
  let gone = null;
  for (const end = Date.now() + 15000; Date.now() < end; await sleep(50)) if (!alive(c.pid)) { gone = Date.now() - t; break; }
  let status = null, deleted = 'not sent (the app outlived the close: deleting the session would SIGKILL it)';
  if (gone !== null) {
    for (const end = Date.now() + 5000; Date.now() < end && !lockFree();) await sleep(100);
    const statusFile = join(dir, `app-${c.wrapper}.status`);
    const read = () => (existsSync(statusFile) ? readFileSync(statusFile, 'utf8').trim() : '');
    for (const end = Date.now() + 3000; Date.now() < end && !read();) await sleep(50);
    status = read() || null;
    try { deleted = JSON.stringify(await wd.deleteSession()); } catch (e) { deleted = `error ${e.message}`; }
  }
  wd = null;
  const left = await endSession(c.session);
  current = null;
  const driverLog = join(run, `${c.session.name}.log`);
  const failed = existsSync(driverLog) ? readFileSync(driverLog, 'utf8').split('\n').filter((l) => SHUTDOWN_FAILED.test(l)) : [`no driver log ${driverLog}`];
  return { ok: gone !== null && status === '0' && lockHeld && lockFree() && deleted === 'null' && !failed.length && !left.length,
    detail: `invoke: ${fired.answered ? `answered ${JSON.stringify(fired.value)}` : fired.value}; app ${c.pid} gone after ${gone} ms, exit status ${status}; ${lockName} held before ${lockHeld}, free after ${lockFree()}; delete-session ${deleted}; shutdown failures in ${c.session.name}.log ${failed.length ? JSON.stringify(failed) : 'none'}; driver session left ${left.join(',') || 'none'}` };
}

// ── The page through WebDriver ──────────────────────────────────────────────────────────────────────────
async function until(what, get, timeout = 8000, every = 100) {
  const end = Date.now() + timeout;
  for (;;) {
    const v = await get();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out (${timeout} ms): ${what}`);
    await sleep(every);
  }
}
async function shot(tag) {
  if (!wd) return;
  try { writeFileSync(join(dir, `${tag}.png`), Buffer.from(await wd.screenshot(), 'base64')); } catch {}
}
const plates = () => wd.exec(`return [...document.querySelectorAll('.slot--a .unit')].map((e) => ({ kind: e.dataset.kind, id: Number(e.dataset.unit),
  state: e.dataset.state, name: e.querySelector('.plate__name')?.textContent.trim() ?? null, on: e.querySelector('.plate__lamp')?.getAttribute('aria-pressed') ?? null }))`);
const show = (list) => list.map((p) => `${p.name ?? p.kind}#${p.id}${p.state === 'seated' ? '' : `(${p.state})`}${p.on === 'false' ? '(off)' : ''}`).join(' → ');
const byLabel = (label) => wd.find(`[aria-label="${label}"]`);
const attr = (label, name) => wd.exec('return document.querySelector(`[aria-label="${arguments[0]}"]`)?.getAttribute(arguments[1]) ?? null', [label, name]);
const blur = () => wd.exec('document.activeElement?.blur?.(); return true');
/** A diagnostic line, never a check: the running device's period, its JACK xrun reports and the device-clock
 * frames it missed (`engine_status`), so a take an input gap rejected names which of the two broke it.
 * Returns the device's own loss counters, or null when the status could not be read. */
async function deviceLog(when) {
  const s = await engineStatus();
  log(`device ${when}: ${JSON.stringify(s && typeof s === 'object' ? { rate: s.sampleRate, block: s.block, xruns: s.xruns, missingFrames: s.missingFrames, align: s.alignFrames } : s)}`);
  return counters(s);
}
const engineStatus = () => (wd ? wd.exec('return window.__TAURI_INTERNALS__.invoke("engine_status").then((s) => s, (e) => String(e))').catch((e) => e.message) : Promise.resolve(null));
const counters = (s) => (s && typeof s === 'object' && Number.isFinite(s.xruns) && Number.isFinite(s.missingFrames) ? { xruns: s.xruns, missingFrames: s.missingFrames } : null);
/** The device's own loss counters, or null when unreadable (no retry then). */
const deviceCounters = async () => counters(await engineStatus());
/** An item of slot A's `+` menu (its text, or its text followed by a format), clicked; the new plate seated. */
async function add(item) {
  const before = (await plates()).map((p) => p.id);
  await wd.click(await wd.find('.slot--a .unit-add'));
  const index = await until(`the ${item} menu item`, async () => {
    const i = await wd.exec('const all = [...document.querySelectorAll(\'[role="menuitem"]\')]; return all.findIndex((e) => { const t = e.textContent.trim(); return t === arguments[0] || t.startsWith(arguments[0] + " ("); }) + 1', [item]);
    return i || null;
  }, 5000);
  await wd.click((await wd.findAll('[role="menuitem"]'))[index - 1]);
  const seated = await until(`${item} seated`, async () => (await plates()).find((p) => !before.includes(p.id) && p.state === 'seated'), 15000);
  log(`${item} seated as ${seated.id}; slot A: ${show(await plates())}`);
  return seated.id;
}
/** An item of a plate's own menu, clicked; answers its aria-checked before the click (a toggle's state). */
async function plateItem(id, text) {
  const items = '[role="menuitem"], [role="menuitemcheckbox"]';
  await wd.click(await wd.find(`.slot--a .unit[data-unit="${id}"] .plate__menu`));
  const index = await until(`the ${text} item`, async () => (await wd.exec('return [...document.querySelectorAll(arguments[0])].findIndex((e) => e.textContent.trim() === arguments[1]) + 1', [items, text])) || null, 5000);
  const item = (await wd.findAll(items))[index - 1];
  const checked = await wd.exec('return arguments[0].getAttribute("aria-checked")', [el(item)]);
  await wd.click(item);
  return checked;
}
async function remove(id) {
  await plateItem(id, 'Remove');
  await until(`unit ${id} gone`, async () => !(await plates()).some((p) => p.id === id), 8000);
}
/** A face knob (or any focusable control) given trusted keys; answers its aria-valuenow and -valuetext after. */
async function knob(label, keys) {
  const id = await until(label, () => byLabel(label).catch(() => null), 5000);
  await wd.sendKeys(id, keys);
  await sleep(150);
  return `${await attr(label, 'aria-valuenow')} (${await attr(label, 'aria-valuetext')})`;
}
async function lamp(name, on) {
  const label = `${name} on`;
  if ((await attr(label, 'aria-pressed')) !== String(on)) await wd.click(await byLabel(label));
  await until(`${name}'s lamp ${on ? 'on' : 'off'}`, async () => (await attr(label, 'aria-pressed')) === String(on), 5000);
}
/** Slot A's GO LIVE on (a source leaving the head brings it back; pressed if it came back off). */
async function inputLive(id) {
  const label = 'Live input for slot A';
  const state = await until('GO LIVE shown', () => attr(label, 'aria-pressed'), 5000);
  if (state !== 'true') await wd.click(await byLabel(label));
  record(id, 'GO LIVE shown and on for slot A once no source heads it', state === 'true', `aria-pressed ${state}${state === 'true' ? '' : ' (pressed again so the level is still measured)'}`);
  await until('input live', async () => (await attr(label, 'aria-pressed')) === 'true', 3000);
}
/** A popover (`selector`) closed as a player closes it: Escape, else a click in the window's corner, outside it. */
async function dismiss(selector) {
  const open = () => wd.exec('return !!document.querySelector(arguments[0])', [selector]);
  if (!(await open())) return;
  await wd.key(KEYS.escape, true);
  await wd.key(KEYS.escape, false);
  if (await until(`${selector} closed by Escape`, async () => !(await open()), 1000).catch(() => false)) return;
  await wd.actions([{ type: 'pointer', id: 'mouse', parameters: { pointerType: 'mouse' }, actions: [
    { type: 'pointerMove', origin: 'viewport', x: 5, y: 790, duration: 0 }, { type: 'pointerDown', button: 0 }, { type: 'pointerUp', button: 0 }] }]);
  await wd.releaseActions();
  await until(`${selector} closed`, async () => !(await open()), 3000);
}
const closeHelp = () => dismiss('#lf-help-popover');
const keyEvents = () => wd.exec('return window.__keys ?? []');
/** The PC key A held (trusted, through the session's keyboard), `during` run, then released. */
async function held(during) {
  await blur();
  if (control === '--no-key') log('negative control: no key pressed');
  else await wd.key('a', true);
  await sleep(300); // past the attack
  try {
    return await during();
  } finally {
    if (control !== '--no-key') await wd.key('a', false);
  }
}
async function drag(fromId, beforeId) {
  const from = await wd.find(`.slot--a .unit[data-unit="${fromId}"] .plate__name`);
  const to = await wd.find(`.slot--a .unit[data-unit="${beforeId}"]`);
  const fromRect = await wd.rect(from), toRect = await wd.rect(to);
  const dx = Math.round(toRect.x + 2 - (fromRect.x + fromRect.width / 2));
  await wd.actions([{ type: 'pointer', id: 'mouse', parameters: { pointerType: 'mouse' }, actions: [
    { type: 'pointerMove', origin: el(from), x: 0, y: 0, duration: 0 },
    { type: 'pointerDown', button: 0 },
    { type: 'pointerMove', origin: 'pointer', x: -10, y: 0, duration: 100 },
    { type: 'pointerMove', origin: 'pointer', x: dx + 10, y: 0, duration: 400 },
    { type: 'pause', duration: 100 },
    { type: 'pointerUp', button: 0 },
  ] }]);
  await wd.releaseActions();
}
const order = (list) => list.map((p) => p.id).join();
const lane = () => wd.exec('return document.querySelector(".lp-lane")?.dataset.state ?? null');

/** Help → About's build label (the Manual tab's foot) and Copy diagnostics' text (caught at the page's
 * clipboard call: a test-side spy, the private display's clipboard is not read); Help closed again. */
async function buildLabel() {
  await wd.click(await wd.find('button[aria-controls="lf-help-popover"]'));
  // About this build sits at the Manual tab's foot (the Reference tab shows first).
  await wd.click(await until('the Manual tab', () => wd.find('#lf-help-tab-manual').catch(() => null), 5000));
  const label = await until('Help → About this build', () => wd.exec('return document.querySelector("#lf-help-popover .help__about")?.textContent.trim() ?? null'), 5000);
  await wd.exec('window.__copied = null; Object.defineProperty(navigator.clipboard, "writeText", { configurable: true, value: async (t) => { window.__copied = t; } }); return true');
  const copy = await wd.exec('return [...document.querySelectorAll("#lf-help-popover .help__btn")].findIndex((b) => b.textContent.trim() === "Copy diagnostics") + 1');
  await wd.click((await wd.findAll('#lf-help-popover .help__btn'))[copy - 1]);
  const copied = await until('the copied diagnostics', () => wd.exec('return window.__copied'), 5000).catch(() => '');
  await closeHelp();
  await until('Help closed', async () => !(await wd.exec('return !!document.querySelector("#lf-help-popover")')), 3000);
  return { label, copied };
}
const LABEL = /^BleepLoop \d+\.\d+\.\d+\S* · ([0-9a-f]{7,}|unknown)(-dirty)?$/;
/** The release identity every binary a run drives must show (P0 here, the baseline and the candidate in the
 * migration): the page at the bundled origin `tauri://localhost`, no `window.__lf`, Help → About naming a
 * version and a commit (`commit`, when given), and Copy diagnostics' "<label> (release build)" for the Linux
 * app. Answers the page, the texts and each part; `page.chain` is what the slot row draws: true for a chain's
 * `+`, false for the one-plugin seats' source picker (no global tells the two apart in every build). */
async function releaseIdentity(commit) {
  const row = await until("a chain's + or a source picker", () => wd.exec(`const drawn = (css) => [...document.querySelectorAll(css)].some((e) => e.getClientRects().length > 0);
    return drawn('.slot .unit-add') ? 'chain' : drawn('.slot [aria-label^="Source for slot "]') ? 'legacy' : null`), 15000);
  const page = { ...await wd.exec('return { origin: location.origin, lf: typeof window.__lf, internals: typeof window.__TAURI_INTERNALS__, title: document.title }'), chain: row === 'chain' };
  const { label, copied } = await buildLabel();
  const shape = LABEL.exec(label);
  const parts = {
    origin: page.origin === 'tauri://localhost',
    noLf: page.lf === 'undefined',
    about: !!shape && (!commit || !!shape[1]?.startsWith(commit.slice(0, 7))),
    diagnostics: copied.split('\n')[0] === `${label} (release build)` && copied.includes('App: Linux app'),
  };
  return { page, label, copied, parts, ok: Object.values(parts).every(Boolean),
    detail: `${JSON.stringify(page)}; About ${JSON.stringify(label)}${commit ? ` (want ${commit})` : ''}; diagnostics ${JSON.stringify(copied.split('\n').slice(0, 2))}; ${Object.entries(parts).map(([k, v]) => `${k} ${v}`).join(', ')}` };
}
/** The levels the sound checks assume, set as a player sets them: the master knob to 50 % and the click to 0
 * (the metronome on for its knob, then off again). Answers the readings. */
async function transportLevels() {
  const master = await knob('Master volume', KEYS.pageDown.repeat(5));
  await wd.click(await byLabel('Metronome click'));
  await until('the metronome on', async () => (await attr('Metronome click', 'aria-pressed')) === 'true', 3000);
  await knob('Metronome click', KEYS.pageDown.repeat(8));
  const clickText = await attr('Metronome click', 'aria-description');
  await wd.click(await byLabel('Metronome click'));
  const metronome = await until('the metronome off', async () => ((await attr('Metronome click', 'aria-pressed')) === 'false' ? 'false' : null), 3000).catch(() => attr('Metronome click', 'aria-pressed'));
  await blur();
  return { master, masterOk: master.startsWith('50 '), click: `${JSON.stringify(clickText)}, metronome pressed ${metronome}`, clickOk: clickText?.startsWith('Click volume 0 percent') && metronome === 'false' };
}

// ── The run ─────────────────────────────────────────────────────────────────────────────────────────────
const ids = {};
let exitCode = 0;
const api = {
  home, run, paths, app, baseline, control, expectCommit, rig, MASTER, PULSE, EDITOR_GAIN, EDITOR, KEYS, LABEL, click, sessions, SOUNDING,
  get wd() { return wd; }, get current() { return current; },
  log, record, step, launchApp, closeApp, leader, endSession, until, sleep, shot, attr, byLabel, blur, dismiss, held,
  capture, waveform, silent, sounding, peakHz, releaseIdentity, transportLevels, readRecord, alive,
};
try {
  await rigUp();
  record('APP.appimage', 'APP is an AppImage (type 2): a release run passes only on the package', app.appimage, `${app.source}, sha256 ${app.sha256}`);
  if (baseline) {
    await migrate(api);
  } else {
  await launchApp('launch-1', { automation: control !== '--no-automation' });
  const appRan = current.lines.some((l) => l.includes('BleepLoop v')) && current.lines.some((l) => l.includes('[scan]'));
  if (control === '--no-automation') {
    record('A.ran', 'launch-1: the app itself ran (its start and scan in the release log)', appRan, JSON.stringify(current.lines.slice(0, 6)));
  } else if (wd) {
    await step('P0', 'build identity', async () => {
      const { page, label, copied, parts } = await releaseIdentity(expectCommit);
      record('P0.origin', 'the page is at the bundled origin tauri://localhost', parts.origin, `origin ${page.origin}`);
      record('P0.no-lf', 'window.__lf is undefined (no DEV hook)', parts.noLf, `typeof window.__lf ${page.lf}`);
      record('P0.chain', 'the page draws the chain', page.chain && page.internals === 'object', JSON.stringify(page));
      record('P0.about', `Help → About names a version and a commit${expectCommit ? ` (${expectCommit})` : ''}`, parts.about, JSON.stringify(label));
      record('P0.diagnostics', 'Copy diagnostics names the release build of the Linux app', parts.diagnostics, JSON.stringify(copied.split('\n').slice(0, 3)));
      record('P0.log', "the release log has the app's start and its plugin scan", appRan, JSON.stringify(current.lines.filter((l) => /BleepLoop v|\[scan\]/.test(l))));
      // What RealtimeKit asks of an app on a player's PC; the whole run then lives under it (`rt_limit_linux.rs`).
      execFileSync('prlimit', [`--pid=${current.pid}`, '--rttime=200000:200000']);
      const read = () => execFileSync('prlimit', [`--pid=${current.pid}`, '--rttime', '--noheadings', '--raw', '--output=SOFT,HARD'], { encoding: 'utf8' }).trim();
      let limit = read();
      for (const end = Date.now() + 5000; limit !== '100000 200000' && Date.now() < end; limit = read()) await sleep(50);
      record('P0.rt-limit', 'the kernel warns a busy realtime thread before it kills the app', limit === '100000 200000', `soft and hard ${limit} us`);
    });
    // The levels the checks assume, set as a player sets them: the master to 50 %, the click to 0, and
    // slot A's input live (a fresh profile starts with LIVE off).
    await step('SETUP', 'master, click and input', async () => {
      await closeHelp();
      const live = await attr('Live input for slot A', 'aria-pressed');
      if (live !== 'true') await wd.click(await byLabel('Live input for slot A'));
      const now = await until('slot A live', async () => ((await attr('Live input for slot A', 'aria-pressed')) === 'true' ? 'true' : null), 3000).catch(() => 'false');
      record('SETUP.live', 'slot A\'s input live (LIVE)', now === 'true', `LIVE was ${live}${live === 'true' ? '' : ', pressed'}; now ${now}`);
      const levels = await transportLevels();
      record('SETUP.master', 'the master knob at 50 % (PageDown ×5 from 100)', levels.masterOk, levels.master);
      record('SETUP.click', 'the click at 0 %, the metronome off again', levels.clickOk, levels.click);
    });
    await step('P1', 'built-ins', async () => {
      await deviceLog('before the first capture');
      const pcm = await capture('p1-dry');
      await deviceLog('after the first capture');
      pulse('P1.dry-pulse', 'the dry pulse (empty chain): 0.1 × master', pcm, PULSE * MASTER);
      waveform('P1.dry', 'the dry pulse is the reference', pcm, 'dry');
      ids.ring = await add('RING MOD');
      ids.echo = await add('ECHO');
      await wd.click(await byLabel('RING MOD: parameters'));
      const freq = await knob('RING MOD frequency', KEYS.end);
      await wd.click(await byLabel('Close the RING MOD'));
      await wd.click(await byLabel('ECHO: parameters'));
      const time = await knob('ECHO time', KEYS.home);
      const feedback = await knob('ECHO feedback', KEYS.home);
      await wd.click(await byLabel('Close the ECHO'));
      await blur();
      log(`knobs: RING MOD frequency ${freq}; ECHO time ${time}, feedback ${feedback}`);
      record('P1.knobs', 'the faces\' knobs: ring 1500 Hz, echo 1/16 (125 ms), feedback 0', freq.startsWith('1500 ') && time.includes('125 ms') && feedback.startsWith('0 '), `frequency ${freq}; time ${time}; feedback ${feedback}`);
      const before = await plates();
      record('P1.added', 'slot A is [RING MOD, ECHO] in the order added', order(before) === [ids.ring, ids.echo].join() && before.every((p) => p.state === 'seated'), show(before));
      waveform('P1.ring-echo', 'RING MOD → ECHO at the sink', await capture('p1-ring-echo'), 'ring-echo');
      await drag(ids.echo, ids.ring);
      const after = await until('the plates reordered', async () => { const p = await plates(); return order(p) !== order(before) && p.every((x) => x.state === 'seated') && p; }, 5000).catch(() => plates());
      record('P1.dragged', 'ECHO dragged ahead: the plates read [ECHO, RING MOD], the same units', JSON.stringify(after.map((p) => [p.kind, p.id])) === JSON.stringify([['echo', ids.echo], ['ring', ids.ring]]), `${show(before)} ⇒ ${show(after)}`);
      waveform('P1.echo-ring', 'ECHO → RING MOD at the sink', await capture('p1-echo-ring'), 'echo-ring');
    });
    await step('P2', 'external effect', async () => {
      ids.gain = await add('LF Test Gain');
      const p = await plates();
      record('P2.added', 'LF Test Gain (CLAP) behind them: [ECHO, RING MOD, LF Test Gain]', JSON.stringify(p.map((x) => [x.kind, x.id])) === JSON.stringify([['echo', ids.echo], ['ring', ids.ring], ['plugin', ids.gain]]) && p[2].name === 'LF Test Gain', show(p));
      waveform('P2.wave', `ECHO → RING MOD → LF Test Gain: the same waveform at ${GAIN}, exact`, await capture('p2-echo-ring-gain'), 'echo-ring', GAIN);
      await lamp('ECHO', false);
      await lamp('RING MOD', false);
      pulse('P2.pulse', `the built-ins off: the pulse at 0.1 × ${GAIN} × master, exact`, await capture('p2-gain'), PULSE * GAIN * MASTER);
    });
    await step('P3', 'note routing', async () => {
      // A fresh profile's keyboard waits hidden (and hidden it plays nothing) until the player picks a synth: the
      // chain's `+` SYNTH shows it (ChainLine.tsx, `revealKeyboardForSynth`). Hidden right before the pick and
      // shown after it, so the pick is what showed it. If it stays hidden, that is recorded and the On-screen
      // keyboard tool shows it, so the note checks still run.
      const hiddenBefore = !(await wd.exec('return !!document.querySelector(".kb__keys")'));
      ids.synth = await add('Lead');
      let shown = false;
      try {
        await until('the on-screen keyboard', () => wd.exec('return !!document.querySelector(".kb__keys")'), 3000);
        shown = true;
      } catch { /* recorded below */ }
      record('P3.keyboard', "the + menu's Lead shows a fresh profile's waiting keyboard: hidden right before the pick, shown after", hiddenBefore && shown,
        `${hiddenBefore ? 'hidden' : 'already shown'} before the pick; ${shown ? 'shown' : 'still hidden'} after`);
      if (!shown) {
        await wd.click(await wd.find('.tool--kbd'));
        await until('the on-screen keyboard', () => wd.exec('return !!document.querySelector(".kb__keys")'), 5000);
      }
      const p = await plates();
      record('P3.head', 'SYNTH asked at the end lands at the head: [SYNTH, ECHO, RING MOD, LF Test Gain]', order(p) === [ids.synth, ids.echo, ids.ring, ids.gain].join() && p[0].kind === 'synth', show(p));
      await wd.exec('window.__keys = []; for (const type of ["keydown", "keyup"]) window.addEventListener(type, (e) => window.__keys.push([type, e.key, e.code, e.isTrusted]), true); return true');
      const live = await held(async () => sounding('P3.sounds', 'the held Lead note sounds on both channels', await capture('p3-held')));
      pitch('P3.pitch', "it is KeyA's note, C4, on both channels", live, KEY_A_HZ);
      const w = live.s.map(swings);
      record('P3.swings', 'it is a note (it swings both ways), not a DC', w.every((x) => x.ok), per(w, (x) => x.detail));
      await sleep(1500);
      silent('P3.release', 'silence 1.5 s after the release', await capture('p3-released'));
      const keys = await keyEvents();
      record('P3.keys', 'the key arrived as trusted KeyA down and up', JSON.stringify(keys) === JSON.stringify([['keydown', 'a', 'KeyA', true], ['keyup', 'a', 'KeyA', true]]), JSON.stringify(keys));
    });
    await step('P4', 'instrument plugin', async () => {
      ids.tone = await add('LF Test Tone');
      const p = await plates();
      record('P4.head', 'LF Test Tone replaced the SYNTH at the head', order(p) === [ids.tone, ids.echo, ids.ring, ids.gain].join() && p[0].name === 'LF Test Tone', show(p));
      const expected = TONE * GAIN * MASTER * LIMITER_MAKEUP;
      await held(async () => dc('P4.dc', `the held key gives 0.1 × tone × gain × master × limiter makeup (${expected.toFixed(6)}), exact`, await capture('p4-held'), expected));
      await sleep(300);
      silent('P4.release', 'the key up gives silence', await capture('p4-released'));
    });
    await step('P5', 'recording', async () => {
      await remove(ids.tone);
      ids.take = await add('Lead');
      const p = await plates();
      record('P5.head', 'a SYNTH heads the chain again', p[0]?.kind === 'synth' && order(p.slice(1)) === [ids.echo, ids.ring, ids.gain].join(), show(p));
      if ((await attr('Fixed take length', 'aria-pressed')) !== 'true') await wd.click(await byLabel('Fixed take length'));
      const bars = async () => Number(/Take length (\d+) bar/.exec((await attr('Fixed take length', 'aria-description')) ?? '')?.[1]);
      for (let i = 0; i < 16 && (await bars()) > 1; i++) await wd.sendKeys(await byLabel('Fixed take length'), KEYS.arrowDown);
      const fixed = await bars();
      await blur();
      record('P5.fixed', 'FIXED on at one bar', (await attr('Fixed take length', 'aria-pressed')) === 'true' && fixed === 1, `${await attr('Fixed take length', 'aria-description')}`);
      // The key goes down before the record press, so the whole bar is the held note: a take begun before
      // the key would loop a gap and the note's attack, as long as the driver's delay (a slow runner's).
      // A take the engine dropped (lane rec, then empty) is taken again, at most RETAKES times, only when
      // the app's JACK client missed frames (missingFrames) between the take's start and the moment its lane
      // left rec: the engine rightly rejects a take an input gap broke, and a shared VM's JACK client misses
      // whole periods. The counters are read as the lane leaves rec, so a loss after a drop excuses nothing,
      // and a graph xrun alone retakes nothing. A take lost with no missed frame fails at once; every check
      // below judges the last take only.
      let rec = null, pcm = null, playing = null, after = null, attempt = 0;
      const retakes = [];
      for (;;) {
        attempt++;
        const before = await deviceLog(`before take ${attempt}`);
        await held(async () => {
          await wd.click(await byLabel('Track 1 record'));
          rec = await until('lane 1 recording', async () => ((await lane()) === 'rec' ? 'rec' : null), 10000).catch(() => lane());
          pcm = captureOnce(`p5-take${attempt > 1 ? `-${attempt}` : ''}`); // not retried: the take's own rule covers its window
          playing = await until('lane 1 leaving rec', async () => { const l = await lane(); return l && l !== 'rec' ? l : null; }, 10000).catch(() => lane());
          after = await deviceLog(`take ${attempt}: lane 1 ${rec}, then ${playing}`);
        });
        const lost = before && after ? { missingFrames: after.missingFrames - before.missingFrames, xruns: after.xruns - before.xruns } : null;
        if (!(rec === 'rec' && playing === 'empty' && lost && lost.missingFrames > 0 && retakes.length < RETAKES)) break;
        retakes.push(`take ${attempt} dropped with ${lost.missingFrames} frames missed and ${lost.xruns} xruns in its window`);
        log(`RETAKE ${retakes.length}/${RETAKES}: ${retakes.at(-1)}`);
      }
      const take = sounding('P5.live', 'the held note sounds live while lane 1 records', pcm);
      record('P5.lane', 'lane 1 recorded, then plays its take', rec === 'rec' && playing === 'play',
        `lane ${rec}, then ${playing}; take ${attempt}${retakes.length ? ` (${retakes.join('; ')})` : ''}`);
      // The take's length as the engine made it: the transport's LOOP readout, fed by the engine's master loop.
      const loop = await until('the master loop readout', () => wd.exec('return document.querySelector(".transport__loop")?.title ?? null'), 3000).catch(() => null);
      record('P5.length', `the take is one bar long: "${ONE_BAR}"`, loop === ONE_BAR, JSON.stringify(loop));
      await sleep(1500);
      const replay = sounding('P5.replay-sounds', 'the replay sounds with no key held', await capture('p5-replay'));
      const ratio = replay.r.map((v, ch) => v / take.r[ch]);
      const sim = replay.spec.map((c, ch) => similarity(c, take.spec[ch]));
      record('P5.replay-is-take', 'the replay is the take: its level and timbre', ratio.every((v) => v > 0.7 && v < 1.3) && sim.every((v) => v >= SAME_INSTRUMENT),
        `RMS ratio to the live note ${per(ratio, (v) => v.toFixed(4))} (0.7..1.3), spectral similarity ${per(sim, (v) => v.toFixed(4))} (≥ ${SAME_INSTRUMENT})`);
      await wd.click(await byLabel('Stop all tracks'));
      const stopped = await until('lane 1 stopped', async () => ((await lane()) === 'stop' ? 'stop' : null), 5000).catch(() => lane());
      await sleep(1500);
      record('P5.stopped', 'lane 1 stopped', stopped === 'stop', `lane ${stopped}`);
      silent('P5.stopped-silent', 'silence once the lane stops', await capture('p5-stopped'));
      // The take cleared, so the relaunch restores no loop over P7's sound.
      await wd.click(await byLabel('Clear all tracks'));
      await wd.click(await until('the confirm press', () => byLabel('Clear all tracks, press again to confirm').catch(() => null), 3000));
      log(`lane 1 after Clear all: ${await until('lane 1 empty', async () => ((await lane()) === 'empty' ? 'empty' : null), 5000).catch(() => lane())}`);
      await remove(ids.take);
    });
    await step('P6', 'external editor', async () => {
      await inputLive('P6.live');
      const plate = `.slot--a .unit[data-unit="${ids.gain}"]`;
      // The editor from the plate's menu (a narrow row folds the plate's editor glyph into it).
      // Its add opened it, the chain's first plugin: that press closed it, and the next opens it again.
      let wasOpen = await plateItem(ids.gain, 'Editor');
      if (wasOpen === 'true') {
        await sleep(1000);
        wasOpen = await plateItem(ids.gain, 'Editor');
      }
      await wd.click(await wd.find(`${plate} .unit__name`));
      const slider = `#unit-${ids.gain}-params input[aria-label="Gain"]`;
      const gainBefore = await until('the gain drawer', () => wd.exec(`return document.querySelector('${slider}')?.value ?? null`), 5000);
      let clicked;
      try {
        clicked = execFileSync(click, [EDITOR.width, EDITOR.height, EDITOR.x].map(String), { env: rig.env, timeout: 8000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
      } catch (e) {
        clicked = `click failed: ${e.stderr?.toString().trim() ?? e.message}`;
      }
      const gainAfter = await until(`the drawer at ${EDITOR_GAIN}`, async () => { const v = await wd.exec(`return document.querySelector('${slider}')?.value ?? null`); return Number(v) === EDITOR_GAIN && v; }, 3000).catch(() => wd.exec(`return document.querySelector('${slider}')?.value ?? null`));
      // The sound with the editor still open: the edit reaches the DSP at once, not on the editor's close.
      pulse('P6.pulse', `the pulse at 0.1 × ${EDITOR_GAIN} × master, the editor still open (the built-ins off), exact`, await capture('p6-gain'), PULSE * EDITOR_GAIN * MASTER);
      await dismiss(`#unit-${ids.gain}-params`);
      const openBeforeClose = await plateItem(ids.gain, 'Editor');
      record('P6.editor', `LF Test Gain's editor opened from its plate and its XTEST click set GAIN ${EDITOR_GAIN} (the open drawer follows it)`,
        wasOpen === 'false' && openBeforeClose === 'true' && clicked.startsWith('Clicked') && Number(gainAfter) === EDITOR_GAIN && Number(gainBefore) !== EDITOR_GAIN,
        `Editor checked ${wasOpen} before the open, ${openBeforeClose} before the close (the pulse was taken between); ${clicked}; drawer ${gainBefore} → ${gainAfter}`);
      await blur();
    });
    await step('P7', 'restart', async () => {
      await lamp('ECHO', true);
      await lamp('RING MOD', true);
      const before = await plates();
      waveform('P7.before', `before the exit: ECHO → RING MOD → LF Test Gain at ${EDITOR_GAIN}, exact`, await capture('p7-before'), 'echo-ring', EDITOR_GAIN);
      // The rig writer's quiet save: the record follows the chain within a moment of its last change.
      const want = [[ids.echo, 'echo', false], [ids.ring, 'ring', false], [ids.gain, 'plugin', false]];
      const units = (r) => r?.slots?.[0]?.units?.map((u) => [u.id, u.kind, u.bypass]) ?? null;
      const saved = await until('rig.json holds the chain', () => JSON.stringify(units(readRecord())) === JSON.stringify(want) && readRecord(), 8000).catch(() => readRecord());
      const a = saved?.slots?.[0]?.units ?? [];
      record('P7.saved', 'rig.json holds slot A [ECHO, RING MOD, LF Test Gain] with the knobs set, lamps on', JSON.stringify(units(saved)) === JSON.stringify(want) &&
        a[0]?.params?.echoTime === 3 && a[0]?.params?.echoFeedback === 0 && a[1]?.params?.ringFreq === 1500, JSON.stringify(a));
      const closed = await closeApp();
      record('P7.close', 'a clean exit through app_confirm_close (gone before the session ends, exit 0, rig.lock freed, no shutdown failure)', closed.ok, closed.detail);
      // The whole release record as the exit left it, before anything (the --drop-record control) touches it.
      const full = { version: 1, slots: [{ volume: 1, units: [
        { id: ids.echo, kind: 'echo', params: { echoFeedback: 0, echoLevel: 0.5, echoTime: 3 }, bypass: false },
        { id: ids.ring, kind: 'ring', params: { ringFreq: 1500, ringLevel: 0.5 }, bypass: false },
        { id: ids.gain, kind: 'plugin', plugin: { format: 'clap', path: join(home, '.clap/LfTestGain.clap'), id: 'dev.bleeploop.test-gain', name: 'LF Test Gain' }, bypass: false },
      ] }, { volume: 1, units: [] }] };
      const exited = readRecord();
      record('P7.record', 'after the exit rig.json is the whole chain (units, params, the plugin\'s identity, both slots), and no rig.dev.json exists',
        JSON.stringify(exited) === JSON.stringify(full) && !existsSync(paths.devRecord), `${JSON.stringify(exited)}; rig.dev.json ${existsSync(paths.devRecord) ? 'present' : 'absent'}`);
      const toneFile = join(paths.tones, `unit-${ids.gain}.tone`);
      const tone = () => { try { return existsSync(toneFile) ? toneGain(readFileSync(toneFile)) : 'no file'; } catch (e) { return e.message; } };
      const decoded = tone();
      record('P7.tone', `LF Test Gain's tone (unit-${ids.gain}.tone) decodes to GAIN ${EDITOR_GAIN}`, decoded === EDITOR_GAIN, `decoded ${decoded}; tones: ${existsSync(paths.tones) ? readdirSync(paths.tones).join(', ') : 'none'}`);
      if (control === '--drop-record') {
        rmSync(paths.record, { force: true });
        log('negative control: rig.json deleted before the relaunch');
      }
      await launchApp('launch-2');
      if (!wd) throw new Error('no session for the relaunch');
      const back = await until('the chain restored', async () => { const p = await plates(); return p.length === before.length && p.every((x) => x.state === 'seated') && p; }, 15000).catch(() => plates());
      const seen = (list) => JSON.stringify(list.map((p) => [p.kind, p.id, p.name, p.on, p.state]));
      record('P7.plates', 'the plates return seated with the same ids, names, order and lamps',
        back.length === before.length && back.every((p) => p.state === 'seated') && seen(back) === seen(before), `${seen(before)} ⇒ ${seen(back)}`);
      const again = readRecord();
      record('P7.record-after', 'rig.json after the relaunch is still the whole record the exit left (units, params, the plugin\'s identity), no rig.dev.json',
        exited !== null && JSON.stringify(again) === JSON.stringify(exited) && !existsSync(paths.devRecord), `rig.json ${JSON.stringify(again)}, rig.dev.json ${existsSync(paths.devRecord) ? 'present' : 'absent'}`);
      const master = await attr('Master volume', 'aria-valuenow');
      record('P7.master', 'the master is still 50 % after the relaunch', master === '50', `aria-valuenow ${master}`);
      // LIVE starts off on every launch (seen on a fresh profile and after a relaunch): pressed as a player would.
      const live = await attr('Live input for slot A', 'aria-pressed');
      if (live !== 'true') await wd.click(await byLabel('Live input for slot A'));
      log(`after the relaunch LIVE read ${live}${live === 'true' ? '' : ': pressed'}`);
      await until('slot A live', async () => (await attr('Live input for slot A', 'aria-pressed')) === 'true', 3000);
      waveform('P7.after', `after the relaunch: the same waveform at ${EDITOR_GAIN}, exact`, await capture('p7-after'), 'echo-ring', EDITOR_GAIN);
      // The tone the restored unit reads: the relaunched record's plugin unit, its tone still GAIN 1.5.
      const restored = again?.slots?.[0]?.units?.find((u) => u.kind === 'plugin');
      const after = restored?.id === ids.gain ? tone() : `the relaunched record has ${restored ? `plugin unit ${restored.id}` : 'no plugin unit'}`;
      record('P7.tone-after', `after the relaunch the restored LF Test Gain (unit ${ids.gain}) reads its tone at GAIN ${EDITOR_GAIN}`, after === EDITOR_GAIN, `${after}`);
    });
    if (wd) {
      const closed = await closeApp();
      record('L.end', 'the last launch ends cleanly through app_confirm_close', closed.ok, closed.detail);
    }
  }
  }
} catch (error) {
  record('RUN.error', 'the run', false, String(error?.stack ?? error), true);
  await shot('error-run');
} finally {
  // A session still up (an error path, or the gate-off control): end it by its session id. A session that
  // cannot be verified empty fails the teardown.
  for (const s of [...sessions].reverse()) {
    let left;
    try { left = await endSession(s); } catch (error) { left = [`unverified: ${error.message}`]; }
    if (left.length) {
      log(`TEARDOWN: ${s.name} (session ${s.pid}) left ${left.join(',')}`);
      exitCode = 3;
    }
  }
  // This run's own mounts only: each launch's AppImage mount, and anything under its runtime dir.
  const mounts = readFileSync('/proc/mounts', 'utf8').split('\n').filter((l) => l.includes(run) || [...ownMounts].some((m) => l.split(' ')[1] === m));
  if (mounts.length) { log(`TEARDOWN: mounts left: ${mounts.join(' | ')}`); exitCode = 3; }
  log(`teardown: ${exitCode === 3 ? 'processes or mounts LEFT' : `every session ended and confirmed gone, no mount of this run left (${[...ownMounts].join(', ') || 'none seen'})`}`);
}

// ── The table and the verdict ───────────────────────────────────────────────────────────────────────────
// Completeness: every id the mode expects reported, and nothing else but an error (a check that never ran
// says nothing, so a PASS or a CONTROL HELD that missed one would be a false verdict).
{
  const reported = checks.map((c) => c.id);
  const missing = EXPECTED.filter((id) => !reported.includes(id));
  const unexpected = checks.filter((c) => !c.error && !EXPECTED.includes(c.id)).map((c) => c.id);
  record('RUN.complete', `every one of the mode's ${EXPECTED.length} expected checks reported, and no other`, !missing.length && !unexpected.length,
    `missing ${missing.join(', ') || 'none'}; unexpected ${unexpected.join(', ') || 'none'}`);
}
writeFileSync(join(dir, 'results.json'), JSON.stringify(checks, null, 1));
const families = [...new Set(checks.map((c) => c.family))];
console.log('\nfamily  verdict  checks');
for (const f of families) {
  const of = checks.filter((c) => c.family === f);
  const bad = of.filter((c) => !c.ok);
  console.log(`${f.padEnd(7)} ${(bad.some((c) => c.error) ? 'ERROR' : bad.length ? 'FAIL' : 'PASS').padEnd(8)} ${of.length - bad.length}/${of.length}${bad.length ? `: ${bad.map((c) => c.id).join(', ')}` : ''}`);
}
const failed = checks.filter((c) => !c.ok && !c.error).map((c) => c.id);
const errors = checks.filter((c) => c.error);
console.log(`\n${checks.length} checks in ${((Date.now() - started) / 1000).toFixed(0)} s; failed: ${failed.join(', ') || 'none'}; errors: ${errors.map((c) => `${c.id} ${c.name}`).join('; ') || 'none'}`);
if (exitCode === 3) {
  console.log('NO VERDICT: the teardown left a process or a mount (or could not verify a session empty); neither PASS nor CONTROL HELD.');
} else if (control) {
  const want = CONTROLS[control];
  if (!errors.length && JSON.stringify([...failed].sort()) === JSON.stringify([...want].sort())) {
    console.log(`CONTROL HELD: ${control} failed exactly ${want.join(', ')}, with no error; the other ${checks.length - want.length} checks passed, every expected check reported.`);
    exitCode = 1;
  } else {
    const extra = failed.filter((id) => !want.includes(id)), missing = want.filter((id) => !failed.includes(id));
    console.log(`CONTROL DID NOT HOLD: ${control} must fail exactly ${want.join(', ')} with no error (failed besides: ${extra.join(', ') || 'none'}; passed or not reached: ${missing.join(', ') || 'none'}).`);
    exitCode = 2;
  }
} else if (failed.length || errors.length) {
  exitCode = 1;
} else if (baseline) {
  console.log(`PASS: the bundled-origin migration: a legacy setup built by the baseline's own UI (${baseline.sha256.slice(0, 12)}…) upgraded in place on the candidate's first launch, heard, kept over a reopen, and the profile locked against a second launch.`);
} else {
  console.log('PASS: the release AppImage at its bundled origin: built-ins in both orders, the CLAP gain, SYNTH and LF Test Tone from the PC key, a one-bar take replayed, the gain set in its own editor, and the chain, its tone and its sound back after a clean restart.');
}
process.exitCode = exitCode;
