// From the repo root: XVFB=/path/to/Xvfb node verify/linux-app/feel.mjs APP AMP.clap [--only open,import,sound,screen]
//   [--launches N] [--out DIR] [--json FILE] [--quiet PERCENT] [--compare FILE]
// What a player waits for in a release build, in ms: opening the app, loading a jam, changing a sound while the
// loops play, and what the screen costs. APP is a release AppImage (or the bare release binary); AMP.clap is
// what `sh scripts/build-amp-clap.sh DIR` builds. It prints JSON (medians, spread, every sample's machine load)
// and a table on stderr; --compare FILE puts an earlier run's JSON beside it.
//
// The app is not changed: it runs on a private PipeWire graph, display and HOME (feel-rig.mjs), a preloaded
// stopwatch stamps its calls into GTK, WebKit and JACK (feel-mark.c) and adds a page script that notes and
// presses (feel-page.js). A wait ends at what the player gets: the sound at the sink's monitor (feel-audio.c)
// or the pixels in the window (feel-screen.c). Where only the page can say it, the name says so.
//   open    N launches x {empty profile, a real one} x {cold, warm}. The real one: five lanes of eight bars at
//           120 in recovery, the amp in slot A with changed settings, three saved sounds. Cold: the package's
//           and the profile's own pages dropped from the cache (system libraries and fonts other programs map
//           stay: a launch right after a boot is slower still).
//   import  the same jam as a session zip into an empty looper, from the file picked to the sound.
//   sound   a saved sound picked while the five lanes play: the wait, the hole in the guitar, the loops' sound
//           against the same place one loop later.
//   screen  five lanes in a 2560x1440 window: each look briefly, then the default and the heaviest for 20 s.
// What it cannot show: a GPU (the display is drawn in software, so the web process's CPU holds the painting a
// GPU would do), a real interface's own buffers, and a desktop's compositor.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { cpus } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { GUITAR, RATE, Rig, evict, heard, load, marks, seen, told, toldAt, tone, until, wall } from './feel-rig.mjs';
import { JAM, LANES, jamZip } from './feel-jam.mjs';
import * as play from './feel-play.mjs';

const argv = process.argv.slice(2);
const option = (name, fallback) => { const i = argv.indexOf(name); return i < 0 ? fallback : argv.splice(i, 2)[1]; };
const only = option('--only', 'open,import,sound,screen').split(',');
const launches = Number(option('--launches', 7));
const quiet = Number(option('--quiet', 50));
const jsonFile = option('--json');
const compareFile = option('--compare');
const outArg = option('--out');
const [app, amp] = argv.map((p) => resolve(p));
assert(app && amp && existsSync(app) && existsSync(amp), 'Arguments: APP AMP.clap');
assert(process.env.XVFB && existsSync(process.env.XVFB), 'XVFB must name the Xvfb to start');
// Not /tmp: a tmpfs has no cold cache.
const base = resolve(outArg ?? join(process.env.HOME, '.cache/bleeploop-feel'));
mkdirSync(base, { recursive: true });
const dir = mkdtempSync(join(base, 'run-'));
const say = (...a) => console.error(((performance.now()) / 1000).toFixed(1).padStart(6), ...a);
say(`run files: ${dir}`);

