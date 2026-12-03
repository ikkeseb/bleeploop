// From the repo root: node verify/linux-app/appimage-chain.mjs APP CHAIN_FIXTURES [CONTROL] [--commit SHA] [--out DIR]
// APP is the release AppImage (or a copy of it): this runner drives the package itself, as a player gets it.
// CHAIN_FIXTURES holds the fixtures `sh verify/linux-plugins/build.sh CHAIN_FIXTURES --chain` builds (LF Test
// Gain and LF Test Tone, CLAP). Needs /usr/bin/WebKitWebDriver (package webkitgtk-6.0), PipeWire with its JACK
// library (`pw-jack`), Xvfb, dbus-daemon, flock, and cc with the JACK and X11/XTest headers.
//
// The release-mode chain run: the app's own page at its bundled origin, driven by W3C WebDriver
// (`webdriver.mjs`), never `window.__lf`, a dev server or a DEV hook. It reads what a release build exposes:
// the DOM, the profile on disk (`rig.json`, the unit tones, the release log) and the private sink's monitor
// (`chain-signal.c`, one 0.1 pulse into the app's first JACK input). The chain runs on the ordinary profile
// with BLEEPLOOP_TEST_CHAIN=1 (`src-tauri/src/lib.rs`). Every check runs on both channels where it measures
// sound; every check is recorded and the run goes on. Two launches on one private profile:
//   P0  a release build at the bundled origin: `tauri://localhost`, no `window.__lf`, Help → About's build
//       label, Copy diagnostics' "(release build)", the release log's start and scan lines;
//   P1  RING MOD and ECHO from slot A's `+` menu, set by their faces' knobs, then ECHO dragged ahead: the
//       plates' order, and the sink against `checkSignal`'s prediction for each order;
//   P2  LF Test Gain (CLAP) added behind them: the same waveform at half, then the built-ins' lamps off and
//       the pulse at 0.1 × 0.5 × master, exact;
//   P3  SYNTH (Lead) at the head, played by a WebDriver key (trusted KeyA): sounding while held, silent
//       1.5 s after the release;
//   P4  LF Test Tone at the head: a held key gives 0.1 × tone × gain × master × limiter makeup, DC;
//   P5  a one-bar FIXED take of a held Lead note: it replays with no key held, at the live level and timbre;
//   P6  LF Test Gain's own editor clicked by XTEST (`chain-click.c`): its drawer reads GAIN 1.5 and the pulse
//       is 0.1 × 1.5 × master at once;
//   P7  the lamps back on, then a clean exit (`app_confirm_close`) and a relaunch on the same profile:
//       `rig.json` (never `rig.dev.json`) holds the units, the gain's tone decodes to 1.5, the plates return
//       with the same ids and order, and the sink gives the same waveform at 1.5.
// The levels assume the master at 0.5 and the click at 0, set through the transport's own knobs, and slot A's
// LIVE pressed (it starts off on every launch), the private graph's 48 kHz and the default 120 BPM, 4/4. A fresh
// profile's keyboard stays hidden after the chain's `+` SYNTH (a known gap): the On-screen keyboard tool shows it.
//
// CONTROL, each holding only when exactly its named checks fail and nothing errors:
//   --no-key          no key is pressed: P3, P4 and P5 fail;
//   --drop-record     rig.json is deleted before the relaunch: P7 fails;
//   --no-automation   TAURI_WEBVIEW_AUTOMATION is left unset: no WebDriver session within the bound (L), while
//                     the app itself ran (its log); nothing after is driven.
// --commit SHA: Help → About must name that commit. --out DIR: the run's directory (default: a new one under
// the system temp dir); it keeps the profile, logs, captures (`<step>.f32`), screenshots and results.json.
// Exit: 0 every check passed; 1 a check failed (or a CONTROL HELD); 2 a CONTROL DID NOT HOLD; 3 a process
// was left after teardown. Every child runs as its own session; each is ended by its session id and
// confirmed gone, the app first through its own graceful close.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { LIMITER_MAKEUP, channels, pulseError, rms, similarity, spectrum, swings, SAME_INSTRUMENT } from './chain-sources.mjs';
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
const [appArg, fixtures, control] = argv;
assert(appArg && existsSync(appArg) && fixtures && existsSync(join(fixtures, 'clap')), 'Arguments: APP CHAIN_FIXTURES [CONTROL] [--commit SHA] [--out DIR]');
/** Each control and the check families it must fail (and nothing else). */
const CONTROLS = { '--no-key': ['P3', 'P4', 'P5'], '--drop-record': ['P7'], '--no-automation': ['L'] };
assert(control === undefined || CONTROLS[control], `Unknown control ${control}; one of ${Object.keys(CONTROLS).join(', ')}`);
const app = resolve(appArg);
const repo = resolve(import.meta.dirname, '../..');

