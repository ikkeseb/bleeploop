// From the repo root: node verify/linux-app/chain-probe.mjs APP
// APP is a Tauri debug binary built with build.devUrl http://127.0.0.1:14937 (docs/VERIFY.md).
// Private PipeWire source and sink, Xvfb, D-Bus session and profile. Measures the real sink monitor;
// both insert orders have mathematically different first repeats. No hardware or player latency claim.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { existsSync } from 'node:fs';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { createServer } from 'vite';

const [app] = process.argv.slice(2);
assert(app && existsSync(app), 'Arguments: APP (a debug binary built for http://127.0.0.1:14937)');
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
const children = [];
function start(cmd, args) {
  const child = spawn(cmd, args, { env, detached: true, stdio: ['ignore', 'inherit', 'inherit'] });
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

const RATE = 48000;
const phases = ['dry', 'ring-echo', 'echo-ring', 'ring-bypassed', 'both-bypassed'];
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
            const { phase, message } = JSON.parse(body);
            if (phase === 'failed') throw Error(message);
            if (index === phases.length) {
              assert.equal(phase, 'done');
              res.end('ok');
              verdict.resolve();
              return;
            }
            assert.equal(phase, phases[index]);
            const pcm = execFileSync('pw-jack', [helper], { env, timeout: 8000, maxBuffer: 2e6, stdio: ['ignore', 'pipe', 'inherit'] });
            await writeFile(join(dir, phase + '.f32'), pcm);
            checkSignal(pcm, phase);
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
  timer = setTimeout(() => verdict.reject(Error('No WebView verdict within 90 seconds')), 90000);
  await verdict.promise;
  console.log('PASS: Ring → Echo, dragged Echo → Ring and bypass matched on both JACK monitor channels.');
} finally {
  clearTimeout(timer);
  stop();
  await server?.close();
}