// ── Numbers ─────────────────────────────────────────────────────────────────────────────────────────────
const sorted = (v) => [...v].sort((a, b) => a - b);
const quantile = (v, q) => { const s = sorted(v), i = (s.length - 1) * q, lo = Math.floor(i); return s[lo] + (s[Math.min(lo + 1, s.length - 1)] - s[lo]) * (i - lo); };
const round = (x, d = 1) => (x == null || !Number.isFinite(x) ? null : Number(x.toFixed(d)));
/** Median, the middle half's width as a share of it, the ends and how many. */
function stat(values, d = 1) {
  const v = values.filter((x) => x != null && Number.isFinite(x));
  if (!v.length) return null;
  const m = quantile(v, 0.5);
  return { median: round(m, d), spreadPct: m ? round((100 * (quantile(v, 0.75) - quantile(v, 0.25))) / Math.abs(m)) : null, min: round(Math.min(...v), d), max: round(Math.max(...v), d), n: v.length };
}
/** The share of all cores idle over `ms`. */
async function idle(ms = 400) {
  const read = () => { const f = readFileSync('/proc/stat', 'utf8').split('\n')[0].trim().split(/\s+/).slice(1).map(Number); return [f[3] + f[4], f.slice(0, 8).reduce((a, b) => a + b, 0)]; };
  const [i0, t0] = read();
  await sleep(ms);
  const [i1, t1] = read();
  return (100 * (i1 - i0)) / (t1 - t0);
}
/** Wait (at most `bound`) until the machine is at least `quiet` percent idle; answers what it was. */
async function calm(bound = 60000) {
  for (const end = Date.now() + bound; ;) {
    const share = await idle();
    if (share >= quiet || Date.now() > end) return round(share, 0);
    await sleep(500);
  }
}
const freeMiB = () => Math.round(Number(/MemAvailable:\s+(\d+)/.exec(readFileSync('/proc/meminfo', 'utf8'))[1]) / 1024);
const machine = [];
const note = (tag, share, l) => { machine.push({ tag, idlePct: share, load1: round(load(), 1), freeMiB: freeMiB(), ...(l?.crowded ? { crowded: l.crowded } : {}) }); };

// ── The rig and the two profiles ────────────────────────────────────────────────────────────────────────
const rig = new Rig(dir, process.env.XVFB);
await rig.up();
const zip = jamZip();
// The stopwatch knows the app by its program's name, `app`, as it is inside the package.
const packaged = readFileSync(app).subarray(8, 11).toString('latin1') === 'AI\x02';
const staged = join(dir, packaged ? 'BleepLoop.AppImage' : 'app');
cpSync(app, staged);
// Every launch runs in this one HOME, put back from its profile's copy first: the rig record names its plugin
// by its whole path.
const home = join(dir, 'home');
const profiles = { empty: join(dir, 'profile-empty'), jam: join(dir, 'profile-jam') };
function newHome() {
  rmSync(home, { recursive: true, force: true });
  mkdirSync(join(home, '.clap'), { recursive: true });
  cpSync(amp, join(home, '.clap', 'BleepLoop Amp.clap'));
}
const copy = (from, to) => { rmSync(to, { recursive: true, force: true }); execFileSync('cp', ['-a', '--reflink=never', from, to]); };
/** The home as `profile` left it. */
function fresh(profile) {
  copy(profiles[profile], home);
  return home;
}
const SOUNDS = [{ name: 'Feel clean', set: { Gain: 2, Level: 0 } }, { name: 'Feel crunch', set: { Gain: 6, Level: -6 } }, { name: 'Feel lead', set: { Gain: 9, Level: -12 } }];
async function setUp() {
  newHome();
  let l = await rig.launch('setup-empty', staged, home);
  await play.pageUp(l);
  await play.deviceUp(l);
  await sleep(1500);
  await rig.close(l, true);
  copy(home, profiles.empty);
  newHome();
  l = await rig.launch('setup-jam', staged, home);
  try {
    await play.pageUp(l);
    await play.deviceUp(l);
    await play.addAmp(l);
    await play.live(l);
    for (const { name, set } of SOUNDS) {
      say(`${name}:`, (await play.amp(l, set)).join(' '));
      await sleep(300);
      await play.saveSound(l, name);
    }
    await play.carryJam(l, zip);
    await play.importJam(l);
    await until('the jam in recovery', () => { let n = 0; try { n = Number(statSync(findDb(home)).size); } catch {} return n > 3e7; }, 15000, 200);
    await sleep(3000);
  } catch (error) {
    rig.picture(join(dir, 'setup-failed.png'));
    throw error;
  }
  await rig.close(l, true);
  assert.equal(l.status, 0, 'the setup launch exited cleanly');
  copy(home, profiles.jam);
}
function findDb(home) {
  const list = execFileSync('find', [home, '-name', 'IndexedDB.sqlite3', '-size', '+1M'], { encoding: 'utf8' }).trim().split('\n');
  return list[0];
}