// ── What the checks expect ──────────────────────────────────────────────────────────────────────────────
const MASTER = 0.5, PULSE = 0.1, GAIN = 0.5, EDITOR_GAIN = 1.5, TONE = 0.1 * 0.5;
const RATE = 48000;
/** Silence at the monitor; a held SYNTH note's RMS is above SOUNDING (chain-sources.mjs's bounds). */
const SILENT = 1e-4, SOUNDING = 1e-3;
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
log(`APP ${app} sha256 ${createHash('sha256').update(readFileSync(app)).digest('hex')}`);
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
const paths = { log: join(data, 'logs/bleeploop.log'), record: join(data, 'rig.json'), devRecord: join(data, 'rig.dev.json'), lock: join(data, 'rig.lock'), tones: join(data, 'tones') };
const logLines = () => (existsSync(paths.log) ? readFileSync(paths.log, 'utf8').split('\n').filter(Boolean) : []);
const readRecord = () => { try { return JSON.parse(readFileSync(paths.record, 'utf8')); } catch { return null; } };
const alive = (pid) => { try { return !readFileSync(`/proc/${pid}/stat`, 'utf8').includes(') Z '); } catch { return false; } };
const lockFree = () => { try { execFileSync('flock', ['-n', '-x', paths.lock, 'true']); return true; } catch { return false; } };

// ── Processes: each child its own session, ended by its session id ──────────────────────────────────────
const sessions = [];
function leader(name, cmd, args, env, extraFds = []) {
  const out = openSync(join(run, `${name}.log`), 'a');
  const child = spawn(cmd, args, { env, detached: true, stdio: ['ignore', out, out, ...extraFds] });
  sessions.push({ name, pid: child.pid, child });
  log(`started ${name}, session ${child.pid}`);
  return child;
}
const inSession = (sid) => {
  try { return execFileSync('pgrep', ['-s', String(sid)], { encoding: 'utf8' }).trim().split('\n').filter(Boolean).map(Number); } catch { return []; }
};
async function endSession(s, bound = 3000) {
  for (const p of inSession(s.pid)) try { process.kill(p, 'SIGTERM'); } catch {}
  for (const end = Date.now() + bound; inSession(s.pid).length && Date.now() < end;) await sleep(100);
  for (const p of inSession(s.pid)) try { process.kill(p, 'SIGKILL'); } catch {}
  for (const end = Date.now() + 2000; inSession(s.pid).length && Date.now() < end;) await sleep(100);
  const left = inSession(s.pid);
  if (!left.length) sessions.splice(sessions.indexOf(s), 1);
  return left;
}
process.on('exit', () => { for (const s of sessions) for (const p of inSession(s.pid)) try { process.kill(p, 'SIGKILL'); } catch {} });
process.on('SIGTERM', () => process.exit(143));
process.on('SIGINT', () => process.exit(130));

// ── Checks: recorded, the run goes on ───────────────────────────────────────────────────────────────────
const checks = [];
function record(family, name, ok, detail = '', error = false) {
  checks.push({ family, name, ok: !!ok, error, detail });
  log(`${ok ? 'ok   ' : error ? 'ERROR' : 'FAIL '} ${family} ${name}${detail ? ` (${detail})` : ''}`);
}
/** One step: an exception is that family's error (the checks it could not reach say nothing), then the run goes on. */
async function step(family, what, body) {
  try {
    await body();
  } catch (error) {
    record(family, `${what}: the steps ran`, false, String(error?.stack ?? error).split('\n').slice(0, 3).join(' | '), true);
    await shot(`error-${family}`);
  }
}
const per = (values, fmt) => values.map((v, ch) => `ch ${ch + 1} ${fmt(v)}`).join(', ');

