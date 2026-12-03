// From the repo root: node verify/linux-app/chain-probe.mjs APP [CHAIN_FIXTURES [--sources|--reverb-ott [CONTROL]]]
// Build the optional fixtures with: sh verify/linux-plugins/build.sh CHAIN_FIXTURES --chain
// APP is a Tauri debug binary built with build.devUrl http://127.0.0.1:14937 (docs/VERIFY.md).
// Private PipeWire source and sink, Xvfb, D-Bus session and profile. Measures the real sink monitor;
// the two insert orders differ in repeat phase (built-ins) or pulse level (external effects).
// `--sources`: SYNTH and LF Test Tone at slot A's head, played from the PC keyboard, the keys following a
// SYNTH the player adds to slot B, and a one-bar looper take of a held SYNTH note (`chain-sources.mjs`
// holds its phases, checks and the negative controls CONTROL).
// `--reverb-ott`: REVERB in slot A on the input pulse and OTT in slot B behind LF Test Tone's held key, each
// added from its `+` menu and driven by its face's knobs, its plate's lamp and its IN FX kind toggle (the action a
// learned pedal or key runs: the chain page draws no IN FX row), then a 48 → 44.1 kHz reopen (`chain-fx.mjs`
// holds its phases, checks and negative controls).
// A table mode's CONTROL holds only when each phase it names failed on a named check, no other phase failed,
// and no capture failed and no check threw (those are errors: the control proves nothing).
// With `LF_CHAIN_REOPEN_KEYS=N` it also plays a key at once after each of N rate-change reopens
// (`REOPEN-KEY` lines: the level each capture heard; no check).
// Every process group it started is ended (SIGTERM, then SIGKILL) and confirmed gone; then the profile,
// runtime and Vite cache are deleted; the raw captures (`<phase>.f32`) stay.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { existsSync } from 'node:fs';
import { copyFile, mkdtemp, mkdir, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { createServer } from 'vite';
import * as fx from './chain-fx.mjs';
import * as sources from './chain-sources.mjs';

const [app, fixtures, mode, control] = process.argv.slice(2);
assert(app && existsSync(app), 'Arguments: APP (a debug binary built for http://127.0.0.1:14937)');
// A table mode: its phases, checks and controls in their own file; every check recorded, the run going on.
const table = { '--sources': sources, '--reverb-ott': fx }[mode] ?? null;
const withSources = mode === '--sources';
assert(mode === undefined || (table && fixtures), 'The third argument is --sources or --reverb-ott, after CHAIN_FIXTURES');
assert(control === undefined || table?.CONTROLS[control], `Unknown control ${control}; one of ${Object.keys(table?.CONTROLS ?? {}).join(', ')}`);
const dir = await mkdtemp(join(tmpdir(), 'bleeploop-chain-probe-'));
console.log('Probe files:', dir);
const helper = join(dir, 'chain-signal');
execFileSync('cc', ['-std=gnu11', '-O2', '-Wall', '-Wextra', '-Werror', 'verify/linux-app/chain-signal.c', '-o', helper, '-ljack']);
const runtime = join(dir, 'runtime');
const home = join(dir, 'home');
await mkdir(runtime, { mode: 0o700 });
await mkdir(home);
const env = { ...process.env, HOME: home, XDG_CONFIG_HOME: join(home, 'config'), XDG_CACHE_HOME: join(home, 'cache'),
  XDG_DATA_HOME: join(home, 'data'), XDG_STATE_HOME: join(home, 'state'), XDG_RUNTIME_DIR: runtime,
  PIPEWIRE_RUNTIME_DIR: runtime, PIPEWIRE_REMOTE: 'pipewire-0', PIPEWIRE_CONFIG_DIR: '/usr/share/pipewire', DISABLE_RTKIT: '1',
  BLEEPLOOP_CHAIN_PROBE_RUNTIME: runtime, BLEEPLOOP_TEST_CHAIN: '1', GDK_BACKEND: 'x11', LP_NUM_THREADS: '1',
  LIBGL_ALWAYS_SOFTWARE: '1', WEBKIT_DISABLE_DMABUF_RENDERER: '1', NO_AT_BRIDGE: '1' };
for (const key of ['WAYLAND_DISPLAY', 'DISPLAY', 'DBUS_SESSION_BUS_ADDRESS', 'PIPEWIRE_PROPS', 'PIPEWIRE_CONFIG_NAME',
  'PIPEWIRE_QUANTUM', 'PIPEWIRE_RATE', 'PIPEWIRE_LATENCY', 'JACK_DEFAULT_SERVER']) delete env[key];
// The scanner always includes the two system roots for each format. Refuse a populated
// root before starting the app, including in the built-in probe when the picker opens.
delete env.CLAP_PATH;
delete env.VST3_PATH;
for (const prefix of ['/usr/lib', '/usr/local/lib']) {
  for (const format of ['clap', 'vst3']) {
    const root = join(prefix, format);
    const entries = await readdir(root).catch((error) => {
      if (error.code === 'ENOENT') return [];
      throw error;
    });
    assert.equal(entries.length, 0, `The private probe requires an empty system plugin root: ${root}`);
  }
}
if (table) {
  await mkdir(join(home, '.clap'));
  for (const name of withSources ? ['LfTestGain.clap', 'LfTestTone.clap'] : ['LfTestTone.clap']) await copyFile(join(fixtures, 'clap', name), join(home, '.clap', name));
} else if (fixtures) {
  const vst = 'LfTestSquare.vst3/Contents/x86_64-linux';
  await mkdir(join(home, '.clap'));
  await mkdir(join(home, '.vst3', vst), { recursive: true });
  await copyFile(join(fixtures, 'clap/LfTestGain.clap'), join(home, '.clap/LfTestGain.clap'));
  await copyFile(join(fixtures, 'vst3', vst, 'LfTestSquare.so'), join(home, '.vst3', vst, 'LfTestSquare.so'));
}
const children = [];
function start(cmd, args) {
  const child = spawn(cmd, args, { env, detached: true, stdio: ['ignore', 'inherit', 'inherit'] });
  console.log(`Private ${cmd} process group: ${child.pid}`);
  children.push(child);
  return child;
}
process.on('exit', () => sources.killGroups(children));
process.on('SIGTERM', () => process.exit(143));
process.on('SIGINT', () => process.exit(130));

const RATE = 48000;
const phases = table ? table.PHASES.map((p) => p.name) : fixtures
  ? ['dry', 'gain', 'gain-square', 'square-gain', 'change-rate', 'restored', 'survivor', 'empty']
  : ['dry', 'ring-echo', 'echo-ring', 'ring-bypassed', 'both-bypassed'];
// The 40 ms pulse's central 32 ms spans 48 carrier periods. At the 125 ms delay the carrier
// advances exactly 187.5 periods: an echo after the ring copies the modulation, one ahead of
// the ring gets its opposite. Both predictions use the phase actually measured in the direct pulse.
const dry = [];
function checkSignal(pcm, phase) {
  assert.equal(pcm.length, RATE * 2 * 4, 'one second of stereo float32');
  const gain = 0.5; // The insert defaults for ring level and echo level, with feedback set to zero.
  const ring = phase === 'ring-echo' || phase === 'echo-ring';
  const echo = ring || phase === 'ring-bypassed';
  const sign = phase === 'echo-ring' ? -1 : 1;
  for (let ch = 0; ch < 2; ch++) {
    const samples = Float32Array.from({ length: RATE }, (_, i) => pcm.readFloatLE((2 * i + ch) * 4));
    const peak = samples.reduce((m, v) => Math.max(m, Math.abs(v)), 0);
    assert(peak > 0.0001 && peak < 1, `${phase} ch ${ch + 1}: peak ${peak}`);
    const onset = samples.findIndex((v) => Math.abs(v) > peak * 0.1);
    const n = 1536;
    const start = onset + 192;
    assert(onset > 0 && start + n + 6000 <= RATE, `Invalid pulse onset ${onset}`);
    const direct = samples.subarray(start, start + n);
    const mean = direct.reduce((sum, v) => sum + v, 0) / n;
    if (phase === 'dry') dry[ch] = mean;
    assert(dry[ch] > 0.0001 && Math.abs(mean / dry[ch] - 1) < 0.025, `dry gain changed: ${mean} vs ${dry[ch]}`);
    let sin = 0, cos = 0;
    for (let i = 0; i < n; i++) {
      const angle = i * 2 * Math.PI * 1500 / RATE;
      sin += (direct[i] / dry[ch] - 1) * Math.sin(angle) * 2 / n;
      cos += (direct[i] / dry[ch] - 1) * Math.cos(angle) * 2 / n;
    }
    const depth = Math.hypot(sin, cos);
    assert(Math.abs(depth - (ring ? gain : 0)) < 0.025, `${phase}: 1500 Hz modulation depth ${depth}`);
    let directError = 0, repeatError = 0, oppositeError = 0;
    for (let i = 0; i < n; i++) {
      const angle = i * 2 * Math.PI * 1500 / RATE;
      const modulation = ring ? sin * Math.sin(angle) + cos * Math.cos(angle) : 0;
      directError += (direct[i] / dry[ch] - (1 + modulation)) ** 2;
      const expectedRepeat = echo ? gain * (1 + sign * modulation) : 0;
      const repeat = samples[start + i + 6000] / dry[ch];
      repeatError += (repeat - expectedRepeat) ** 2;
      oppositeError += (repeat - gain * (1 - sign * modulation)) ** 2;
    }
    const directRms = Math.sqrt(directError / n);
    const repeatRms = Math.sqrt(repeatError / n);
    const oppositeRms = ring ? Math.sqrt(oppositeError / n) : null;
    const outsidePeak = samples.reduce((m, v, i) => {
      const inside = (offset) => i >= onset + offset - 96 && i < onset + offset + RATE / 25 + 96;
      return inside(0) || (echo && inside(6000)) ? m : Math.max(m, Math.abs(v));
    }, 0) / dry[ch];
    console.log(`${phase} ch ${ch + 1} dry=${mean.toFixed(5)} depth=${depth.toFixed(4)} directRms=${directRms.toFixed(4)} repeatRms=${repeatRms.toFixed(4)} oppositeRms=${oppositeRms?.toFixed(4) ?? '-'} outsidePeak=${outsidePeak.toFixed(4)}`);
    if (ring) assert(oppositeRms > 0.30, `${phase}: insufficient separation from the opposite order`);
    assert(directRms < 0.035 && repeatRms < 0.035 && outsidePeak < 0.025, `${phase}: monitor differs from the predicted waveform`);
  }
}

// For the 0.1 input pulse, CLAP gives x/2 and VST3 gives 4x|x|. The master is 0.5.
// Reject dropouts and unexpected sound outside the pulse as well as the wrong steady level.
function checkExternal(pcm, phase, rate) {
  const amplitudes = { dry: 0.05, gain: 0.025, 'gain-square': 0.005, 'square-gain': 0.010,
    restored: 0.010, survivor: 0.025, empty: 0.05 };
  const expected = amplitudes[phase];
  assert.equal(pcm.length, rate * 2 * 4, 'one second of stereo float32');
  for (let ch = 0; ch < 2; ch++) {
    const samples = Float32Array.from({ length: rate }, (_, i) => pcm.readFloatLE((2 * i + ch) * 4));
    const onset = samples.findIndex((v) => v > expected / 2);
    const end = onset + rate / 25;
    assert(onset > rate / 5 && end < rate / 2, `${phase} ch ${ch + 1}: invalid pulse onset ${onset}`);
    let error = 0;
    for (let i = 0; i < rate; i++) {
      // The engine's limiter can round the pulse's very edges.
      if (Math.abs(i - onset) <= 32 || Math.abs(i - end) <= 32) continue;
      const want = i > onset && i < end ? expected : 0;
      error = Math.max(error, Math.abs(samples[i] - want));
    }
    const level = samples[onset + Math.floor(rate / 50)];
    console.log(`${phase} ch ${ch + 1}: ${rate} Hz, level ${level.toFixed(5)}, expected ${expected.toFixed(5)}, max error ${error.toFixed(6)}`);
    assert(error <= expected * 0.03, `${phase}: monitor differs from the expected pulse`);
  }
}

async function changeRate() {
  for (const [key, value] of [['clock.allowed-rates', '[ 48000 44100 ]'], ['clock.rate', '44100'], ['clock.force-rate', '44100']]) {
    execFileSync('pw-metadata', ['-n', 'settings', '0', key, value], { env, timeout: 3000 });
  }
  for (let i = 0; i < 30; i++) {
    const rate = execFileSync('pw-jack', ['jack_samplerate'], { env, timeout: 3000, encoding: 'utf8' }).trim();
    if (rate === '44100') return;
    await sleep(100);
  }
  throw new Error('The private JACK graph did not switch to 44100 Hz');
}

// A table mode records every check and goes on (`chain-sources.mjs`, `chain-fx.mjs`); a fatal page error still ends it.
// `error`: a capture that failed or checks that threw, not a measured failure.
const checks = [];
const memo = {};
function record(name, ok, detail, error = false) {
  checks.push({ name, ok: !!ok, error });
  console.log(`${ok ? 'ok  ' : error ? 'ERROR' : 'FAIL'} ${name}${detail ? ` (${detail})` : ''}`);
}
async function tablePhase(phase, seen) {
  console.log(`${phase.n} ${phase.name}: page saw ${JSON.stringify(seen)}`);
  if (phase.name === 'change-rate') {
    await changeRate();
    return;
  }
  let pcm = null;
  try {
    pcm = execFileSync('pw-jack', [helper, String(phase.rate)], { env, timeout: 8000, maxBuffer: 2e6, stdio: ['ignore', 'pipe', 'inherit'] });
    await writeFile(join(dir, phase.name + '.f32'), pcm);
  } catch (error) {
    record(`${phase.n} ${phase.name}: the capture`, false, String(error.message), true);
    return;
  }
  try {
    table.check(phase, pcm, seen, memo, record);
  } catch (error) {
    record(`${phase.n} ${phase.name}: the checks ran`, false, String(error.stack ?? error), true);
  }
}

const route = '/__chain_probe/' + randomUUID();
const verdict = Promise.withResolvers();
let index = 0;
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
      name: 'private-native-chain-probe',
      transformIndexHtml: () => [
        { tag: 'script', injectTo: 'head-prepend', children: `
          window.__chainProbeUrl = ${JSON.stringify(route)};
          window.__chainExternal = ${!!fixtures};
          window.__chainSources = ${withSources};
          window.__chainFx = ${mode === '--reverb-ott'};
          window.__chainReopenKeys = ${Number(process.env.LF_CHAIN_REOPEN_KEYS ?? 0)};
          window.__chainControl = ${JSON.stringify(control ?? '')};
          localStorage.setItem('lf.guitarFirst', '1');
          localStorage.setItem('lf.clickVolume', '0');
          localStorage.setItem('lf.masterVolume', '0.5');
          localStorage.setItem('lf.audioDevices', '{"bufferFrames":512,"slotInputChannels":[0,1]}');
        ` },
        { tag: 'script', injectTo: 'body', attrs: { type: 'module', src: '/verify/linux-app/chain-controls.mjs' } },
      ],
      configureServer(dev) {
        dev.middlewares.use(route, async (req, res) => {
          try {
            assert.equal(req.method, 'POST');
            let body = '';
            for await (const chunk of req) body += chunk;
            const { phase, message, units, seen } = JSON.parse(body);
            if (phase === 'log') {
              console.log(`[page] ${message}`);
              res.end('ok');
              return;
            }
            if (phase === 'failed') throw Error(message);
            if (index === phases.length) {
              assert.equal(phase, 'done');
              res.end('ok');
              verdict.resolve();
              return;
            }
            if (phase.startsWith('diag-')) {
              // `LF_CHAIN_REOPEN_KEYS` (chain-controls.mjs): a rate change, or a capture's level printed.
              const to = JSON.parse(body).to;
              if (phase === 'diag-rate') {
                for (const [key, value] of [['clock.allowed-rates', '[ 48000 44100 ]'], ['clock.rate', String(to)], ['clock.force-rate', String(to)]]) {
                  execFileSync('pw-metadata', ['-n', 'settings', '0', key, value], { env, timeout: 3000 });
                }
                for (let i = 0; i < 30 && execFileSync('pw-jack', ['jack_samplerate'], { env, timeout: 3000, encoding: 'utf8' }).trim() !== String(to); i++) await sleep(100);
              } else {
                const rate = Number(execFileSync('pw-jack', ['jack_samplerate'], { env, timeout: 3000, encoding: 'utf8' }).trim());
                const pcm = execFileSync('pw-jack', [helper, String(rate)], { env, timeout: 8000, maxBuffer: 2e6, stdio: ['ignore', 'pipe', 'inherit'] });
                const s = Float32Array.from({ length: rate }, (_, i) => pcm.readFloatLE(8 * i));
                console.log(`REOPEN-KEY ${phase} ${body.slice(0, 200)} rate ${rate}: mean ${(s.reduce((a, v) => a + v, 0) / rate).toFixed(6)}, zero frames ${s.filter((v) => v === 0).length}, first nonzero ${s.findIndex((v) => v !== 0)}`);
              }
              res.end('ok');
              return;
            }
            assert.equal(phase, phases[index]);
            if (table) {
              await tablePhase(table.PHASES[index], seen);
              index++;
              res.end('ok');
              return;
            }
            if (fixtures) console.log(`${phase} applied units:`, units);
            if (phase === 'change-rate') {
              await changeRate();
            } else {
              const rate = ['restored', 'survivor', 'empty'].includes(phase) ? 44100 : RATE;
              const pcm = execFileSync('pw-jack', [helper, String(rate)], { env, timeout: 8000, maxBuffer: 2e6, stdio: ['ignore', 'pipe', 'inherit'] });
              await writeFile(join(dir, phase + '.f32'), pcm);
              if (fixtures) checkExternal(pcm, phase, rate);
              else checkSignal(pcm, phase);
            }
            index++;
            res.end('ok');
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
  const child = start('dbus-run-session', ['--', 'xvfb-run', '-a', '-n', '160', '-s', '-screen 0 1600x1000x24 -nolisten tcp', 'pw-jack', resolve(app)]);
  child.on('error', verdict.reject);
  child.on('exit', (code, signal) => verdict.reject(Error(`App exited (${code ?? signal}) before verdict`)));
  const bound = table ? 240 : 90;
  timer = setTimeout(() => verdict.reject(Error(`No WebView verdict within ${bound} seconds`)), bound * 1000);
  await verdict.promise;
  if (table) {
    const order = table.PHASES.map((p) => String(p.n));
    const phasesOf = (list) => [...new Set(list.map((c) => c.name.split(' ')[0]))].sort((a, b) => order.indexOf(a) - order.indexOf(b));
    // Phases with a measured (named) failure, and the errors: a failed capture or checks that threw.
    const failed = phasesOf(checks.filter((c) => !c.ok && !c.error));
    const errors = checks.filter((c) => c.error);
    const ran = table.PHASES.length === index;
    console.log(`${mode}: ${checks.length} checks over ${index} of ${table.PHASES.length} phases; failed phases: ${failed.join(', ') || 'none'}; errors: ${errors.length ? errors.map((c) => c.name).join('; ') : 'none'}`);
    if (control) {
      const want = table.CONTROLS[control];
      if (ran && !errors.length && JSON.stringify(failed) === JSON.stringify(want)) {
        console.log(`CONTROL HELD: ${control} failed exactly phases ${want.join(', ')}, each on a named check, with no error.`);
        process.exitCode = 1;
      } else {
        console.log(`CONTROL DID NOT HOLD: ${control} must fail exactly phases ${want.join(', ')}, each on a named check, with no error${errors.length ? ` (errors in phases ${phasesOf(errors).join(', ')})` : ''}.`);
        process.exitCode = 2;
      }
    } else if (failed.length || errors.length) {
      for (const c of checks.filter((c) => !c.ok)) console.log(`  ${c.error ? 'ERROR' : 'FAIL'} ${c.name}`);
      process.exitCode = 1;
    } else if (!withSources) {
      console.log('PASS: REVERB (slot A, the input pulse) and OTT (slot B, LF Test Tone\'s held key) added from their + menus, their knobs and lamps, and the IN FX kind toggles as a learned pedal/key action runs them (each kind off leaves the other unit processing), heard on both channels, and kept with their params and sound through a 48 → 44.1 kHz reopen.');
    } else {
      console.log('PASS: SYNTH (Lead, Organ, its level) and LF Test Tone at slot A\'s head from the PC keyboard, at 48 and 44.1 kHz, the keys following a SYNTH added to slot B, the input back after, and a one-bar looper take of a held SYNTH note replaying.');
    }
  } else if (fixtures) console.log('PASS: CLAP and VST3, both orders, restored at 44100 Hz and removed; both JACK channels matched.');
  else console.log('PASS: Ring → Echo, dragged Echo → Ring and bypass matched on both JACK monitor channels.');
} finally {
  clearTimeout(timer);
  // SIGTERM, SIGKILL after 3 s, and each process group confirmed gone before the profile goes.
  if ((await sources.endGroups(children)).length) process.exitCode = 3;
  await server?.close();
  // Keep only the raw captures.
  for (const name of ['home', 'runtime', 'vite', 'chain-signal']) {
    await rm(join(dir, name), { recursive: true, force: true, maxRetries: 3 }).catch((e) => console.log(`Could not remove ${name}: ${e.message}`));
  }
}