// ── Reading one launch ──────────────────────────────────────────────────────────────────────────────────
const LEVEL_ON = 1e-3;
/** The first picture with the app in it (half of what the settled window draws over the blank one), and the
 * whole of it (95 %). */
function pictures(l) {
  const { mapped, frames } = seen(l);
  const last = frames.at(-1), size = last ? last.w * last.h : 0;
  const same = frames.filter((f) => f.w * f.h === size);
  if (!same.length) return { mapped };
  const blank = same[0].rgb, drawn = [];
  const differs = (a, b, i) => Math.abs(a[i] - b[i]) + Math.abs(a[i + 1] - b[i + 1]) + Math.abs(a[i + 2] - b[i + 2]) > 30;
  for (let i = 0; i < size * 3; i += 3) if (differs(last.rgb, blank, i)) drawn.push(i);
  const share = (f) => drawn.reduce((n, i) => n + !differs(f.rgb, last.rgb, i), 0) / Math.max(1, drawn.length);
  const shares = same.map((f) => [f.t, share(f)]);
  return { mapped, first: shares.find(([, s]) => s >= 0.5)?.[0], whole: shares.find(([, s]) => s >= 0.95)?.[0] };
}
/** When the loops are heard, when the guitar is heard at all, and when it is heard as it stays (the saved sound). */
function sounds(l) {
  const h = heard(l);
  const lanes = LANES.map((hz) => tone(h.samples, hz, 0, h.frames, 2400, 240));
  const loops = lanes[0].findIndex((_, i) => lanes.every((lane) => lane[i][1] > LEVEL_ON * 3));
  const guitar = tone(h.samples, GUITAR.hz);
  const third = tone(h.samples, GUITAR.hz * 3);
  const settled = toldAt(l) ?? h.at(h.frames - 1) - 1500;
  const last = (list) => { const v = list.filter(([f]) => { const t = h.at(f); return t > settled - 900 && t < settled - 200; }).map((p) => p[1]); return v.length ? quantile(v, 0.5) : 0; };
  const steady = last(guitar), steady3 = last(third);
  const near = (i) => Math.abs(guitar[i][1] / steady - 1) < 0.15 && Math.abs(third[i][1] - steady3) < 0.15 * steady;
  let as = -1;
  if (steady > LEVEL_ON) for (let i = 0; i + 20 < guitar.length; i++) if (near(i) && near(i + 10) && near(i + 20)) { as = i; break; }
  const on = guitar.findIndex(([, v]) => v > LEVEL_ON);
  // A window hears a sound that starts at its end: a quarter window earlier than its middle is within 3 ms.
  return { loops: loops < 0 ? null : h.at(lanes[0][loops][0]), guitar: on < 0 ? null : h.at(guitar[on][0]), sound: as < 0 ? null : h.at(guitar[as][0]), skipped: h.skipped };
}
/** Every named step of a launch, ms from its start. */
function steps(l) {
  const all = {};
  const put = (name, t) => { if (t != null) all[name] ??= t - l.start; };
  for (const p of l.processes) {
    if (p.args.includes('--scan-one')) put('process: plugin scan child', p.t);
    else put(`process: ${p.name === 'BleepLoop.AppImage' ? 'AppImage runtime' : p.name === 'bash' ? 'AppRun script' : p.name}`, p.t);
  }
  const asked = new Map();
  for (const [t, what] of marks(l)) {
    const m = /^(asked|answered) (\S+)(?: (?:ipc|tauri):\/\/localhost\/?(.*))?$/.exec(what);
    if (!m) { if (!what.startsWith('eval') && !what.startsWith('jack_connect')) put(`native: ${what.replace(/ \/\S*\//, ' ').replace(/ --scan-one/, '')}`, t); continue; }
    if (m[1] === 'asked') { if (!asked.has(m[2])) { asked.set(m[2], decodeURIComponent(m[3] || 'index.html').split('/').pop()); put(`native: asked ${asked.get(m[2])}`, t); } }
    else { put(`native: answered ${asked.get(m[2])}`, t); asked.delete(m[2]); }
  }
  for (const [t, line] of l.lines) {
    const m = /\]\[(?:INFO|WARN)\] (.*)$/.exec(line);
    if (m) put(`log: ${m[1].replace(/\d+/g, 'n').slice(0, 60)}`, t);
  }
  const page = told(l);
  if (page) {
    for (const [name, t] of Object.entries(page.marks)) put(`page: ${name}`, t);
    for (const [t, cmd, , answered] of page.ipc) { put(`page: ${cmd} >`, t); put(`page: ${cmd} <`, answered); }
  }
  return { all, page };
}

