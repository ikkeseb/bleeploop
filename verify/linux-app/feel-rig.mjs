// The private machine feel.mjs measures on: PipeWire with a guitar source and a sink, a D-Bus, Xvfb and one
// launch of the app at a time, each watched from outside (feel-audio.c, feel-screen.c, /proc and the app's
// stdout), all on one clock (CLOCK_REALTIME, ms since the epoch). Nothing here meets the desktop's graph,
// display or profile: every environment is built from scratch.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { chmodSync, closeSync, existsSync, mkdirSync, openSync, readFileSync, readdirSync, readlinkSync, writeFileSync, writeSync } from 'node:fs';
import { loadavg } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';

export const RATE = 48000;
/** The guitar: a steady tone the loops never hold, at a played level. */
export const GUITAR = { hz: 1500, level: 0.1 };
export const wall = () => performance.timeOrigin + performance.now();
export const load = () => loadavg()[0];
const here = import.meta.dirname;

export async function until(what, get, timeout = 15000, every = 50) {
  for (const end = Date.now() + timeout; ;) {
    const value = await get();
    if (value) return value;
    if (Date.now() > end) throw new Error(`timed out (${timeout} ms): ${what}`);
    await sleep(every);
  }
}
const alive = (pid) => { try { return !readFileSync(`/proc/${pid}/stat`, 'utf8').includes(') Z '); } catch { return false; } };
const inSession = (sid) => {
  try { return execFileSync('pgrep', ['-s', String(sid)], { encoding: 'utf8' }).trim().split('\n').filter(Boolean).map(Number); }
  catch (error) { if (error.status === 1) return []; throw error; }
};

