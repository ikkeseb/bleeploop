// From the repo root: node verify/linux-app/chain-instances.mjs APP CHAIN_FIXTURES [--skip-click | --skip-drawer]
// Build the fixtures with: sh verify/linux-plugins/build.sh CHAIN_FIXTURES --chain
// APP is a Tauri debug binary built with build.devUrl http://127.0.0.1:14937 (docs/VERIFY.md).
// Two copies of LF Test Gain (CLAP) in slot A, on chain-probe.mjs's private PipeWire/JACK/Xvfb rig.
// Copy A is set through its editor (an XTEST click at 75 % of its view: GAIN 1.5), its own parameter
// drawer open through the click and following it live, copy B through its parameter drawer (GAIN 0.25,
// not the passthrough 1.0), and copy B's editor is refused (D29). Then the
// real sink monitor per instance (the other bypassed) and both, at 48 kHz, 44.1 kHz and 48 kHz again.
// Then the session round trip through the app's own buttons: a silent one-bar take, EXPORT (its zip lands
// in the private Downloads; this runner reads session.json's v3 `rig` and each copy's tone entry), the
// copies moved to other gains and B moved ahead of A, CLEAR ALL, IMPORT of that zip: each copy must read,
// sound and `chain_tone_take` its own exported gain again. After a graceful exit (the window's close, so
// Tauri's exit event runs the Linux teardown) the profile's `unit-<id>.tone` files, each against its own
// copy's gain. Every check is recorded and the run goes on: `--skip-click` and `--skip-drawer` are the
// negative controls, and must fail A's checks and B's checks respectively.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { existsSync } from 'node:fs';
import { copyFile, mkdtemp, mkdir, readdir, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { createServer } from 'vite';
import { parseZip } from '../../src/session/unzip.ts';

const [app, fixtures, flag] = process.argv.slice(2);
assert(app && existsSync(app) && fixtures, 'Arguments: APP (a debug binary built for http://127.0.0.1:14937) CHAIN_FIXTURES');
assert([undefined, '--skip-click', '--skip-drawer'].includes(flag), `Unknown flag ${flag}`);
const A_GAIN = 1.5, B_GAIN = 0.25, MASTER = 0.5, PULSE = 0.1;
const dir = await mkdtemp(join(tmpdir(), 'bleeploop-chain-instances-'));
console.log('Probe files:', dir);
const signal = join(dir, 'chain-signal');
const click = join(dir, 'chain-click');
const cc = ['-std=gnu11', '-O2', '-Wall', '-Wextra', '-Werror'];
execFileSync('cc', [...cc, 'verify/linux-app/chain-signal.c', '-o', signal, '-ljack']);
execFileSync('cc', [...cc, 'verify/linux-app/chain-click.c', '-o', click, '-lX11', '-lXtst']);
const runtime = join(dir, 'runtime');
const home = join(dir, 'home');
const displayFile = join(dir, 'display');
await mkdir(runtime, { mode: 0o700 });
await mkdir(home);
const env = { ...process.env, HOME: home, XDG_CONFIG_HOME: join(home, 'config'), XDG_CACHE_HOME: join(home, 'cache'),
  XDG_DATA_HOME: join(home, 'data'), XDG_STATE_HOME: join(home, 'state'), XDG_RUNTIME_DIR: runtime,
  PIPEWIRE_RUNTIME_DIR: runtime, PIPEWIRE_REMOTE: 'pipewire-0', PIPEWIRE_CONFIG_DIR: '/usr/share/pipewire', DISABLE_RTKIT: '1',
  BLEEPLOOP_CHAIN_PROBE_RUNTIME: runtime, BLEEPLOOP_TEST_CHAIN: '1', GDK_BACKEND: 'x11', LP_NUM_THREADS: '1',
  LIBGL_ALWAYS_SOFTWARE: '1', WEBKIT_DISABLE_DMABUF_RENDERER: '1', NO_AT_BRIDGE: '1' };
for (const key of ['WAYLAND_DISPLAY', 'DISPLAY', 'XAUTHORITY', 'DBUS_SESSION_BUS_ADDRESS', 'PIPEWIRE_PROPS', 'PIPEWIRE_CONFIG_NAME',
  'PIPEWIRE_QUANTUM', 'PIPEWIRE_RATE', 'PIPEWIRE_LATENCY', 'JACK_DEFAULT_SERVER', 'CLAP_PATH', 'VST3_PATH']) delete env[key];
// The scanner always includes the system roots: refuse a populated one, as chain-probe.mjs does.
for (const root of ['/usr/lib/clap', '/usr/local/lib/clap', '/usr/lib/vst3', '/usr/local/lib/vst3']) {
  const entries = await readdir(root).catch((error) => (error.code === 'ENOENT' ? [] : Promise.reject(error)));
  assert.equal(entries.length, 0, `The private probe requires an empty system plugin root: ${root}`);
}
// The export lands in the Downloads folder XDG names (`src-tauri/src/export_save.rs`); a bare HOME names none.
await mkdir(join(home, 'config'));
await mkdir(join(home, 'Downloads'));
await writeFile(join(home, 'config/user-dirs.dirs'), 'XDG_DOWNLOAD_DIR="$HOME/Downloads"\n');
await mkdir(join(home, '.clap'));
await copyFile(join(fixtures, 'clap/LfTestGain.clap'), join(home, '.clap/LfTestGain.clap'));

const children = [];
function start(cmd, args) {
  const child = spawn(cmd, args, { env, detached: true, stdio: ['ignore', 'inherit', 'inherit'] });
  console.log(`Private ${cmd} process group: ${child.pid}`);
  children.push(child);
  return child;
}
function stop() {
  for (const child of children.splice(0).reverse()) {
    try { process.kill(-child.pid, 'SIGTERM'); } catch {}
  }
}
process.on('exit', stop);
process.on('SIGTERM', () => process.exit(143));
process.on('SIGINT', () => process.exit(130));

const checks = [];
function record(name, ok, detail) {
  checks.push({ name, ok, detail });
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail ? ` (${detail})` : ''}`);
}

// The 0.1 pulse through master 0.5 and the gains in play; the limiter may round only its edges.
function level(pcm, phase, rate, gain) {
  const expected = PULSE * gain * MASTER;
  assert.equal(pcm.length, rate * 2 * 4, 'one second of stereo float32');
  const found = [];
  let ok = true;
  for (let ch = 0; ch < 2; ch++) {
    const samples = Float32Array.from({ length: rate }, (_, i) => pcm.readFloatLE((2 * i + ch) * 4));
    const onset = samples.findIndex((v) => v > expected / 2);
    const end = onset + rate / 25;
    let error = Infinity;
    if (onset > rate / 5 && end < rate / 2) {
      error = 0;
      for (let i = 0; i < rate; i++) {
        if (Math.abs(i - onset) <= 32 || Math.abs(i - end) <= 32) continue;
        error = Math.max(error, Math.abs(samples[i] - (i > onset && i < end ? expected : 0)));
      }
    }
    found.push(`ch ${ch + 1} level ${samples[Math.max(onset, 0) + Math.floor(rate / 50)].toFixed(5)} max error ${error.toFixed(6)}`);
    ok &&= error <= expected * 0.03;
  }
  record(`${phase} at ${rate} Hz is ${PULSE} × ${gain} × ${MASTER} = ${expected.toFixed(5)}`, ok, found.join(', '));
}

async function setRate(rate) {
  for (const [key, value] of [['clock.allowed-rates', '[ 48000 44100 ]'], ['clock.rate', String(rate)], ['clock.force-rate', String(rate)]]) {
    execFileSync('pw-metadata', ['-n', 'settings', '0', key, value], { env, timeout: 3000 });
  }
  for (let i = 0; i < 30; i++) {
    if (execFileSync('pw-jack', ['jack_samplerate'], { env, timeout: 3000, encoding: 'utf8' }).trim() === String(rate)) return;
    await sleep(100);
  }
  throw new Error(`The private JACK graph did not switch to ${rate} Hz`);
}

// A tone file (`src-tauri/src/host/tone.rs`, `encode`): "BLTN", u16 version, four u32-prefixed fields
// (format, path, id, name), the u32-prefixed state, an FNV-1a 64 of all before it. The fixture's state
// is GAIN as one little-endian f64.
function toneGain(bytes) {
  let at = 0;
  const take = (n) => {
    assert(at + n <= bytes.length, 'truncated tone');
    return bytes.subarray(at, (at += n));
  };
  const sized = () => take(take(4).readUInt32LE(0));
  assert.equal(take(4).toString('latin1'), 'BLTN');
  assert.equal(take(2).readUInt16LE(0), 1);
  const [format, , id] = [sized(), sized(), sized(), sized()].map((b) => b.toString('utf8'));
  const state = sized();
  let hash = 0xcbf29ce484222325n;
  for (const byte of bytes.subarray(0, at)) hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  assert.equal(take(8).readBigUInt64LE(0), hash, 'tone checksum');
  assert.equal(at, bytes.length, 'bytes after the checksum');
  assert.deepEqual([format, id, state.length], ['clap', 'dev.bleeploop.test-gain', 8]);
  return state.readDoubleLE(0);
}
function toneCheck(name, bytes, want) {
  let got;
  try {
    got = bytes ? toneGain(bytes) : 'none';
  } catch (error) {
    got = String(error.message);
  }
  record(`${name} decodes to GAIN ${want}`, got === want, `decoded ${got}`);
  return got;
}

// The zip EXPORT saved (the page names it from its toast): session.json's v3 rig must list slot A's two
// copies in their chain order as exported (A, B), each with its own tone entry, decoding to its own gain.
// Answers the bytes for the page's IMPORT, or null when there is no such file.
async function archiveChecks(name) {
  const downloads = join(home, 'Downloads');
  const zips = (await readdir(downloads)).filter((n) => n.endsWith('.zip'));
  record('EXPORT saved one zip in the private Downloads, the one its toast named', zips.length === 1 && zips[0] === name,
    `toast ${name}, folder ${zips.join(', ') || 'empty'}`);
  if (!name || !zips.includes(name)) return null;
  const bytes = await readFile(join(downloads, name));
  const entries = new Map(parseZip(bytes).map((e) => [e.name, Buffer.from(e.data)]));
  const sessionName = [...entries.keys()].find((n) => n.endsWith('-session.json'));
  const session = sessionName ? JSON.parse(entries.get(sessionName).toString('utf8')) : {};
  const slot = (letter) => session.rig?.slots?.find((s) => s.slot === letter);
  const units = slot('A')?.units ?? [];
  record("the archive's rig lists slot A as copy A then copy B, slot B empty",
    units.length === 2 && units[0].id === ids.a && units[1].id === ids.b && slot('B')?.units?.length === 0 &&
      units.every((u) => u.kind === 'plugin' && u.plugin?.format === 'clap' && u.plugin?.id === 'dev.bleeploop.test-gain'),
    `slot A ${JSON.stringify(units.map((u) => [u.id, u.kind, u.plugin?.id]))}, slot B ${JSON.stringify(slot('B')?.units)}`);
  const got = {};
  for (const [which, id, want] of [['A', ids.a, A_GAIN], ['B', ids.b, B_GAIN]]) {
    const state = units.find((u) => u.id === id)?.state;
    // Its own entry: named for its own unit (`rig-archive.ts` `unitToneEntry`), present in the zip.
    const entry = state?.endsWith(`-unit-${id}.tone`) ? entries.get(state) : null;
    got[which] = toneCheck(`the archive's tone of ${which} (state ${JSON.stringify(state ?? null)})`, entry, want);
  }
  record('the two archived tones differ', typeof got.A === 'number' && got.A !== got.B, `A ${got.A}, B ${got.B}`);
  return bytes;
}