// ── 1. Opening ──────────────────────────────────────────────────────────────────────────────────────────
const result = { app, packaged, amp, bytes: statSync(app).size, launches, cores: cpus().length, started: new Date().toISOString() };
async function open() {
  const kinds = ['empty', 'jam'].flatMap((profile) => ['cold', 'warm'].map((cache) => `${profile} ${cache}`));
  const samples = Object.fromEntries(kinds.map((k) => [k, []]));
  const stepsOf = Object.fromEntries(kinds.map((k) => [k, []]));
  let failures = 0;
  for (let n = 0; n < launches; n++) for (const kind of kinds) {
    const [profile, cache] = kind.split(' ');
    fresh(profile);
    if (cache === 'cold') evict(staged, home);
    else { readFileSync(staged); const db = findDb(home); if (db) readFileSync(db); }
    const share = await calm();
    const plan = profile === 'empty' ? { rec: true, tell: ['REC taken'] } : { live: true, tell: ['LIVE on', 'amp seated', 'lanes shown playing'] };
    const tag = `open-${profile}-${cache}-${n}`;
    const l = await rig.launch(tag, staged, home, { plan });
    try {
      await until(`${tag} told`, () => told(l), 25000, 50);
    } catch (error) { failures++; say(error.message); }
    l.crowded = rig.crowded(l);
    await rig.close(l);
    note(tag, share, l);
    const { all, page } = steps(l);
    stepsOf[kind].push(all);
    const p = pictures(l), s = sounds(l), rel = (t) => (t == null ? null : t - l.start);
    const sample = { window: rel(p.mapped), picture: rel(p.first), wholePicture: rel(p.whole), device: all['page: device open'] ?? null };
    if (profile === 'empty') Object.assign(sample, { recTaken: all['page: REC taken'] ?? null });
    else Object.assign(sample, { liveTaken: all['page: LIVE on'] ?? null, guitarHeard: rel(s.guitar), soundHeard: rel(s.sound), loopsHeard: rel(s.loops) });
    sample.crowdedMs = (l.crowded.app?.waited ?? 0) + (l.crowded.web?.waited ?? 0);
    samples[kind].push(sample);
    say(tag, JSON.stringify(Object.fromEntries(Object.entries(sample).map(([k, v]) => [k, round(v, 0)]))), `idle ${share} % presses ${JSON.stringify(page?.presses ?? {})}`);
  }
  // The stopwatch's own weight: the same warm launch with nothing of it in the app.
  const bare = [];
  for (let n = 0; n < Math.min(launches, 5); n++) {
    fresh('jam');
    const share = await calm();
    const l = await rig.launch(`open-bare-${n}`, staged, home, { plan: null });
    await sleep(3500);
    await rig.close(l);
    note(l.tag, share);
    const p = pictures(l), s = sounds(l);
    bare.push({ picture: p.first - l.start, loopsHeard: s.loops == null ? null : s.loops - l.start });
  }
  const table = (list) => Object.fromEntries(Object.keys(list[0]).map((k) => [k, stat(list.map((s) => s[k]), 0)]));
  result.open = { ...Object.fromEntries(kinds.map((k) => [k, table(samples[k])])), 'jam warm, no stopwatch': table(bare), failures };
  result.steps = Object.fromEntries(kinds.map((k) => {
    const names = [...new Set(stepsOf[k].flatMap(Object.keys))];
    const rows = names.map((name) => [name, stat(stepsOf[k].map((s) => s[name]), 0)]).filter(([, s]) => s && s.n > launches / 2).sort((a, b) => a[1].median - b[1].median);
    return [k, Object.fromEntries(rows)];
  }));
  result.openSamples = samples;
  result.stepSamples = stepsOf;
}