// ── Sound: chain-signal.c's one second at the sink's monitor (a 0.1 pulse into in_1 at 0.25 s) ──────────
function capture(tag) {
  const pcm = execFileSync('pw-jack', [signal, String(RATE)], { env: { ...rig.env, BLEEPLOOP_CHAIN_PROBE_RUNTIME: run }, timeout: 8000, maxBuffer: 2e6, stdio: ['ignore', 'pipe', 'pipe'] });
  writeFileSync(join(dir, `${tag}.f32`), pcm);
  return pcm;
}
const dry = [];
/** `checkSignal`'s prediction for `phase` at `scale`, one check per channel. */
function waveform(family, name, pcm, phase, scale = 1) {
  for (let ch = 0; ch < 2; ch++) {
    try {
      record(family, `${name}, ch ${ch + 1}`, true, checkSignalChannel(pcm, ch, phase, dry, scale));
    } catch (error) {
      record(family, `${name}, ch ${ch + 1}`, false, error.message);
    }
  }
}
function pulse(family, name, pcm, expected) {
  const found = channels(pcm, RATE).map((c) => pulseError(c, RATE, expected));
  record(family, name, found.every((f) => f.error <= expected * 0.03),
    `want ${expected.toFixed(5)}: ${per(found, (f) => `level ${f.level?.toFixed(5) ?? '-'} max error ${f.error.toFixed(6)}`)}`);
}
function silent(family, name, pcm) {
  const p = channels(pcm, RATE).map((c) => c.reduce((m, v) => Math.max(m, Math.abs(v)), 0));
  record(family, name, p.every((v) => v < SILENT), `peaks ${per(p, (v) => v.toExponential(2))} (silent below ${SILENT})`);
}
function sounding(family, name, pcm) {
  const s = channels(pcm, RATE);
  const r = s.map(rms), p = s.map((c) => c.reduce((m, v) => Math.max(m, Math.abs(v)), 0));
  record(family, name, r.every((v) => v > SOUNDING) && p.every((v) => v < 1), `RMS ${per(r, (v) => v.toFixed(5))}, peaks ${per(p, (v) => v.toFixed(4))} (sounding above ${SOUNDING})`);
  return { r, spec: s.map((c) => spectrum(c, RATE)), s };
}
function dc(family, name, pcm, expected) {
  const s = channels(pcm, RATE);
  const e = s.map((c) => c.subarray(SETTLE).reduce((m, v) => Math.max(m, Math.abs(v - expected)), 0));
  record(family, name, e.every((v) => v <= expected * 0.03),
    `want ${expected.toFixed(6)} from frame ${SETTLE}: ${per(s, (c) => `mean ${(c.reduce((a, v) => a + v, 0) / c.length).toFixed(6)}`)}; max error ${per(e, (v) => v.toFixed(6))}`);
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
  // A display from 150 up, named explicitly (a bare -displayfd starts at :0 and can take a live desktop's
  // abstract socket); Xvfb still writes the number it took to the fd.
  let n = 150;
  while (existsSync(`/tmp/.X11-unix/X${n}`) || existsSync(`/tmp/.X${n}-lock`)) n++;
  const displayFile = join(run, 'display');
  const x = leader('xvfb', 'Xvfb', [`:${n}`, '-displayfd', '3', '-screen', '0', '1600x1000x24', '-nolisten', 'tcp'], base, [openSync(displayFile, 'w')]);
  for (let i = 0; !readFileSync(displayFile, 'utf8').trim(); i++) { assert(i < 400 && x.exitCode === null, 'No Xvfb display'); await sleep(25); }
  const display = Number(readFileSync(displayFile, 'utf8').trim());
  assert(display >= 150, `Xvfb took :${display}: refused (the desktop's range is below 150)`);
  rig.env = { ...base, DISPLAY: `:${display}`, DBUS_SESSION_BUS_ADDRESS: `unix:path=${bus}`, GDK_BACKEND: 'x11', LIBGL_ALWAYS_SOFTWARE: '1',
    WEBKIT_DISABLE_DMABUF_RENDERER: '1', NO_AT_BRIDGE: '1', LP_NUM_THREADS: '1' };
  log(`rig up: display :${display}, runtime ${run}`);
}

// ── A launch: a driver, a session, the app ──────────────────────────────────────────────────────────────
// The binary the driver starts: a shell that records the app's pid and exit status (the driver sees only its
// own child). The app ends first, through its own close, so nothing ever signals this shell.
const wrapper = join(dir, 'app.sh');
writeFileSync(wrapper, `#!/bin/sh\n"${app}" "$@" &\nchild=$!\necho "$child" > "${dir}/app-$$.pid"\nwait "$child"\necho "$?" > "${dir}/app-$$.status"\n`);
chmodSync(wrapper, 0o755);
let wd = null; // the live session's driver
let current = null; // { tag, driver session, wrapper pid, app pid }

async function launchApp(tag, automation = true) {
  const env = { ...rig.env, BLEEPLOOP_TEST_CHAIN: '1', ...(automation ? { TAURI_WEBVIEW_AUTOMATION: 'true' } : {}) };
  const port = await freePort();
  const child = leader(`driver-${tag}`, 'WebKitWebDriver', [`--port=${port}`, '--host=127.0.0.1'], env);
  const url = `http://127.0.0.1:${port}`;
  await driverReady(url, child);
  const linesBefore = logLines().length;
  const driver = new Driver(url);
  current = { tag, session: sessions.at(-1), linesBefore };
  const t = Date.now();
  let session = null, error = null;
  try {
    session = await driver.newSession(launch(wrapper), BOUND.session);
  } catch (e) {
    error = e.message;
  }
  // The app's start and scan in the release log, whether or not a session attached.
  const fresh = () => logLines().slice(linesBefore);
  for (const end = Date.now() + BOUND.start; Date.now() < end && !(fresh().some((l) => l.includes('BleepLoop v')) && fresh().some((l) => l.includes('[scan]')));) await sleep(100);
  const wrap = session?.capabilities?.['webkit:processID'];
  current.wrapper = wrap;
  current.pid = wrap && existsSync(join(dir, `app-${wrap}.pid`)) ? Number(readFileSync(join(dir, `app-${wrap}.pid`), 'utf8')) : null;
  current.lines = fresh();
  record('L', `${tag}: a WebDriver session within ${BOUND.session / 1000} s`, !!session,
    session ? `session ${session.sessionId} in ${Date.now() - t} ms, ${session.capabilities.browserName} ${session.capabilities.browserVersion}, app pid ${current.pid}` : error);
  wd = session ? driver : null;
  if (wd) {
    const page = await until('the page', () => wd.exec('return document.readyState === "complete" && !!document.querySelector(".slot--a .unit-add")'), 15000).catch((e) => e.message);
    record('L', `${tag}: the page loaded (slot A's + bay)`, page === true, page === true ? '' : page);
  }
  return current;
}