export class Rig {
  constructor(dir, xvfb) {
    Object.assign(this, { dir, xvfb, run: join(dir, 'run'), bin: join(dir, 'bin'), sessions: new Set() });
    for (const d of [this.run, this.bin]) mkdirSync(d, { recursive: true, mode: 0o700 });
    process.on('exit', () => { for (const pid of this.sessions) this.kill(pid, 'SIGKILL'); });
    for (const s of ['SIGTERM', 'SIGINT']) process.on(s, () => process.exit(1));
  }
  env(home) {
    return {
      PATH: process.env.PATH, LANG: process.env.LANG ?? 'C.UTF-8', HOME: home, XDG_CONFIG_HOME: join(home, '.config'),
      XDG_DATA_HOME: join(home, '.local/share'), XDG_CACHE_HOME: join(home, '.cache'), XDG_STATE_HOME: join(home, '.local/state'),
      XDG_RUNTIME_DIR: this.run, PIPEWIRE_RUNTIME_DIR: this.run, PIPEWIRE_REMOTE: 'pipewire-0', PIPEWIRE_CONFIG_DIR: '/usr/share/pipewire',
      DISABLE_RTKIT: '1', DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(this.run, 'bus')}`, ...(this.display ? { DISPLAY: this.display } : {}),
      GDK_BACKEND: 'x11', LIBGL_ALWAYS_SOFTWARE: '1', WEBKIT_DISABLE_DMABUF_RENDERER: '1', NO_AT_BRIDGE: '1', LP_NUM_THREADS: '1',
    };
  }
  /** A child in a session of its own; its output goes to `onLine` (stamped) or to a log in the run folder. */
  start(name, cmd, args, env, { onLine, fds = [] } = {}) {
    const out = onLine ? 'pipe' : openSync(join(this.run, `${name}.log`), 'a');
    const child = spawn(cmd, args, { env, detached: true, stdio: ['ignore', out, out, ...fds] });
    this.sessions.add(child.pid);
    if (onLine) for (const stream of [child.stdout, child.stderr]) {
      let rest = '';
      stream.on('data', (data) => {
        const t = wall();
        const lines = (rest + data).split('\n');
        rest = lines.pop();
        for (const line of lines) onLine(t, line);
      });
    } else closeSync(out);
    return child;
  }
  kill(pid, signal) {
    let pids = [];
    try { pids = inSession(pid); } catch {}
    for (const p of pids) try { process.kill(p, signal); } catch {}
  }
  async end(pid, bound = 3000) {
    this.kill(pid, 'SIGTERM');
    for (const end = Date.now() + bound; inSession(pid).length && Date.now() < end;) await sleep(20);
    this.kill(pid, 'SIGKILL');
    await until(`session ${pid} gone`, () => !inSession(pid).length, 3000);
    this.sessions.delete(pid);
  }
  async up(screen = '2560x1440x24') {
    const cc = (name, ...libs) => execFileSync('cc', ['-std=gnu11', '-O2', '-Wall', '-Wextra', '-Werror', join(here, `${name}.c`), '-o', join(this.bin, name), ...libs]);
    cc('feel-audio', '-ljack', '-lm');
    cc('feel-screen', '-lX11');
    execFileSync('cc', ['-shared', '-fPIC', '-std=gnu11', '-O2', '-Wall', '-Wextra', '-Werror', join(here, 'feel-mark.c'), '-o', join(this.bin, 'feel-mark.so'), '-ldl', '-lpthread']);
    const base = this.env(join(this.dir, 'rig-home'));
    this.start('pipewire', 'pipewire', [], { ...base, XDG_CONFIG_HOME: this.run });
    await until('the private PipeWire', () => existsSync(join(this.run, 'pipewire-0')), 5000, 20);
    for (const [node, media] of [['fixture_out', 'Audio/Sink'], ['fixture_src', 'Audio/Source/Virtual']]) {
      execFileSync('pw-cli', ['create-node', 'adapter', `{ factory.name=support.null-audio-sink node.name=${node} node.description=${node} media.class=${media} object.linger=true audio.position=[ FL FR ] adapter.auto-port-config={ mode=dsp monitor=true position=preserve } }`], { env: base, timeout: 5000 });
    }
    const conf = join(this.run, 'bus.conf');
    writeFileSync(conf, `<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path=${join(this.run, 'bus')}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
`);
    this.start('dbus', 'dbus-daemon', [`--config-file=${conf}`, '--nofork', '--nosyslog'], base);
    await until('the private D-Bus', () => existsSync(join(this.run, 'bus')), 5000, 20);
    let n = 150;
    while (existsSync(`/tmp/.X11-unix/X${n}`) || existsSync(`/tmp/.X${n}-lock`)) n++;
    const file = join(this.run, 'display');
    this.start('xvfb', this.xvfb, [`:${n}`, '-displayfd', '3', '-screen', '0', screen, '-nolisten', 'tcp'], base, { fds: [openSync(file, 'w')] });
    await until('the private display', () => readFileSync(file, 'utf8').trim(), 10000, 25);
    assert(Number(readFileSync(file, 'utf8')) >= 150, 'the display must be a private one (150 or above)');
    this.display = `:${readFileSync(file, 'utf8').trim()}`;
    this.wrapper = join(this.bin, 'app.sh');
    writeFileSync(this.wrapper, `#!/bin/sh
app=$FEEL_APP out=$FEEL_OUT
date +%s%N > "$out/start"
env -u FEEL_APP -u FEEL_OUT -u FEEL_PRELOAD \${FEEL_PRELOAD:+LD_PRELOAD="$FEEL_PRELOAD"} "$app" "$@" &
echo $! > "$out/pid"
wait $!
echo $? > "$out/status"
`);
    chmodSync(this.wrapper, 0o755);
  }
  /** The whole private display as a PNG (ImageMagick). */
  picture(file) {
    try { execFileSync('magick', ['import', '-window', 'root', file], { env: this.env(this.dir), timeout: 20000, stdio: 'ignore' }); }
    catch (error) { console.error(`no picture ${file}: ${error.message}`); }
  }
  async down() { for (const pid of [...this.sessions].reverse()) await this.end(pid); }

  /** One launch on `home`, watched from before its start, as a click starts it. `size`: the window's size, set
   * as it appears. `plan`: what feel-page.js presses by itself; null: no stopwatch in the app, nor `exec`. */
  async launch(tag, app, home, { size = null, screenEvery = 10, plan = {} } = {}) {
    const out = join(this.dir, 'launches', tag);
    mkdirSync(out, { recursive: true });
    const env = { ...this.env(home), FEEL_APP: app, FEEL_OUT: out };
    const l = { rig: this, tag, out, home, lines: [], processes: [], load: load(), size, questions: new Map(), asked: 0 };
    if (plan) {
      const page = readFileSync(join(here, 'feel-page.js'), 'utf8').replace('const FEEL_PLAN = {};', `const FEEL_PLAN = ${JSON.stringify(plan)};`);
      writeFileSync(join(out, 'page.js'), page);
      const ask = join(out, 'ask');
      execFileSync('mkfifo', ['-m', '600', ask]);
      l.ask = openSync(ask, 'r+');
      Object.assign(env, { FEEL_PRELOAD: join(this.bin, 'feel-mark.so'), FEEL_MARKS: join(out, 'marks'), FEEL_PAGE: join(out, 'page.js'), FEEL_ASK: ask });
    }
    const line = (t, text) => {
      const i = text.indexOf('FEELANS {');
      if (i < 0) { l.lines.push([t, text]); return; }
      const { id, value, error } = JSON.parse(text.slice(i + 8));
      const q = l.questions.get(id);
      l.questions.delete(id);
      if (error === undefined) q?.resolve(value); else q?.reject(new Error(error));
    };
    l.ear = this.start('ear', 'pw-jack', [join(this.bin, 'feel-audio'), this.run, join(out, 'audio.f32'), join(out, 'audio.clk'), String(GUITAR.hz), String(GUITAR.level)], this.env(home), { onLine: (t, s) => { l.earReady ||= s === 'ready'; if (s !== 'ready') console.error('ear:', s); } });
    await until('the capture', () => l.earReady, 5000, 10);
    l.eye = this.start('eye', join(this.bin, 'feel-screen'), [join(out, 'screen.bin'), String(screenEvery), ...(size ?? []).map(String)], this.env(home));
    l.leader = this.start(`app-${tag}`, this.wrapper, [], env, { onLine: line });
    await until('the app started', () => existsSync(join(out, 'pid')) && readFileSync(join(out, 'pid'), 'utf8').trim(), 10000, 2);
    l.start = Number(readFileSync(join(out, 'start'), 'utf8')) / 1e6;
    l.pid = Number(readFileSync(join(out, 'pid'), 'utf8'));
    this.watch(l);
    return l;
  }
  /** Run `script` (a function's body, its `arguments` from `args`) in the app's page; answers what it returns. */
  async exec(l, script, args = [], bound = 10000) {
    const id = ++l.asked;
    const answer = new Promise((done, fail) => { l.questions.set(id, { resolve: done, reject: fail }); });
    const text = Buffer.from(`window.__FEEL.answer(${id}, () => (function () { ${script} }).apply(null, ${JSON.stringify(args)}));`);
    const whole = Buffer.concat([Buffer.from(`${text.length}\n`), text]);
    // A pipe holds 64 KB: a large script goes in as the app reads it.
    for (let sent = 0; sent < whole.length;) {
      sent += writeSync(l.ask, whole, sent, Math.min(32768, whole.length - sent));
      if (whole.length > 32768) await sleep(0);
    }
    const late = new AbortController();
    const bounded = sleep(bound, null, { signal: late.signal }).then(() => { l.questions.delete(id); throw new Error('the page did not answer'); });
    bounded.catch(() => {});
    try { return await Promise.race([answer, bounded]); } finally { late.abort(); }
  }
  /** The app's process tree, each process once per program it ran, polled for the first seconds of a launch. */
  watch(l) {
    const known = new Set();
    const visit = (pid) => {
      let exe = null;
      try { exe = readlinkSync(`/proc/${pid}/exe`); } catch {}
      const key = `${pid}:${exe}`;
      if (exe && !known.has(key)) {
        known.add(key);
        let args = '';
        try { args = readFileSync(`/proc/${pid}/cmdline`, 'utf8').split('\0').slice(1, 4).join(' '); } catch {}
        l.processes.push({ t: wall(), pid, name: exe.split('/').pop(), args });
      }
      try {
        for (const tid of readdirSync(`/proc/${pid}/task`)) {
          for (const kid of readFileSync(`/proc/${pid}/task/${tid}/children`, 'utf8').split(' ').filter(Boolean)) visit(Number(kid));
        }
      } catch {}
    };
    l.watcher = setInterval(() => visit(l.pid), 5);
    setTimeout(() => clearInterval(l.watcher), 12000).unref();
  }
  /** The app's own processes now: { app, web, net } pids. */
  pids(l) {
    const pick = (test) => l.processes.filter(test).map((p) => p.pid).filter(alive);
    return { app: pick((p) => p.name === 'app' && !p.args.includes('--scan-one')), web: pick((p) => p.name === 'WebKitWebProcess'), net: pick((p) => p.name === 'WebKitNetworkProcess') };
  }
  /** How long the app's and the page's main threads have run, and stood ready with no core free (ms): what the
   * rest of the machine took from this launch. */
  crowded(l) {
    const read = (pid) => { try { const [ran, waited] = readFileSync(`/proc/${pid}/task/${pid}/schedstat`, 'utf8').split(' ').map(Number); return { ran: Math.round(ran / 1e6), waited: Math.round(waited / 1e6) }; } catch { return null; } };
    const { app, web } = this.pids(l);
    return { app: read(app[0]), web: read(web[0]) };
  }
  /** End a launch. `graceful` closes it from its page, as the window's close does once confirmed. */
  async close(l, graceful = false) {
    clearInterval(l.watcher);
    if (graceful) {
      this.exec(l, 'window.__TAURI_INTERNALS__.invoke("app_confirm_close"); return 1').catch(() => {});
      await until('the app closed', () => existsSync(join(l.out, 'status')) && readFileSync(join(l.out, 'status'), 'utf8').trim(), 15000, 20);
      l.status = Number(readFileSync(join(l.out, 'status'), 'utf8'));
    }
    if (l.ask !== undefined) closeSync(l.ask);
    await this.end(l.leader.pid);
    await this.end(l.ear.pid);
    await this.end(l.eye.pid);
    writeFileSync(join(l.out, 'outside.json'), JSON.stringify({ start: l.start, load: l.load, lines: l.lines, processes: l.processes }));
  }
}

/** The app's own calls as feel-mark.c stamped them: [ms, what]. */
export function marks(l) {
  const file = join(l.out, 'marks');
  if (!existsSync(file)) return [];
  return readFileSync(file, 'utf8').split('\n').filter(Boolean).map((line) => { const i = line.indexOf(' '); return [Number(BigInt(line.slice(0, i)) / 1000n) / 1000, line.slice(i + 1)]; });
}
/** What the page told on the app's stdout (`plan.tell`), or null. */
export function told(l) {
  const line = l.lines.map(([, s]) => s).find((s) => s.includes('FEEL {'));
  return line ? JSON.parse(line.slice(line.indexOf('FEEL {') + 5)) : null;
}
/** When it told, or null: the launch was settled for a second and a half before it. */
export const toldAt = (l) => l.lines.find(([, s]) => s.includes('FEEL {'))?.[0] ?? null;

/** Drop a file's (or a folder's files') pages from the cache, without root: only clean pages no process maps. */
export function evict(...paths) {
  const script = `import os,sys
for root in sys.argv[1:]:
    files=[root] if os.path.isfile(root) else [os.path.join(d,f) for d,_,fs in os.walk(root) for f in fs]
    for p in files:
        if os.path.islink(p) or not os.path.isfile(p): continue
        fd=os.open(p,os.O_RDONLY); os.fsync(fd); os.posix_fadvise(fd,0,0,os.POSIX_FADV_DONTNEED); os.close(fd)`;
  execFileSync('python3', ['-I', '-c', script, ...paths.map((p) => resolve(p))]);
}

// ── Reading what the ear and the eye kept ───────────────────────────────────────────────────────────────
/** The capture of a launch: `samples` (interleaved stereo), `at(frame)` its wall clock in ms. */
export function heard(l) {
  const raw = readFileSync(join(l.out, 'audio.f32'));
  const samples = new Float32Array(raw.buffer, raw.byteOffset, raw.byteLength >> 2);
  const clk = readFileSync(join(l.out, 'audio.clk'));
  const stamps = [];
  for (let o = 0; o + 24 <= clk.length; o += 24) stamps.push([Number(clk.readBigInt64LE(o)), Number(clk.readBigInt64LE(o + 16) / 1000n) / 1000, Number(clk.readBigInt64LE(o + 8))]);
  const at = (frame) => {
    let lo = 0, hi = stamps.length - 1;
    while (lo < hi) { const mid = (lo + hi + 1) >> 1; if (stamps[mid][0] <= frame) lo = mid; else hi = mid - 1; }
    return stamps[lo][1] + ((frame - stamps[lo][0]) * 1000) / RATE;
  };
  const frameAt = (ms) => { const s = stamps.findLast((p) => p[1] <= ms) ?? stamps[0]; return Math.round(s[0] + ((ms - s[1]) * RATE) / 1000); };
  // Frames the graph skipped between two callbacks (an xrun of the private graph itself).
  let skipped = 0;
  // A jump of more than a second is the graph changing its driver as the app joins it, not a loss.
  for (let i = 1; i < stamps.length; i++) { const lost = stamps[i][2] - stamps[i - 1][2] - (stamps[i][0] - stamps[i - 1][0]); if (lost > 0 && lost < RATE) skipped += lost; }
  return { samples, frames: samples.length / 2, at, frameAt, skipped };
}
/** The level of `hz` in the left channel per `hop` frames over a Hann window of `size` frames. */
export function tone(samples, hz, from = 0, to = samples.length / 2, size = 480, hop = 120) {
  const w = (2 * Math.PI * hz) / RATE;
  const cos = new Float64Array(size), sin = new Float64Array(size);
  for (let i = 0; i < size; i++) {
    const h = (1 - Math.cos((2 * Math.PI * (i + 0.5)) / size)) * (2 / size);
    cos[i] = h * Math.cos(w * i);
    sin[i] = h * Math.sin(w * i);
  }
  const out = [];
  for (let f = Math.max(0, from); f + size <= to; f += hop) {
    let re = 0, im = 0;
    for (let i = 0; i < size; i++) { const v = samples[2 * (f + i)]; re += v * cos[i]; im += v * sin[i]; }
    out.push([f + size / 2, Math.hypot(re, im)]);
  }
  return out;
}
/** The pictures the eye kept: `mapped` (ms) and `frames` [{ t, w, h, rgb }]. */
export function seen(l) {
  const buf = readFileSync(join(l.out, 'screen.bin'));
  const result = { mapped: null, frames: [] };
  for (let o = 0; o + 20 <= buf.length;) {
    const t = Number(buf.readBigInt64LE(o) / 1000n) / 1000, kind = buf.readInt32LE(o + 8), w = buf.readInt32LE(o + 12), h = buf.readInt32LE(o + 16);
    o += 20;
    if (kind === 1) { result.mapped = t; continue; }
    if (o + w * h * 3 > buf.length) break;
    result.frames.push({ t, w, h, rgb: buf.subarray(o, o + w * h * 3) });
    o += w * h * 3;
  }
  return result;
}