// ── 2. The jam as a session zip into an empty looper ────────────────────────────────────────────────────
async function importing() {
  const list = [], phases = {};
  const l = await rig.launch('import', staged, fresh('empty'), {});
  await play.pageUp(l);
  await play.deviceUp(l);
  await sleep(1500);
  await play.carryJam(l, zip);
  await sleep(500);
  const runs = [];
  for (let n = 0; n < launches; n++) {
    const share = await calm();
    const run = await play.importJam(l);
    note(`import-${n}`, share);
    await sleep(3500); // its save too
    runs.push({ ...run, cleared: wall() });
    await play.clearAll(l);
    await sleep(700);
  }
  const ipc = await play.exec(l, 'return window.__FEEL.ipc');
  await rig.close(l);
  const h = heard(l);
  for (const run of runs) {
    const from = h.frameAt(run.at), lanes = LANES.map((hz) => tone(h.samples, hz, from, h.frameAt(run.at + 3000), 2400, 240));
    const i = lanes[0].findIndex((_, k) => lanes.every((lane) => lane[k][1] > LEVEL_ON * 3));
    list.push(i < 0 ? null : h.at(lanes[0][i][0]) - run.at);
    const loadCall = ipc.find(([t, cmd]) => cmd === 'engine_load_session' && t > run.at);
    if (loadCall) { (phases['read and decode, then handed to native'] ??= []).push(loadCall[0] - run.at); (phases['native load'] ??= []).push(loadCall[3] - loadCall[0]); }
  }
  result.import = { pickedToHeard: stat(list, 0), phases: Object.fromEntries(Object.entries(phases).map(([k, v]) => [k, stat(v, 0)])) };
  result.importSamples = { pickedToHeard: list, ...phases };
  say('import', JSON.stringify(result.import));
}