const route = '/__chain_instances/' + randomUUID();
const verdict = Promise.withResolvers();
const exited = Promise.withResolvers();
const ids = {};
const phases = ['dry', 'ids', 'click', ...[48000, 'change-rate', 44100, 'change-rate', 48000].flatMap((r) =>
  r === 'change-rate' ? [r] : ['a-only', 'b-only', 'both']), 'archive', 'a-only', 'b-only', 'both', 'tone', 'tone', 'exit'];
let index = 0;
let leaving = false;
let server;
let timer;
try {
  const graph = start('pipewire', []);
  for (let i = 0; !existsSync(join(runtime, 'pipewire-0')); i++) {
    assert(i < 200 && graph.exitCode === null, 'Private PipeWire socket missing');
    await sleep(25);
  }
  for (const [node, media] of [['fixture_out', 'Audio/Sink'], ['fixture_src', 'Audio/Source/Virtual']]) {
    const props = `{ factory.name=support.null-audio-sink node.name=${node} node.description=${node} media.class=${media} object.linger=true audio.position=[ FL FR ] adapter.auto-port-config={ mode=dsp monitor=true position=preserve } }`;
    execFileSync('pw-cli', ['create-node', 'adapter', props], { env, timeout: 5000 });
  }
  server = await createServer({
    cacheDir: join(dir, 'vite'),
    server: { host: '127.0.0.1', port: 14937, strictPort: true, hmr: false, watch: null },
    plugins: [{
      name: 'private-native-chain-instances',
      transformIndexHtml: () => [
        { tag: 'script', injectTo: 'head-prepend', children: `
          window.__chainProbeUrl = ${JSON.stringify(route)};
          window.__chainSkipDrawer = ${flag === '--skip-drawer'};
          localStorage.setItem('lf.guitarFirst', '1');
          localStorage.setItem('lf.clickVolume', '0');
          localStorage.setItem('lf.masterVolume', '${MASTER}');
          localStorage.setItem('lf.audioDevices', '{"bufferFrames":512,"slotInputChannels":[0,1]}');
        ` },
        { tag: 'script', injectTo: 'body', attrs: { type: 'module', src: '/verify/linux-app/chain-instances-page.mjs' } },
      ],
      configureServer(dev) {
        dev.middlewares.use(route, async (req, res) => {
          try {
            assert.equal(req.method, 'POST');
            let body = '';
            for await (const chunk of req) body += chunk;
            const data = JSON.parse(body);
            const { phase } = data;
            if (phase === 'failed') throw Error(data.message);
            if (phase === 'check') {
              record(data.name, data.ok, data.detail);
              res.end('ok');
              return;
            }
            assert.equal(phase, phases[index], `phase ${index}`);
            index++;
            if (phase === 'ids') Object.assign(ids, { a: data.a, b: data.b });
            else if (phase === 'click') {
              if (flag === '--skip-click') console.log('Negative control: no click in the editor');
              else {
                const display = (await readFile(displayFile, 'utf8')).split('\n');
                console.log(execFileSync(click, ['300', '80', '225'],
                  { env: { ...env, DISPLAY: display[0], XAUTHORITY: display[1] }, timeout: 8000, encoding: 'utf8' }).trim());
              }
            } else if (phase === 'change-rate') await setRate(data.rate);
            else if (phase === 'archive') {
              let bytes = null;
              try {
                bytes = await archiveChecks(data.name);
              } catch (error) {
                record("the export's archive", false, String(error?.message ?? error));
              }
              res.end(bytes ?? '');
              return;
            } else if (phase === 'tone') toneCheck(`chain_tone_take of ${data.which} after the import`, data.tone && Buffer.from(data.tone, 'base64'), data.which === 'A' ? A_GAIN : B_GAIN);
            else if (phase === 'exit') leaving = true;
            else {
              const pcm = execFileSync('pw-jack', [signal, String(data.rate)], { env, timeout: 8000, maxBuffer: 2e6, stdio: ['ignore', 'pipe', 'inherit'] });
              await writeFile(join(dir, `${phase}-${data.rate}-${index}.f32`), pcm);
              level(pcm, phase, data.rate, { dry: 1, 'a-only': A_GAIN, 'b-only': B_GAIN, both: A_GAIN * B_GAIN }[phase]);
            }
            res.end('ok');
            if (phase === 'exit') verdict.resolve();
          } catch (error) {
            res.statusCode = 500;
            res.end(String(error));
            verdict.reject(error);
          }
        });
      },
    }],
  });
  await server.listen();
  // The shell records the display and its cookie, for the click helper, before it becomes the app.
  const child = start('dbus-run-session', ['--', 'xvfb-run', '-a', '-n', '160', '-s', '-screen 0 1600x1000x24 -nolisten tcp',
    'sh', '-c', 'printf "%s\\n%s\\n" "$DISPLAY" "$XAUTHORITY" > "$0" && exec pw-jack "$1"', displayFile, resolve(app)]);
  child.on('error', verdict.reject);
  child.on('exit', (code, signal) => {
    if (leaving) exited.resolve(code ?? signal);
    else verdict.reject(Error(`App exited (${code ?? signal}) before verdict`));
  });
  timer = setTimeout(() => verdict.reject(Error('No WebView verdict within 240 seconds')), 240000);
  await verdict.promise;
  clearTimeout(timer);
  timer = setTimeout(() => exited.reject(Error('The app did not exit within 20 seconds of its window closing')), 20000);
  console.log(`The app exited (${await exited.promise}) after its window closed`);

  // The profile after the graceful exit: each copy's own file, decoded against its own gain.
  const data = join(home, 'data');
  const profile = (await readdir(data)).find((name) => name.endsWith('.chain-test'));
  const tones = profile ? join(data, profile, 'tones') : null;
  const files = tones ? await readdir(tones).catch(() => []) : [];
  console.log(`Tones in the profile: ${files.join(', ') || 'none'}`);
  for (const [which, id, want] of [['A', ids.a, A_GAIN], ['B', ids.b, B_GAIN]]) {
    const name = `unit-${id}.tone`;
    toneCheck(`${which}'s ${name} after exit`, files.includes(name) && await readFile(join(tones, name)), want);
  }
  assert.notEqual(A_GAIN, B_GAIN, 'distinct gains: swapped tone files must fail');
} catch (error) {
  record('the run', false, String(error?.message ?? error));
} finally {
  clearTimeout(timer);
  stop();
  await server?.close();
}
const failed = checks.filter((c) => !c.ok);
if (failed.length) {
  console.log(`FAIL: ${failed.length} of ${checks.length} checks${flag ? ` (negative control ${flag})` : ''}:`);
  for (const c of failed) console.log(`  ${c.name}`);
  process.exitCode = 1;
} else {
  console.log(`PASS: ${checks.length} checks. Two copies of LF Test Gain: A by its editor, B by its drawer, B's editor refused; each heard alone and together at 48, 44.1 and 48 kHz; each tone its own in the export, and each back to its own after the import.`);
}
