// From the repo root: node verify/linux-app/appimage-update.mjs A B B_SIG [CONTROL] [--port N] [--out DIR]
// A and B are two release AppImages of BleepLoop, B the newer version, both built with an updater config
// whose public key is a throwaway key's and whose endpoint is http://127.0.0.1:PORT/latest.json (PORT 18741
// unless given; `dangerousInsecureTransportProtocol` on): docs/VERIFY.md § The AppImage updates itself.
// B_SIG is B's signature by that key (`pnpm exec tauri signer sign`). Needs what appimage-chain.mjs needs
// for its rig (/usr/bin/WebKitWebDriver, PipeWire with its JACK library, dbus-daemon, flock) and XVFB in
// the environment: the absolute path of the machine's guarded Xvfb wrapper.
//
// The player's update on Linux, driven as the player does it: A is "installed" (a private copy in the
// run's directory, hashed against the given file, which is never executed in place) and launched on a
// private PipeWire graph, D-Bus, Xvfb display (150 or above) and HOME, the ordinary profile (the chain, as a
// player's launch runs it), driven by W3C WebDriver (`webdriver.mjs`) at its bundled origin. This process serves the
// manifest and B on 127.0.0.1:PORT. Checks:
//   A.*  a setting (the master knob to 50 %) and a one-bar FIXED take on lane 1, so there is a jam to keep;
//   U.offer   the command bar's UPDATE pill names B's version (the manifest fetched);
//   U.press   the pill's panel, UPDATE AND RESTART, the jam's ask answered Update;
//   U.served  B's bytes served whole;
//   U.exit    A's process exits 0, its log saying the engine closed before the AppImage was written and
//             the new one opened, with no native shutdown failure;
//   U.file    the installed file is now B, byte for byte, still executable;
//   U.relaunched a new app process from that path (a new AppImage mount), started by A;
//   U.version its release log start line names B's version; U.lock it holds the profile's lock;
//   U.latest  its own check against the same manifest finds nothing newer;
//   B.*  a WebDriver session attached to it (its inherited inspector port, `--target`): Help → About names
//        B's version, the master knob reads 50 %, lane 1 holds the one-bar take again (the recovery), no
//        UPDATE pill; then its clean close (`app_confirm_close`: the pid gone, the profile lock free).
// CONTROL, holding when exactly its named checks fail, every other check of its mode passes and nothing
// errors:
//   --bad-signature  the served signature has one byte flipped: the download is refused (its error toast
//                    and log line: X.refused), A stays running and answers (X.alive), so U.exit and U.file
//                    fail; then A closes cleanly (X.close);
//   --no-newer       the manifest names A's own version: A's check finds nothing newer (N.latest), so
//                    U.offer fails; then A closes cleanly (X.close).
// --out DIR: the run's directory (default: a new one under the system temp dir); it keeps the staged copies,
// the profile, logs, screenshots and results.json.
// Exit: 0 every check passed; 1 a check failed (or a CONTROL HELD); 2 a CONTROL DID NOT HOLD; 3 a process or
// a mount of this run was left after teardown (no verdict then).
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { accessSync, chmodSync, closeSync, constants, copyFileSync, existsSync, mkdirSync, mkdtempSync, openSync, readdirSync, readFileSync, readlinkSync, readSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { isAbsolute, join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { Driver, KEYS, driverReady, freePort, launch } from './webdriver.mjs';

// ── Arguments ───────────────────────────────────────────────────────────────────────────────────────────
const argv = process.argv.slice(2);
const option = (name) => {
  const i = argv.indexOf(name);
  if (i < 0) return undefined;
  const [, value] = argv.splice(i, 2);
  assert(value, `${name} takes a value`);
  return value;
};
const outArg = option('--out');
const PORT = Number(option('--port') ?? 18741);
const [aArg, bArg, sigArg, control] = argv;
assert(aArg && existsSync(aArg) && bArg && existsSync(bArg) && sigArg && existsSync(sigArg), 'Arguments: A B B_SIG [CONTROL] [--port N] [--out DIR]');
const CONTROLS = { '--bad-signature': ['U.exit', 'U.file'], '--no-newer': ['U.offer'] };
assert(control === undefined || CONTROLS[control], `Unknown control ${control}; one of ${Object.keys(CONTROLS).join(', ')}`);
const SETUP = ['APP.appimage', 'APP.versions', 'SRV.listen', 'L.session-A', 'L.page-A', 'A.setting', 'A.take'];
const EXPECTED = {
  undefined: [...SETUP, 'U.offer', 'U.press', 'U.served', 'U.exit', 'U.file', 'U.relaunched', 'U.version', 'U.lock', 'U.latest',
    'L.session-B', 'B.about', 'B.setting', 'B.jam', 'B.no-offer', 'B.close', 'L.end'],
  '--bad-signature': [...SETUP, 'U.offer', 'U.press', 'U.served', 'X.refused', 'U.exit', 'U.file', 'X.alive', 'X.close', 'L.end'],
  '--no-newer': [...SETUP, 'N.latest', 'U.offer', 'X.close', 'L.end'],
}[control];
const XVFB = process.env.XVFB;
assert(XVFB && isAbsolute(XVFB) && statSync(XVFB, { throwIfNoEntry: false })?.isFile() && (() => { try { accessSync(XVFB, constants.X_OK); return true; } catch { return false; } })(),
  `XVFB must be the absolute path of the machine's guarded Xvfb wrapper (got ${XVFB === undefined ? 'nothing' : JSON.stringify(XVFB)}); no display was started`);

/** The take FIXED at one bar, as the transport's engine-fed LOOP readout titles it (120 BPM, 4/4). */
const ONE_BAR = 'Master loop length: 1 bar, 2.0 s';
const BOUND = { session: 30000, start: 20000, offer: 20000, install: 60000, relaunch: 30000 };
/** A native shutdown that failed or overran its bound (`linux_audio/mod.rs` `exit_bounded`). */
const SHUTDOWN_FAILED = /the engine did not shut down within|could not start the engine's shutdown/;

// ── The run's directory, the staged files, the profile ──────────────────────────────────────────────────
const dir = outArg ? resolve(outArg) : mkdtempSync(join(tmpdir(), 'bleeploop-appimage-update-'));
mkdirSync(dir, { recursive: true });
assert.equal(readdirSync(dir).length, 0, `The run's directory must be empty: ${dir}`);
const started = Date.now();
const log = (...a) => console.log(`${((Date.now() - started) / 1000).toFixed(1).padStart(6)} s`, ...a);
log('Run files:', dir);
const sha = (file) => createHash('sha256').update(readFileSync(file)).digest('hex');
const isAppImage = (file) => {
  const head = Buffer.alloc(11);
  const fd = openSync(file, 'r');
  readSync(fd, head, 0, 11, 0);
  closeSync(fd);
  return head.subarray(0, 4).equals(Buffer.from('\x7fELF', 'latin1')) && head.subarray(8, 11).equals(Buffer.from('AI\x02', 'latin1'));
};
function stage(source, to) {
  mkdirSync(resolve(to, '..'), { recursive: true });
  copyFileSync(source, to);
  chmodSync(to, 0o755);
  const sha256 = sha(to);
  assert.equal(sha256, sha(source), `The copy of ${source} differs from it`);
  return { path: to, source, sha256, appimage: isAppImage(to) };
}
/** The installed A: the file the update must replace. */
const installed = stage(resolve(aArg), join(dir, 'install/BleepLoop.AppImage'));
/** B as served: never executed by the runner, only read. */
const served = stage(resolve(bArg), join(dir, 'served/BleepLoop.AppImage'));
const bBytes = readFileSync(served.path);
const home = join(dir, 'home');
const run = join(dir, 'run');
mkdirSync(home, { recursive: true });
mkdirSync(run, { mode: 0o700 });
chmodSync(run, 0o700);
const base = {
  PATH: process.env.PATH, LANG: process.env.LANG ?? 'C.UTF-8',
  HOME: home, XDG_CONFIG_HOME: join(home, '.config'), XDG_DATA_HOME: join(home, '.local/share'), XDG_CACHE_HOME: join(home, '.cache'),
  XDG_STATE_HOME: join(home, '.local/state'), XDG_RUNTIME_DIR: run, PIPEWIRE_RUNTIME_DIR: run, PIPEWIRE_REMOTE: 'pipewire-0',
  PIPEWIRE_CONFIG_DIR: '/usr/share/pipewire', DISABLE_RTKIT: '1',
};
const data = join(base.XDG_DATA_HOME, 'com.bleeploop.app');
const paths = { log: join(data, 'logs/bleeploop.log'), instanceLock: join(data, 'single-instance.lock') };
const logLines = () => (existsSync(paths.log) ? readFileSync(paths.log, 'utf8').split('\n').filter(Boolean) : []);
const alive = (pid) => { try { return !readFileSync(`/proc/${pid}/stat`, 'utf8').includes(') Z '); } catch { return false; } };
const lockFree = (file = paths.instanceLock) => { if (!existsSync(file)) return true; try { execFileSync('flock', ['-n', '-x', file, 'true']); return true; } catch { return false; } };
/** A version from the AppImage's own `--version` (exits before Tauri starts), run in the private HOME. */
const version = (file) => /^BleepLoop (\S+)$/m.exec(execFileSync(file, ['--version'], { env: base, encoding: 'utf8', timeout: 20000 }))?.[1] ?? null;

// ── Checks ──────────────────────────────────────────────────────────────────────────────────────────────
const checks = [];
function record(id, name, ok, detail = '', error = false) {
  assert(!checks.some((c) => c.id === id), `check id ${id} recorded twice`);
  checks.push({ id, family: id.split('.')[0], name, ok: !!ok, error, detail });
  log(`${ok ? 'ok   ' : error ? 'ERROR' : 'FAIL '} ${id} ${name}${detail ? ` (${detail})` : ''}`);
}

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
  try {
    return execFileSync('pgrep', ['-s', String(sid)], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim().split('\n').filter(Boolean).map(Number);
  } catch (error) {
    if (error.status === 1) return [];
    throw new Error(`pgrep -s ${sid} failed (status ${error.status})`);
  }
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
process.on('exit', () => { for (const s of sessions) try { for (const p of inSession(s.pid)) process.kill(p, 'SIGKILL'); } catch {} });
process.on('SIGTERM', () => process.exit(143));
process.on('SIGINT', () => process.exit(130));

// ── The release channel: latest.json and B on 127.0.0.1:PORT ───────────────────────────────────────────
/** B's signature as served: the file's text, or (--bad-signature) the same with one byte of the signature flipped. */
function signature() {
  const text = readFileSync(sigArg, 'utf8').trim();
  if (control !== '--bad-signature') return text;
  const lines = Buffer.from(text, 'base64').toString('utf8').split('\n');
  const sig = Buffer.from(lines[1], 'base64');
  sig[sig.length - 1] ^= 0x01;
  lines[1] = sig.toString('base64');
  return Buffer.from(lines.join('\n')).toString('base64');
}
const requests = [];
let bytesServed = 0;
const versions = {};
function startServer() {
  const manifest = () => JSON.stringify({
    version: control === '--no-newer' ? versions.a : versions.b,
    notes: '- **The update test.** Served by appimage-update.mjs.',
    pub_date: new Date(started).toISOString(),
    platforms: { 'linux-x86_64': { signature: signature(), url: `http://127.0.0.1:${PORT}/BleepLoop.AppImage` } },
  });
  const server = createServer((req, res) => {
    requests.push(`${req.method} ${req.url}`);
    log(`server: ${req.method} ${req.url}`);
    if (req.url === '/latest.json') {
      res.writeHead(200, { 'content-type': 'application/json' }).end(manifest());
    } else if (req.url === '/BleepLoop.AppImage') {
      res.writeHead(200, { 'content-type': 'application/octet-stream', 'content-length': bBytes.length });
      res.end(bBytes, () => { bytesServed += bBytes.length; });
    } else {
      res.writeHead(404).end();
    }
  });
  return new Promise((ok) => {
    server.once('error', (e) => { record('SRV.listen', `the release channel listens on 127.0.0.1:${PORT}`, false, e.message); ok(null); });
    server.listen(PORT, '127.0.0.1', () => { record('SRV.listen', `the release channel listens on 127.0.0.1:${PORT}`, true); ok(server); });
  });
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
  const bus = join(run, 'bus');
  const conf = join(run, 'bus.conf');
  writeFileSync(conf, `<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path=${bus}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
`);
  leader('dbus', 'dbus-daemon', [`--config-file=${conf}`, '--nofork', '--nosyslog'], base);
  for (let i = 0; !existsSync(bus); i++) { assert(i < 200, 'Private D-Bus socket missing'); await sleep(25); }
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
// The driver starts a shell that runs the app named in its environment and records the app's pid and exit
// status. The app ends first (its own close, or the update's exit), so nothing ever signals this shell.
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
let wd = null;
const ownMounts = new Set();
const mountOf = (pid) => { try { return /^\/tmp\/\.mount_[^/]+/.exec(readlinkSync(`/proc/${pid}/exe`))?.[0] ?? null; } catch { return null; } };

/** A driver of our own on a free port (`extra`: more arguments, e.g. `--target`), accepted once it holds the
 * port's listener itself; on a collision another port is tried. */
async function startDriver(tag, env, extra = []) {
  for (let attempt = 1; ; attempt++) {
    const port = await freePort();
    const child = leader(`driver-${tag}${attempt > 1 ? `-${attempt}` : ''}`, DRIVER, [`--port=${port}`, '--host=127.0.0.1', ...extra], env);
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
/** A's launch: the installed file through the wrapper, automation on. Answers { pid, wrapper, session }. */
async function launchA() {
  const env = { ...rig.env, BLEEPLOOP_RIG_APP: installed.path, BLEEPLOOP_RIG_DIR: dir, TAURI_WEBVIEW_AUTOMATION: 'true' };
  const { url, session: driverSession } = await startDriver('A', env);
  const before = new Set(readdirSync(dir).filter((f) => /^app-\d+\.pid$/.test(f)));
  const driver = new Driver(url);
  const t = Date.now();
  let session = null, error = null;
  try { session = await driver.newSession(launch(wrapper), BOUND.session); } catch (e) { error = e; }
  const wrap = session?.capabilities?.['webkit:processID'] ?? Number(/\d+/.exec(readdirSync(dir).find((f) => /^app-\d+\.pid$/.test(f) && !before.has(f)) ?? '')?.[0]);
  const pid = wrap && existsSync(join(dir, `app-${wrap}.pid`)) ? Number(readFileSync(join(dir, `app-${wrap}.pid`), 'utf8')) : null;
  const mount = pid && mountOf(pid);
  if (mount) ownMounts.add(mount);
  record('L.session-A', `A: a WebDriver session within ${BOUND.session / 1000} s`, !!session,
    session ? `session ${session.sessionId} in ${Date.now() - t} ms, app pid ${pid}, mount ${mount}` : `${error?.name}: ${error?.message}`);
  wd = session ? driver : null;
  if (wd) await pageReady('A');
  return { pid, wrapper: wrap, session: driverSession, mount };
}
async function pageReady(tag) {
  const page = await until('the page', () => wd.exec('return document.readyState === "complete" && !!document.querySelector(".lp-lane") && !!document.querySelector(\'[aria-label="Master volume"]\')'), 20000).catch((e) => e.message);
  record(`L.page-${tag}`, `${tag}: the page loaded at its bundled origin (lanes and the master knob shown)`, page === true && (await wd.exec('return location.origin')) === 'tauri://localhost', page === true ? '' : page);
}
const attr = (label, name) => wd.exec('return document.querySelector(`[aria-label="${arguments[0]}"]`)?.getAttribute(arguments[1]) ?? null', [label, name]);
const byLabel = (label) => wd.find(`[aria-label="${label}"]`);
const lane = () => wd.exec('return document.querySelector(".lp-lane")?.dataset.state ?? null');
const loopReadout = () => wd.exec('return document.querySelector(".transport__loop")?.title ?? null');
const pill = () => wd.exec('return [...document.querySelectorAll(".tool-pill")].map((e) => e.getAttribute("aria-label")).find((l) => l?.startsWith("Update ready")) ?? null');
const toasts = () => wd.exec('return [...document.querySelectorAll(".toast")].map((e) => e.textContent.trim())');
const blur = () => wd.exec('document.activeElement?.blur?.(); return true');
/** Help → About's build label; Help closed again. */
async function aboutLabel() {
  await wd.click(await wd.find('button[aria-controls="lf-help-popover"]'));
  await wd.click(await until('the Manual tab', () => wd.find('#lf-help-tab-manual').catch(() => null), 5000));
  const label = await until('Help → About this build', () => wd.exec('return document.querySelector("#lf-help-popover .help__about")?.textContent.trim() ?? null'), 5000);
  await wd.key(KEYS.escape, true);
  await wd.key(KEYS.escape, false);
  return label;
}
/** The app's own clean close (`app_confirm_close`): the pid gone, then the session deleted, the lock free. */
async function closeApp(id, pid, driverSession) {
  const fired = await wd.fireAndLose('window.__TAURI_INTERNALS__.invoke("app_confirm_close").then(() => 0, () => 0); return "invoked"');
  const t = Date.now();
  let gone = null;
  for (const end = Date.now() + 15000; Date.now() < end; await sleep(50)) if (!alive(pid)) { gone = Date.now() - t; break; }
  let deleted = 'not sent (the app outlived the close)';
  if (gone !== null) {
    for (const end = Date.now() + 5000; Date.now() < end && !lockFree();) await sleep(100);
    try { deleted = JSON.stringify(await wd.deleteSession()); } catch (e) { deleted = `error ${e.message}`; }
  }
  wd = null;
  const left = await endSession(driverSession);
  const driverLog = join(run, `${driverSession.name}.log`);
  const failed = existsSync(driverLog) ? readFileSync(driverLog, 'utf8').split('\n').filter((l) => SHUTDOWN_FAILED.test(l)) : [];
  record(id, 'a clean close through app_confirm_close', gone !== null && lockFree() && !failed.length && !left.length,
    `invoke ${fired.answered ? 'answered' : 'lost (expected)'}; app ${pid} gone after ${gone} ms; profile lock free ${lockFree()}; delete-session ${deleted}; shutdown failures ${failed.length ? JSON.stringify(failed) : 'none'}; driver session left ${left.join(',') || 'none'}`);
}
/** The app processes from `path`'s AppImage started by an update (`BLEEPLOOP_UPDATE_RELAUNCH` in their environment). */
function relaunched(path) {
  const found = [];
  for (const name of readdirSync('/proc')) {
    if (!/^\d+$/.test(name)) continue;
    try {
      if (!readlinkSync(`/proc/${name}/exe`).endsWith('/usr/bin/app')) continue;
      const env = Object.fromEntries(readFileSync(`/proc/${name}/environ`, 'utf8').split('\0').filter(Boolean).map((kv) => [kv.slice(0, kv.indexOf('=')), kv.slice(kv.indexOf('=') + 1)]));
      if (env.BLEEPLOOP_UPDATE_RELAUNCH === '1' && env.APPIMAGE === path && env.HOME === home) found.push({ pid: Number(name), env, mount: mountOf(Number(name)) });
    } catch {}
  }
  return found;
}

// ── The run ─────────────────────────────────────────────────────────────────────────────────────────────
let exitCode = 0;
let server = null;
try {
  versions.a = version(installed.path);
  versions.b = version(served.path);
  record('APP.appimage', 'A and B are AppImages (type 2)', installed.appimage && served.appimage, `A sha256 ${installed.sha256.slice(0, 16)}…, B sha256 ${served.sha256.slice(0, 16)}…`);
  const newer = (x, y) => { const [p, q] = [x, y].map((v) => v.split(/[.-]/).slice(0, 3).map(Number)); for (let i = 0; i < 3; i++) if (p[i] !== q[i]) return p[i] > q[i]; return false; };
  record('APP.versions', 'B is newer than A, the hashes differ', !!versions.a && !!versions.b && newer(versions.b, versions.a) && installed.sha256 !== served.sha256, `A ${versions.a}, B ${versions.b}`);
  server = await startServer();
  await rigUp();
  const a = await launchA();
  if (wd) {
    // A setting and a jam to keep: the master knob to 50 % (PageDown ×5 from 100), then a one-bar FIXED take.
    await wd.sendKeys(await byLabel('Master volume'), KEYS.pageDown.repeat(5));
    await sleep(300);
    const master = await attr('Master volume', 'aria-valuenow');
    await blur();
    record('A.setting', 'the master knob at 50', master === '50', `aria-valuenow ${master}`);
    if ((await attr('Fixed take length', 'aria-pressed')) !== 'true') await wd.click(await byLabel('Fixed take length'));
    const bars = async () => Number(/Take length (\d+) bar/.exec((await attr('Fixed take length', 'aria-description')) ?? '')?.[1]);
    for (let i = 0; i < 16 && (await bars()) > 1; i++) await wd.sendKeys(await byLabel('Fixed take length'), KEYS.arrowDown);
    await blur();
    await wd.click(await byLabel('Track 1 record'));
    const playing = await until('lane 1 playing its take', async () => ((await lane()) === 'play' ? 'play' : null), 15000).catch(() => lane());
    const loop = await until('the loop readout', loopReadout, 3000).catch(() => null);
    record('A.take', `lane 1 plays a one-bar take: "${ONE_BAR}"`, playing === 'play' && loop === ONE_BAR, `lane ${playing}, readout ${JSON.stringify(loop)}`);
    await shot('a-before');

    if (control === '--no-newer') {
      const said = await until('A\'s check', () => logLines().some((l) => l.includes('[update] this is the latest release')), BOUND.offer).catch(() => false);
      record('N.latest', 'A\'s check against the manifest finds nothing newer', said && requests.includes('GET /latest.json'), `requests ${JSON.stringify(requests)}`);
      await sleep(1000);
    }
    const offer = await until('the UPDATE pill', pill, control === '--no-newer' ? 1000 : BOUND.offer).catch(() => null);
    record('U.offer', `the UPDATE pill names v${versions.b}`, offer === `Update ready, version ${versions.b}`,
      `pill ${JSON.stringify(offer)}; requests ${JSON.stringify(requests)}; toasts ${JSON.stringify(await toasts())}`);

    if (control === '--no-newer') {
      await closeApp('X.close', a.pid, a.session);
    } else if (offer) {
      const linesBefore = logLines().length;
      await wd.click(await wd.find('.tool-pill[aria-controls="lf-update-popover"]'));
      const button = await until('UPDATE AND RESTART', async () => {
        const i = await wd.exec('return [...document.querySelectorAll("#lf-update-popover button")].findIndex((b) => /update and restart/i.test(b.textContent)) + 1');
        return i ? (await wd.findAll('#lf-update-popover button'))[i - 1] : null;
      }, 5000);
      await wd.click(button);
      // The jam's ask (the app's own dialog): Update.
      const ask = await until('the jam\'s ask', () => wd.exec('return document.querySelector("#lf-confirm-title")?.textContent.trim() ?? null'), 5000).catch(() => null);
      let answered = false;
      if (ask) {
        const yes = await wd.exec('return [...document.querySelectorAll(".confirm__btn")].findIndex((b) => b.textContent.trim() === "Update") + 1');
        if (yes) { await wd.fireAndLose(`document.querySelectorAll(".confirm__btn")[${yes - 1}].click(); return true`); answered = true; }
      }
      record('U.press', 'UPDATE AND RESTART pressed, the jam\'s ask answered Update', ask === 'Update during a jam' && answered, `ask ${JSON.stringify(ask)}`);

      if (control === '--bad-signature') {
        const refused = await until('the error toast', async () => (await toasts()).find((t) => t.includes('Could not install the update')), BOUND.install).catch(() => null);
        const lines = logLines().slice(linesBefore);
        const failedLine = lines.find((l) => l.includes('[update] the download failed'));
        record('U.served', 'B served whole', bytesServed === bBytes.length, `${bytesServed} of ${bBytes.length} bytes`);
        record('X.refused', 'the download refused: its error toast and log line', !!refused && !!failedLine, `toast ${JSON.stringify(refused)}; log ${JSON.stringify(failedLine)}`);
        record('U.exit', 'A exited 0 after the install', !alive(a.pid), `A ${a.pid} alive ${alive(a.pid)}`);
        const now = sha(installed.path);
        record('U.file', 'the installed file is B', now === served.sha256, `sha256 ${now.slice(0, 16)}… (A ${installed.sha256.slice(0, 16)}…, B ${served.sha256.slice(0, 16)}…)`);
        const master = await attr('Master volume', 'aria-valuenow').catch((e) => e.message);
        record('X.alive', 'A still runs and answers: its page, its take, no relaunch', alive(a.pid) && master === '50' && (await lane()) === 'play' && !relaunched(installed.path).length,
          `master ${master}, lane ${await lane()}, relaunched ${relaunched(installed.path).length}`);
        await closeApp('X.close', a.pid, a.session);
      } else {
        // The update: A exits, the file is B, B opens.
        let gone = null;
        const t = Date.now();
        for (const end = Date.now() + BOUND.install; Date.now() < end; await sleep(100)) if (!alive(a.pid)) { gone = Date.now() - t; break; }
        record('U.served', 'B served whole', bytesServed === bBytes.length, `${bytesServed} of ${bBytes.length} bytes`);
        const statusFile = join(dir, `app-${a.wrapper}.status`);
        const status = await until('A\'s exit status', () => existsSync(statusFile) && readFileSync(statusFile, 'utf8').trim(), 3000).catch(() => null);
        const lines = logLines().slice(linesBefore);
        const closed = lines.findIndex((l) => l.includes('[update] the engine is closed; writing the new AppImage'));
        const opened = lines.findIndex((l) => l.includes('[update] installed; opening it again'));
        const driverLog = join(run, `${a.session.name}.log`);
        const failed = existsSync(driverLog) ? readFileSync(driverLog, 'utf8').split('\n').filter((l) => SHUTDOWN_FAILED.test(l)) : ['no driver log'];
        record('U.exit', 'A exits 0: the engine closed, then the AppImage written, then the new one opened; no shutdown failure', gone !== null && status === '0' && closed >= 0 && opened > closed && !failed.length,
          `gone after ${gone} ms, status ${status}; log ${JSON.stringify(lines.filter((l) => l.includes('[update]')).map((l) => l.replace(/^.*\[update\]/, '[update]')))}; shutdown failures ${failed.length ? JSON.stringify(failed) : 'none'}`);
        const now = sha(installed.path);
        const mode = statSync(installed.path).mode & 0o777;
        record('U.file', 'the installed file is B, byte for byte, still executable', now === served.sha256 && mode === 0o755, `sha256 ${now.slice(0, 16)}…, mode ${mode.toString(8)}`);
        const b = await until('the relaunched app', () => relaunched(installed.path).find((p) => p.mount && p.mount !== a.mount && alive(p.pid)), BOUND.relaunch).catch(() => null);
        if (b?.mount) ownMounts.add(b.mount);
        record('U.relaunched', 'a new app process from the installed path, started by the update', !!b, b ? `pid ${b.pid}, mount ${b.mount} (A's ${a.mount})` : 'none');
        const startLine = await until('B\'s start line', () => logLines().slice(linesBefore).find((l) => /BleepLoop v\S+ starting/.test(l)), BOUND.start).catch(() => null);
        record('U.version', `its release log starts v${versions.b}`, !!startLine && startLine.includes(`BleepLoop v${versions.b} starting`), JSON.stringify(startLine));
        record('U.lock', 'it holds the profile\'s lock', !!b && alive(b.pid) && !lockFree(), `lock free ${lockFree()}`);
        const latest = await until('B\'s check', () => logLines().slice(linesBefore).find((l) => l.includes('[update] this is the latest release')), BOUND.offer).catch(() => null);
        record('U.latest', 'its own check finds nothing newer', !!latest, JSON.stringify(latest));
        if (b) {
          // B inherited A's automation and inspector port (WEBKIT_INSPECTOR_SERVER): a driver attaches to it.
          const target = b.env.WEBKIT_INSPECTOR_SERVER;
          const { url, session: driverB } = await startDriver('B', rig.env, [`--target=${target}`]);
          const driver = new Driver(url);
          let session = null, error = null;
          try { session = await driver.newSession({ alwaysMatch: {} }, BOUND.session); } catch (e) { error = e; }
          record('L.session-B', `B: a WebDriver session attached at ${target}`, !!session, session ? `session ${session.sessionId}` : `${error?.name}: ${error?.message}`);
          wd = session ? driver : null;
          if (wd) {
            await until('B\'s page', () => wd.exec('return document.readyState === "complete" && !!document.querySelector(".lp-lane")'), 20000).catch(() => null);
            const label = await aboutLabel().catch((e) => e.message);
            record('B.about', `Help → About names v${versions.b}`, typeof label === 'string' && label.startsWith(`BleepLoop ${versions.b} · `), JSON.stringify(label));
            const master = await attr('Master volume', 'aria-valuenow');
            record('B.setting', 'the master knob reads 50 again', master === '50', `aria-valuenow ${master}`);
            const back = await until('lane 1 restored', async () => ((await lane()) !== 'empty' && (await loopReadout()) === ONE_BAR ? 'yes' : null), 15000).catch(() => null);
            record('B.jam', 'lane 1 holds the one-bar take again (the recovery)', back === 'yes', `lane ${await lane()}, readout ${JSON.stringify(await loopReadout())}`);
            await shot('b-after');
            record('B.no-offer', 'no UPDATE pill', (await pill()) === null, `pill ${JSON.stringify(await pill())}`);
            await closeApp('B.close', b.pid, driverB);
          }
        }
      }
    }
  }
} catch (error) {
  record('RUN.error', 'the run', false, String(error?.stack ?? error), true);
  await shot('error-run');
} finally {
  for (const s of [...sessions].reverse()) {
    let left;
    try { left = await endSession(s); } catch (error) { left = [`unverified: ${error.message}`]; }
    if (left.length) { log(`TEARDOWN: ${s.name} (session ${s.pid}) left ${left.join(',')}`); exitCode = 3; }
  }
  server?.close();
  const mounts = readFileSync('/proc/mounts', 'utf8').split('\n').filter((l) => l.includes(run) || [...ownMounts].some((m) => l.split(' ')[1] === m));
  if (mounts.length) { log(`TEARDOWN: mounts left: ${mounts.join(' | ')}`); exitCode = 3; }
  if (exitCode !== 3) record('L.end', 'every session ended, no mount of this run left', true, [...ownMounts].join(', '));
}

// ── The verdict ─────────────────────────────────────────────────────────────────────────────────────────
{
  const reported = checks.map((c) => c.id);
  const missing = EXPECTED.filter((id) => !reported.includes(id));
  const unexpected = checks.filter((c) => !c.error && !EXPECTED.includes(c.id)).map((c) => c.id);
  record('RUN.complete', `every one of the mode's ${EXPECTED.length} expected checks reported, and no other`, !missing.length && !unexpected.length,
    `missing ${missing.join(', ') || 'none'}; unexpected ${unexpected.join(', ') || 'none'}`);
}
writeFileSync(join(dir, 'results.json'), JSON.stringify(checks, null, 1));
const failed = checks.filter((c) => !c.ok && !c.error).map((c) => c.id);
const errors = checks.filter((c) => c.error);
console.log(`\n${checks.length} checks in ${((Date.now() - started) / 1000).toFixed(0)} s; failed: ${failed.join(', ') || 'none'}; errors: ${errors.map((c) => c.id).join(', ') || 'none'}`);
if (exitCode === 3) {
  console.log('NO VERDICT: the teardown left a process or a mount.');
} else if (control) {
  const want = CONTROLS[control];
  if (!errors.length && JSON.stringify([...failed].sort()) === JSON.stringify([...want].sort())) {
    console.log(`CONTROL HELD: ${control} failed exactly ${want.join(', ')}, with no error; the other ${checks.length - want.length} checks passed.`);
    exitCode = 1;
  } else {
    console.log(`CONTROL DID NOT HOLD: ${control} must fail exactly ${want.join(', ')} with no error (failed: ${failed.join(', ') || 'none'}).`);
    exitCode = 2;
  }
} else if (failed.length || errors.length) {
  exitCode = 1;
} else {
  console.log(`PASS: A (v${versions.a}) offered v${versions.b}, saved its jam, closed its engine, replaced its own AppImage with B and opened it; B kept the setting and the take, and offers nothing newer.`);
}
process.exitCode = exitCode;