// ── 3. A saved sound picked while five lanes play ───────────────────────────────────────────────────────
async function soundChange() {
  const l = await rig.launch('sound', staged, fresh('jam'), {});
  await play.pageUp(l);
  await play.deviceUp(l);
  await until('five lanes playing', async () => (await play.lanes(l)).every((s) => s === 'play'));
  await until('the amp', () => play.exec(l, 'return !!document.querySelector(\'.slot--a .unit[data-state="seated"]\')'));
  await play.live(l);
  await sleep(1500);
  const before = await play.status(l), picks = [];
  for (let n = 0; n < Math.max(10, launches + 2); n++) {
    const share = await calm(20000);
    const { name } = SOUNDS[n % SOUNDS.length];
    picks.push({ name, ...(await play.pickSound(l, name)) });
    note(`sound-${n}`, share);
    await sleep(1200);
  }
  await sleep((JAM.frames / RATE) * 1000 + 1500); // one whole loop with no change in it: what the loops sound like alone
  const after = await play.status(l);
  const ipc = await play.exec(l, 'return window.__FEEL.ipc');
  await rig.close(l);
  const h = heard(l);
  const rows = picks.map((pick) => {
    const from = h.frameAt(pick.at - 300), g = tone(h.samples, GUITAR.hz, from, h.frameAt(pick.at + 2400), 240, 48);
    const t = (i) => h.at(g[i][0]) - pick.at;
    const mean = (a, b) => quantile(g.filter((_, i) => t(i) >= a && t(i) < b).map((p) => p[1]), 0.5);
    const was = mean(-250, 0), is = mean(pick.done - pick.at + 600, pick.done - pick.at + 1000);
    const floor = 0.1 * Math.min(was, is);
    let first = -1, last = -1;
    for (let i = 0; i < g.length; i++) if (t(i) > 0 && t(i) < pick.done - pick.at + 600 && g[i][1] < floor) { if (first < 0) first = i; last = i; }
    // How far the guitar leaves the span between the two sounds' own levels while it changes, in dB.
    const during = g.filter((_, i) => t(i) > 0 && t(i) < pick.done - pick.at + 600).map((p) => p[1]);
    const above = Math.max(0, 20 * Math.log10(Math.max(...during) / Math.max(was, is)));
    const below = Math.max(0, 20 * Math.log10(Math.min(was, is) / Math.max(1e-6, Math.min(...during))));
    let settled = Math.max(last, 0);
    while (settled < g.length - 5 && !(Math.abs(g[settled][1] / is - 1) < 0.15 && Math.abs(g[settled + 4][1] / is - 1) < 0.15)) settled++;
    const calls = {};
    for (const [at, cmd, , answered] of ipc) if (at >= pick.at && at < pick.done && answered && !/feed_ack|TAURI_CHANNEL|frontend_log/.test(cmd)) { calls[`${cmd} >`] ??= at - pick.at; calls[`${cmd} <`] = answered - pick.at; }
    // The loops: each lane's tone against the same frames one loop later, 50 ms at a time over the change. Its
    // place in its cycle must not move (a gap or a jump in the loop moves it); its level may, a little, since
    // the master's ceiling answers to the guitar that is louder or softer beside it.
    let phase = 0, least = Infinity;
    for (const hz of LANES) for (let f = h.frameAt(pick.at); f < h.frameAt(pick.at + 1200) && f + JAM.frames + 2400 < h.frames; f += 1200) {
      const [a, b] = [phasor(h.samples, hz, f, 2400), phasor(h.samples, hz, f + JAM.frames, 2400)];
      const turn = Math.abs(Math.atan2(a[1] * b[0] - a[0] * b[1], a[0] * b[0] + a[1] * b[1]));
      phase = Math.max(phase, (turn / (2 * Math.PI * hz)) * 1000);
      least = Math.min(least, Math.hypot(...a) / Math.hypot(...b));
    }
    return { name: pick.name, was, is, wait: t(settled), silence: first < 0 ? 0 : t(last) - t(first), starts: first < 0 ? null : t(first), above, below, pageDone: pick.done - pick.at, calls, loopsMovedMs: phase, loopsLowestPct: 100 * least };
  });
  const names = [...new Set(rows.flatMap((r) => Object.keys(r.calls)))];
  result.sound = {
    pickedToHeard: stat(rows.map((r) => r.wait), 0), guitarSilent: stat(rows.map((r) => r.silence), 0), silenceStartsAfter: stat(rows.map((r) => r.starts), 0), aboveBothDb: stat(rows.map((r) => r.above)), belowBothDb: stat(rows.map((r) => r.below)), menuClosed: stat(rows.map((r) => r.pageDone), 0),
    // Each native call of a change: when its first went out and its last was answered, after the pick.
    steps: Object.fromEntries(names.map((n) => [n, stat(rows.map((r) => r.calls[n]), 0)]).sort((a, b) => a[1].median - b[1].median)), loopsMovedMs: stat(rows.map((r) => r.loopsMovedMs), 3), loopsLowestPct: stat(rows.map((r) => r.loopsLowestPct)),
    missedFrames: after.missingFrames - before.missingFrames, graphSkippedFrames: h.skipped,
  };
  result.soundSamples = rows.map(({ calls: _calls, ...r }) => Object.fromEntries(Object.entries(r).map(([k, v]) => [k, typeof v === 'number' ? round(v, 4) : v])));
  say('sound', JSON.stringify(result.sound));
}
function phasor(samples, hz, from, size) {
  let re = 0, im = 0;
  for (let i = 0; i < size; i++) { const v = samples[2 * (from + i)] * (1 - Math.cos((2 * Math.PI * i) / size)), w = (2 * Math.PI * hz * i) / RATE; re += v * Math.cos(w); im += v * Math.sin(w); }
  return [re, im];
}