/** The clean end (`app_confirm_close` from the page; the pid gone and rig.lock free; then the session and
 * the driver). Answers what it saw. */
async function closeApp() {
  const c = current;
  const lockHeld = !lockFree();
  const t = Date.now();
  const fired = await wd.fireAndLose('window.__TAURI_INTERNALS__.invoke("app_confirm_close").then(() => 0, () => 0); return "invoked"');
  let gone = null;
  for (const end = Date.now() + 15000; Date.now() < end; await sleep(50)) if (!alive(c.pid)) { gone = Date.now() - t; break; }
  for (const end = Date.now() + 5000; Date.now() < end && !lockFree();) await sleep(100);
  const statusFile = join(dir, `app-${c.wrapper}.status`);
  for (const end = Date.now() + 3000; Date.now() < end && !existsSync(statusFile);) await sleep(50);
  const status = existsSync(statusFile) ? readFileSync(statusFile, 'utf8').trim() : null;
  let deleted;
  try { deleted = JSON.stringify(await wd.deleteSession()); } catch (e) { deleted = `error ${e.message}`; }
  wd = null;
  const left = await endSession(c.session);
  current = null;
  return { ok: gone !== null && status === '0' && lockHeld && lockFree() && !left.length,
    detail: `invoke: ${fired.answered ? `answered ${JSON.stringify(fired.value)}` : fired.value}; app ${c.pid} gone after ${gone} ms, exit status ${status}; rig.lock held before ${lockHeld}, free after ${lockFree()}; delete-session ${deleted}; driver session left ${left.join(',') || 'none'}` };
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
async function inputLive(family) {
  const label = 'Live input for slot A';
  const state = await until('GO LIVE shown', () => attr(label, 'aria-pressed'), 5000);
  if (state !== 'true') await wd.click(await byLabel(label));
  record(family, 'GO LIVE shown and on for slot A once no source heads it', state === 'true', `aria-pressed ${state}${state === 'true' ? '' : ' (pressed again so the level is still measured)'}`);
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

// ── The run ─────────────────────────────────────────────────────────────────────────────────────────────
const ids = {};
let exitCode = 0;
try {
  await rigUp();
  await launchApp('launch-1', control !== '--no-automation');
  const appRan = current.lines.some((l) => l.includes('BleepLoop v')) && current.lines.some((l) => l.includes('[scan]'));
  if (control === '--no-automation') {
    record('A', 'launch-1: the app itself ran (its start and scan in the release log)', appRan, JSON.stringify(current.lines.slice(0, 6)));
  } else if (wd) {
    await step('P0', 'build identity', async () => {
      const page = await wd.exec('return { origin: location.origin, lf: typeof window.__lf, internals: typeof window.__TAURI_INTERNALS__, chain: window.__LF_TEST_CHAIN__ === true, title: document.title }');
      record('P0', 'the page is at the bundled origin tauri://localhost', page.origin === 'tauri://localhost', `origin ${page.origin}`);
      record('P0', 'window.__lf is undefined (no DEV hook)', page.lf === 'undefined', `typeof window.__lf ${page.lf}`);
      record('P0', 'the chain switch reached the page', page.chain && page.internals === 'object', JSON.stringify(page));
      await wd.click(await wd.find('button[aria-controls="lf-help-popover"]'));
      // About this build sits at the Manual tab's foot (the Reference tab shows first).
      await wd.click(await until('the Manual tab', () => wd.find('#lf-help-tab-manual').catch(() => null), 5000));
      const label = await until('Help → About this build', () => wd.exec('return document.querySelector("#lf-help-popover .help__about")?.textContent.trim() ?? null'), 5000);
      const shape = /^BleepLoop \d+\.\d+\.\d+\S* · ([0-9a-f]{7,}|unknown)(-dirty)?$/.exec(label);
      record('P0', `Help → About names a version and a commit${expectCommit ? ` (${expectCommit})` : ''}`, shape && (!expectCommit || shape[1]?.startsWith(expectCommit.slice(0, 7))), JSON.stringify(label));
      // Copy diagnostics' text, caught at the page's clipboard call (the private display's clipboard is not read).
      await wd.exec('window.__copied = null; Object.defineProperty(navigator.clipboard, "writeText", { configurable: true, value: async (t) => { window.__copied = t; } }); return true');
      const copy = await wd.exec('return [...document.querySelectorAll("#lf-help-popover .help__btn")].findIndex((b) => b.textContent.trim() === "Copy diagnostics") + 1');
      await wd.click((await wd.findAll('#lf-help-popover .help__btn'))[copy - 1]);
      const copied = await until('the copied diagnostics', () => wd.exec('return window.__copied'), 5000).catch(() => '');
      const first = copied.split('\n')[0];
      record('P0', 'Copy diagnostics names the release build', first === `${label} (release build)` && copied.includes('App: Linux app'), JSON.stringify(copied.split('\n').slice(0, 3)));
      await closeHelp();
      await until('Help closed', async () => !(await wd.exec('return !!document.querySelector("#lf-help-popover")')), 3000);
      const lines = current.lines;
      record('P0', "the release log has the app's start and its plugin scan", appRan, JSON.stringify(lines.filter((l) => /BleepLoop v|\[scan\]/.test(l))));
    });
    // The levels the checks assume, set as a player sets them: the master to 50 %, the click to 0, and
    // slot A's input live (a fresh profile starts with LIVE off).
    await step('SETUP', 'master, click and input', async () => {
      await closeHelp();
      const live = await attr('Live input for slot A', 'aria-pressed');
      if (live !== 'true') await wd.click(await byLabel('Live input for slot A'));
      const now = await until('slot A live', async () => ((await attr('Live input for slot A', 'aria-pressed')) === 'true' ? 'true' : null), 3000).catch(() => 'false');
      record('SETUP', 'slot A\'s input live (LIVE)', now === 'true', `LIVE was ${live}${live === 'true' ? '' : ', pressed'}; now ${now}`);
      const master = await knob('Master volume', KEYS.pageDown.repeat(5));
      record('SETUP', 'the master knob at 50 % (PageDown ×5 from 100)', master.startsWith('50 '), master);
      await wd.click(await byLabel('Metronome click'));
      await until('the metronome on', async () => (await attr('Metronome click', 'aria-pressed')) === 'true', 3000);
      await knob('Metronome click', KEYS.pageDown.repeat(8));
      const clickText = await attr('Metronome click', 'aria-description');
      await wd.click(await byLabel('Metronome click'));
      const metronome = await until('the metronome off', async () => ((await attr('Metronome click', 'aria-pressed')) === 'false' ? 'false' : null), 3000).catch(() => attr('Metronome click', 'aria-pressed'));
      record('SETUP', 'the click at 0 %, the metronome off again', clickText?.startsWith('Click volume 0 percent') && metronome === 'false', `${JSON.stringify(clickText)}, metronome pressed ${metronome}`);
      await blur();
    });
    await step('P1', 'built-ins', async () => {
      const pcm = capture('p1-dry');
      pulse('P1', 'the dry pulse (empty chain): 0.1 × master', pcm, PULSE * MASTER);
      waveform('P1', 'the dry pulse is the reference', pcm, 'dry');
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
      record('P1', 'the faces\' knobs: ring 1500 Hz, echo 1/16 (125 ms), feedback 0', freq.startsWith('1500 ') && time.includes('125 ms') && feedback.startsWith('0 '), `frequency ${freq}; time ${time}; feedback ${feedback}`);
      const before = await plates();
      record('P1', 'slot A is [RING MOD, ECHO] in the order added', order(before) === [ids.ring, ids.echo].join() && before.every((p) => p.state === 'seated'), show(before));
      waveform('P1', 'RING MOD → ECHO at the sink', capture('p1-ring-echo'), 'ring-echo');
      await drag(ids.echo, ids.ring);
      const after = await until('the plates reordered', async () => { const p = await plates(); return order(p) !== order(before) && p.every((x) => x.state === 'seated') && p; }, 5000).catch(() => plates());
      record('P1', 'ECHO dragged ahead: the plates read [ECHO, RING MOD], the same units', JSON.stringify(after.map((p) => [p.kind, p.id])) === JSON.stringify([['echo', ids.echo], ['ring', ids.ring]]), `${show(before)} ⇒ ${show(after)}`);
      waveform('P1', 'ECHO → RING MOD at the sink', capture('p1-echo-ring'), 'echo-ring');
    });
    await step('P2', 'external effect', async () => {
      ids.gain = await add('LF Test Gain');
      const p = await plates();
      record('P2', 'LF Test Gain (CLAP) behind them: [ECHO, RING MOD, LF Test Gain]', JSON.stringify(p.map((x) => [x.kind, x.id])) === JSON.stringify([['echo', ids.echo], ['ring', ids.ring], ['plugin', ids.gain]]) && p[2].name === 'LF Test Gain', show(p));
      waveform('P2', `ECHO → RING MOD → LF Test Gain: the same waveform at ${GAIN}`, capture('p2-echo-ring-gain'), 'echo-ring', GAIN);
      await lamp('ECHO', false);
      await lamp('RING MOD', false);
      pulse('P2', `the built-ins off: the pulse at 0.1 × ${GAIN} × master, exact`, capture('p2-gain'), PULSE * GAIN * MASTER);
    });
    await step('P3', 'note routing', async () => {
      // The chain's `+` SYNTH does not reveal a fresh profile's hidden keyboard (only the legacy picker does,
      // InstrumentSlot.tsx), and hidden it plays nothing: the command bar's On-screen keyboard shows it.
      ids.synth = await add('Lead');
      if (!(await wd.exec('return !!document.querySelector(".kb__keys")'))) {
        log('the keyboard stayed hidden after the chain\'s + SYNTH (the known gap): pressing the On-screen keyboard tool');
        await wd.click(await wd.find('.tool--kbd'));
        await until('the on-screen keyboard', () => wd.exec('return !!document.querySelector(".kb__keys")'), 5000);
      }
      const p = await plates();
      record('P3', 'SYNTH asked at the end lands at the head: [SYNTH, ECHO, RING MOD, LF Test Gain]', order(p) === [ids.synth, ids.echo, ids.ring, ids.gain].join() && p[0].kind === 'synth', show(p));
      await wd.exec('window.__keys = []; for (const type of ["keydown", "keyup"]) window.addEventListener(type, (e) => window.__keys.push([type, e.key, e.code, e.isTrusted]), true); return true');
      const live = await held(async () => sounding('P3', 'the held Lead note sounds on both channels', capture('p3-held')));
      const w = live.s.map(swings);
      record('P3', 'it is a note (it swings both ways), not a DC', w.every((x) => x.ok), per(w, (x) => x.detail));
      await sleep(1500);
      silent('P3', 'silence 1.5 s after the release', capture('p3-released'));
      const keys = await keyEvents();
      record('P3', 'the key arrived as trusted KeyA down and up', JSON.stringify(keys) === JSON.stringify([['keydown', 'a', 'KeyA', true], ['keyup', 'a', 'KeyA', true]]), JSON.stringify(keys));
    });
    await step('P4', 'instrument plugin', async () => {
      ids.tone = await add('LF Test Tone');
      const p = await plates();
      record('P4', 'LF Test Tone replaced the SYNTH at the head', order(p) === [ids.tone, ids.echo, ids.ring, ids.gain].join() && p[0].name === 'LF Test Tone', show(p));
      const expected = TONE * GAIN * MASTER * LIMITER_MAKEUP;
      await held(async () => dc('P4', `the held key gives 0.1 × tone × gain × master × limiter makeup (${expected.toFixed(6)})`, capture('p4-held'), expected));
      await sleep(300);
      silent('P4', 'the key up gives silence', capture('p4-released'));
    });
    await step('P5', 'recording', async () => {
      await remove(ids.tone);
      ids.take = await add('Lead');
      const p = await plates();
      record('P5', 'a SYNTH heads the chain again', p[0]?.kind === 'synth' && order(p.slice(1)) === [ids.echo, ids.ring, ids.gain].join(), show(p));
      if ((await attr('Fixed take length', 'aria-pressed')) !== 'true') await wd.click(await byLabel('Fixed take length'));
      const bars = async () => Number(/Take length (\d+) bar/.exec((await attr('Fixed take length', 'aria-description')) ?? '')?.[1]);
      for (let i = 0; i < 16 && (await bars()) > 1; i++) await wd.sendKeys(await byLabel('Fixed take length'), KEYS.arrowDown);
      const fixed = await bars();
      await blur();
      record('P5', 'FIXED on at one bar', (await attr('Fixed take length', 'aria-pressed')) === 'true' && fixed === 1, `${await attr('Fixed take length', 'aria-description')}`);
      await wd.click(await byLabel('Track 1 record'));
      const rec = await until('lane 1 recording', async () => ((await lane()) === 'rec' ? 'rec' : null), 10000).catch(() => lane());
      let take = null, playing = null;
      await held(async () => {
        take = sounding('P5', 'the held note sounds live while lane 1 records', capture('p5-take'));
        playing = await until('lane 1 playing its take', async () => ((await lane()) === 'play' ? 'play' : null), 10000).catch(() => lane());
      });
      record('P5', 'lane 1 recorded, then plays its one-bar take', rec === 'rec' && playing === 'play', `lane ${rec}, then ${playing}`);
      await sleep(1500);
      const replay = sounding('P5', 'the replay sounds with no key held', capture('p5-replay'));
      const ratio = replay.r.map((v, ch) => v / take.r[ch]);
      const sim = replay.spec.map((c, ch) => similarity(c, take.spec[ch]));
      record('P5', 'the replay is the take: its level and timbre', ratio.every((v) => v > 0.7 && v < 1.3) && sim.every((v) => v >= SAME_INSTRUMENT),
        `RMS ratio to the live note ${per(ratio, (v) => v.toFixed(4))} (0.7..1.3), spectral similarity ${per(sim, (v) => v.toFixed(4))} (≥ ${SAME_INSTRUMENT})`);
      await wd.click(await byLabel('Stop all tracks'));
      const stopped = await until('lane 1 stopped', async () => ((await lane()) === 'stop' ? 'stop' : null), 5000).catch(() => lane());
      await sleep(1500);
      record('P5', 'lane 1 stopped', stopped === 'stop', `lane ${stopped}`);
      silent('P5', 'silence once the lane stops', capture('p5-stopped'));
      // The take cleared, so the relaunch restores no loop over P7's sound.
      await wd.click(await byLabel('Clear all tracks'));
      await wd.click(await until('the confirm press', () => byLabel('Clear all tracks, press again to confirm').catch(() => null), 3000));
      log(`lane 1 after Clear all: ${await until('lane 1 empty', async () => ((await lane()) === 'empty' ? 'empty' : null), 5000).catch(() => lane())}`);
      await remove(ids.take);
    });
    await step('P6', 'external editor', async () => {
      await inputLive('P6');
      const plate = `.slot--a .unit[data-unit="${ids.gain}"]`;
      // The editor from the plate's menu (a narrow row folds the plate's editor glyph into it).
      const wasOpen = await plateItem(ids.gain, 'Editor');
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
      await dismiss(`#unit-${ids.gain}-params`);
      const openBeforeClose = await plateItem(ids.gain, 'Editor');
      record('P6', `LF Test Gain's editor opened from its plate and its XTEST click set GAIN ${EDITOR_GAIN} (the open drawer follows it)`,
        wasOpen === 'false' && openBeforeClose === 'true' && clicked.startsWith('Clicked') && Number(gainAfter) === EDITOR_GAIN && Number(gainBefore) !== EDITOR_GAIN,
        `Editor checked ${wasOpen} before the open, ${openBeforeClose} before the close; ${clicked}; drawer ${gainBefore} → ${gainAfter}`);
      await blur();
      pulse('P6', `the pulse at 0.1 × ${EDITOR_GAIN} × master at once (the built-ins off)`, capture('p6-gain'), PULSE * EDITOR_GAIN * MASTER);
    });
    await step('P7', 'restart', async () => {
      await lamp('ECHO', true);
      await lamp('RING MOD', true);
      const before = await plates();
      waveform('P7', `before the exit: ECHO → RING MOD → LF Test Gain at ${EDITOR_GAIN}`, capture('p7-before'), 'echo-ring', EDITOR_GAIN);
      // The rig writer's quiet save: the record follows the chain within a moment of its last change.
      const want = [[ids.echo, 'echo', false], [ids.ring, 'ring', false], [ids.gain, 'plugin', false]];
      const units = (r) => r?.slots?.[0]?.units?.map((u) => [u.id, u.kind, u.bypass]) ?? null;
      const saved = await until('rig.json holds the chain', () => JSON.stringify(units(readRecord())) === JSON.stringify(want) && readRecord(), 8000).catch(() => readRecord());
      const a = saved?.slots?.[0]?.units ?? [];
      record('P7', 'rig.json holds slot A [ECHO, RING MOD, LF Test Gain] with the knobs set, lamps on', JSON.stringify(units(saved)) === JSON.stringify(want) &&
        a[0]?.params?.echoTime === 3 && a[0]?.params?.echoFeedback === 0 && a[1]?.params?.ringFreq === 1500, JSON.stringify(a));
      const closed = await closeApp();
      record('P7', 'a clean exit through app_confirm_close (exit 0, rig.lock freed)', closed.ok, closed.detail);
      const toneFile = join(paths.tones, `unit-${ids.gain}.tone`);
      let decoded;
      try { decoded = existsSync(toneFile) ? toneGain(readFileSync(toneFile)) : 'no file'; } catch (e) { decoded = e.message; }
      record('P7', `LF Test Gain's tone (unit-${ids.gain}.tone) decodes to GAIN ${EDITOR_GAIN}`, decoded === EDITOR_GAIN, `decoded ${decoded}; tones: ${existsSync(paths.tones) ? readdirSync(paths.tones).join(', ') : 'none'}`);
      if (control === '--drop-record') {
        rmSync(paths.record, { force: true });
        log('negative control: rig.json deleted before the relaunch');
      }
      await launchApp('launch-2');
      if (!wd) throw new Error('no session for the relaunch');
      const back = await until('the chain restored', async () => { const p = await plates(); return p.length === before.length && p.every((x) => x.state === 'seated') && p; }, 15000).catch(() => plates());
      record('P7', 'the plates return with the same ids, order and lamps', JSON.stringify(back.map((p) => [p.kind, p.id, p.on])) === JSON.stringify(before.map((p) => [p.kind, p.id, p.on])), `${show(before)} ⇒ ${show(back)}`);
      const again = readRecord();
      record('P7', 'rig.json (and no rig.dev.json) still holds the units after the relaunch', JSON.stringify(units(again)) === JSON.stringify(want) && !existsSync(paths.devRecord),
        `rig.json ${JSON.stringify(units(again))}, rig.dev.json ${existsSync(paths.devRecord) ? 'present' : 'absent'}`);
      const master = await attr('Master volume', 'aria-valuenow');
      record('P7', 'the master is still 50 % after the relaunch', master === '50', `aria-valuenow ${master}`);
      // LIVE starts off on every launch (seen on a fresh profile and after a relaunch): pressed as a player would.
      const live = await attr('Live input for slot A', 'aria-pressed');
      if (live !== 'true') await wd.click(await byLabel('Live input for slot A'));
      log(`after the relaunch LIVE read ${live}${live === 'true' ? '' : ': pressed'}`);
      await until('slot A live', async () => (await attr('Live input for slot A', 'aria-pressed')) === 'true', 3000);
      waveform('P7', `after the relaunch: the same waveform at ${EDITOR_GAIN}`, capture('p7-after'), 'echo-ring', EDITOR_GAIN);
    });
    if (wd) {
      const closed = await closeApp();
      record('L', 'the last launch ends cleanly through app_confirm_close', closed.ok, closed.detail);
    }
  }
} catch (error) {
  record('RUN', 'the run', false, String(error?.stack ?? error), true);
  await shot('error-run');
} finally {
  // A session still up (an error path, or the gate-off control): end it by its session id.
  for (const s of [...sessions].reverse()) {
    const left = await endSession(s);
    if (left.length) {
      log(`TEARDOWN: ${s.name} (session ${s.pid}) left ${left.join(',')}`);
      exitCode = 3;
    }
  }
  const mounts = readFileSync('/proc/mounts', 'utf8').split('\n').filter((l) => l.includes('.mount_Bleep') || l.includes(run));
  if (mounts.length) { log(`TEARDOWN: mounts left: ${mounts.join(' | ')}`); exitCode = 3; }
  log(`teardown: ${exitCode === 3 ? 'processes or mounts LEFT' : 'every session ended and confirmed gone, no mount left'}`);
}

// ── The table and the verdict ───────────────────────────────────────────────────────────────────────────
writeFileSync(join(dir, 'results.json'), JSON.stringify(checks, null, 1));
const families = [...new Set(checks.map((c) => c.family))];
console.log('\nfamily  verdict  checks');
for (const f of families) {
  const of = checks.filter((c) => c.family === f);
  const bad = of.filter((c) => !c.ok);
  console.log(`${f.padEnd(7)} ${(bad.some((c) => c.error) ? 'ERROR' : bad.length ? 'FAIL' : 'PASS').padEnd(8)} ${of.length - bad.length}/${of.length}${bad.length ? `: ${bad.map((c) => c.name).join('; ')}` : ''}`);
}
const failed = families.filter((f) => checks.some((c) => c.family === f && !c.ok && !c.error));
const errors = checks.filter((c) => c.error);
console.log(`\n${checks.length} checks in ${((Date.now() - started) / 1000).toFixed(0)} s; failed: ${failed.join(', ') || 'none'}; errors: ${errors.map((c) => `${c.family} ${c.name}`).join('; ') || 'none'}`);
if (control) {
  const want = CONTROLS[control];
  const appOk = control !== '--no-automation' || checks.some((c) => c.family === 'A' && c.ok);
  if (!errors.length && appOk && JSON.stringify(failed) === JSON.stringify(want)) {
    console.log(`CONTROL HELD: ${control} failed exactly ${want.join(', ')}, each on a named check, with no error.`);
    exitCode ||= 1;
  } else {
    console.log(`CONTROL DID NOT HOLD: ${control} must fail exactly ${want.join(', ')} with no error.`);
    exitCode = exitCode === 3 ? 3 : 2;
  }
} else if (failed.length || errors.length) {
  exitCode ||= 1;
} else {
  console.log('PASS: the release AppImage at its bundled origin: built-ins in both orders, the CLAP gain, SYNTH and LF Test Tone from the PC key, a one-bar take replayed, the gain set in its own editor, and the chain, its tone and its sound back after a clean restart.');
}
process.exitCode = exitCode;