// ── 4. The screen ───────────────────────────────────────────────────────────────────────────────────────
const TICK = 100; // clock ticks a second (USER_HZ)
function cpu(pids) {
  let total = 0, main = 0;
  const threads = {};
  for (const pid of pids) try {
    const read = (file) => { const f = readFileSync(file, 'utf8').split(') ')[1].split(' '); return (Number(f[11]) + Number(f[12])) / TICK; };
    total += read(`/proc/${pid}/stat`);
    main += read(`/proc/${pid}/task/${pid}/stat`);
    for (const tid of readdirSync(`/proc/${pid}/task`)) { const name = tid === String(pid) ? 'main' : readFileSync(`/proc/${pid}/task/${tid}/comm`, 'utf8').trim(); threads[name] = (threads[name] ?? 0) + read(`/proc/${pid}/task/${tid}/stat`); }
  } catch {}
  return { total, main, threads };
}
async function look(l, seconds, countPixels) {
  await play.exec(l, play.WATCH_FRAMES, [countPixels]);
  const p = rig.pids(l), at = wall(), c0 = { app: cpu(p.app), web: cpu(p.web), net: cpu(p.net) };
  await sleep(seconds * 1000);
  const c1 = { app: cpu(p.app), web: cpu(p.web), net: cpu(p.net) }, s = (wall() - at) / 1000;
  const f = await play.exec(l, 'return window.__FEELframes.read()');
  const crossed = marks(l).filter(([t]) => t >= at && t < at + s * 1000);
  const evals = crossed.filter(([, w]) => w.startsWith('eval '));
  const per = (k, part) => round((c1[k][part] - c0[k][part]) / s, 3);
  return {
    frameMs: { p50: round(quantile(f.intervals, 0.5)), p95: round(quantile(f.intervals, 0.95)), p99: round(quantile(f.intervals, 0.99)) },
    framesPerSecond: round(f.intervals.length / s), drawJsMsPerFrame: round(f.js / Math.max(1, f.intervals.length), 3), drawJsP99Ms: round(quantile(f.each, 0.99)), feedJsMsPerSecond: round(f.feedJs / s, 1),
    ...(countPixels ? { canvasPixelsDrawnPerFrame: Math.round(f.pixels / Math.max(1, f.intervals.length)), canvasPixelsTouchedPerFrame: Math.round(f.touched / Math.max(1, f.intervals.length)), canvasCallsPerFrame: round(f.calls / Math.max(1, f.intervals.length)) } : {}),
    cpuPerSecond: { app: per('app', 'total'), web: per('web', 'total'), webMainThread: per('web', 'main'), network: per('net', 'total') },
    threads: Object.fromEntries(['app', 'web'].map((k) => [k, Object.fromEntries(Object.entries(c1[k].threads).map(([n, v]) => [n, round((v - (c0[k].threads[n] ?? 0)) / s, 3)]).filter(([, v]) => v >= 0.004).sort((x, y) => y[1] - x[1]))])),
    toPage: { messagesPerSecond: round(evals.length / s), bytesPerSecond: Math.round(evals.reduce((n, [, w]) => n + Number(w.slice(5)), 0) / s) },
    fromPageCallsPerSecond: round(crossed.filter(([, w]) => w.startsWith('answered')).length / s),
  };
}
async function screen() {
  const l = await rig.launch('screen', staged, fresh('jam'), { size: [2560, 1440], screenEvery: 2000 });
  await play.pageUp(l);
  await play.deviceUp(l);
  await until('five lanes playing', async () => (await play.lanes(l)).every((s) => s === 'play'));
  await play.live(l);
  await sleep(4000); // past the restore's own save
  const size = await play.exec(l, 'return [innerWidth, innerHeight, devicePixelRatio]');
  const looks = {};
  const names = ['stripes', 'dense', 'bars', 'plain', 'stage scope', 'stage orbit', 'stage strata', 'stage ember', 'stage horizon', 'stage fold', 'stage ferro', 'stage plume'];
  for (const [i, name] of names.entries()) {
    if (i > 0 && i < 4) await play.key(l, 'i');
    if (i === 4) { await play.key(l, 'i'); await play.key(l, 'b'); }
    if (i > 4) await play.key(l, 'v');
    await sleep(1200);
    const share = await calm(20000);
    looks[name] = await look(l, 4, true);
    note(`screen-${name}`, share);
    rig.picture(join(dir, `look-${name.replace(' ', '-')}.png`));
    say(name, JSON.stringify(looks[name]));
  }
  const weight = (n) => looks[n].cpuPerSecond.web + looks[n].cpuPerSecond.app;
  const heaviest = names.reduce((a, b) => (weight(b) > weight(a) ? b : a));
  const long = {};
  const go = async (name) => {
    // From the last stage look: `b` leaves the stage; the lanes are back on stripes.
    const at = names.indexOf(name);
    if (at < 4) { if (await play.exec(l, 'return !!document.querySelector(".stage-view, .sv")')) await play.key(l, 'b'); for (let i = 0; i < at; i++) await play.key(l, 'i'); }
    else { await play.key(l, 'b'); for (let i = 4; i <= at; i++) if (i > 4 || at === 4) await play.key(l, 'v'); }
    await sleep(1500);
    const share = await calm(30000);
    long[name] = await look(l, 20, false);
    note(`screen-long-${name}`, share);
    say('20 s', name, JSON.stringify(long[name]));
  };
  await go('stripes');
  if (heaviest !== 'stripes') await go(heaviest);
  await rig.close(l);
  result.screen = { window: size, heaviest, long, looks };
}

// ── The run ─────────────────────────────────────────────────────────────────────────────────────────────
let failed = false;
try {
  await setUp();
  say('profiles made');
  for (const [name, body] of [['open', open], ['import', importing], ['sound', soundChange], ['screen', screen]]) {
    if (!only.includes(name)) continue;
    try { await body(); } catch (error) { failed = true; result[name] = { error: String(error?.stack ?? error) }; say(name, 'failed:', error?.stack ?? error); }
    if (jsonFile) writeFileSync(jsonFile, JSON.stringify({ ...result, unfinished: true, machine: { each: machine } }, null, 1));
  }
} finally {
  await rig.down();
}
result.machine = { load1: stat(machine.map((m) => m.load1)), idlePct: stat(machine.map((m) => m.idlePct)), freeMiB: stat(machine.map((m) => m.freeMiB)), each: machine };
result.runFiles = dir;
const text = JSON.stringify(result, null, 1);
if (jsonFile) writeFileSync(jsonFile, text);
console.log(text);
const flat = (r) => {
  const rows = {};
  for (const [k, v] of Object.entries(r.open ?? {})) if (typeof v === 'object') for (const [n, s] of Object.entries(v)) rows[`open, ${k}: ${n}`] = s;
  if (r.import?.pickedToHeard) rows['import: picked to heard'] = r.import.pickedToHeard;
  for (const n of ['pickedToHeard', 'guitarSilent', 'loopsMovedMs']) if (r.sound?.[n]) rows[`sound: ${n}`] = r.sound[n];
  return rows;
};
const old = compareFile ? flat(JSON.parse(readFileSync(compareFile, 'utf8'))) : {};
for (const [name, s] of Object.entries(flat(result))) if (s) console.error(`${name.padEnd(48)} ${String(s.median).padStart(7)}  (${s.min} to ${s.max}, spread ${s.spreadPct} %, n ${s.n})${old[name] ? `  was ${old[name].median}` : ''}`);
process.exit(failed ? 1 : 0);
