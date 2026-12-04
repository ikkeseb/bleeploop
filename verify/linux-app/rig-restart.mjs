// From the repo root: node verify/linux-app/rig-restart.mjs APP CHAIN_FIXTURES [CONTROL]
// Build the fixtures with: sh verify/linux-plugins/build.sh CHAIN_FIXTURES --chain
// APP is a Tauri debug binary built with build.devUrl http://127.0.0.1:14937 (docs/VERIFY.md).
// The JACK chain's native rig record across sixteen launches of the app on one private ordinary profile
// (`com.bleeploop.app`, which the chain shares), on chain-instances.mjs's private PipeWire/JACK/Xvfb rig: a real
// legacy (ordinary Linux) profile upgraded in place, a legacy launch and a chain launch after it (each plays its
// own setup, and neither changes the other's), an ordinary restart with a reload and a rebuild at 44.1 kHz, a SIGKILL, a missing plugin and
// its return, a crash inside a plugin's load and the next start, a plugin that fails its load, and two
// source heads (LF Test Tone in slot A, a SYNTH on Organ in slot B) built, played and restored, the PC keys
// following each source by the app's rule (a slot chosen by hand only where the rule keeps them), and an OTT
// and a REVERB with their knobs turned, restored with their params and their sound. The
// fixtures: the CLAP gain twice (G at 1.5, G2 at 0.25: each from its own tone), the VST3 signed square Q
// (its place changes the level), ECHO, a disposable RING MOD, LF Test Tone (T), the SYNTH (S), OTT (O) and REVERB
// (R). The page (`rig-restart-page.mjs`) asks
// the runner for each step (`next`) and reports what it sees; the runner keeps the disk side (the
// record, the crash marker, the tones), the sound at the sink and the app's own exit status.
// Every check is recorded and the run goes on (the chain-instances.mjs convention). CONTROL is one
// negative control: the launches before its scenario run as usual, its scenario runs with the fault in
// the probe, and the run stops there; it must fail exactly the checks `CONTROLS` names for it, and nothing else. The profile goes at
// the end, once every process group it started is ended (SIGTERM, then SIGKILL) and confirmed gone; the raw
// captures (`capture-<n>-<rate>.f32`) stay in the folder it prints.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { copyFile, cp, mkdtemp, mkdir, readdir, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { createServer } from 'vite';
import { endGroups, killGroups, LIMITER_MAKEUP, rms, SAME_INSTRUMENT, similarity, spectrum, swings } from './chain-sources.mjs';

/** Each control: the launch it changes and the checks it must fail there (exactly those: any other failure, its
 * launch's exit and the teardown included, and it does not hold). */
const CONTROLS = {
  // The runner SIGKILLs the app where launch 1 exits, right after G2's last change: the app's own exit-time
  // save stands in removed (its quiet save is 2 s off), so G2's tone keeps the change before.
  '--kill-at-exit': { launch: 1, fails: ["L1 each CLAP unit's tone is its own", "L1 the exit saves G2's last change before its quiet save could"] },
  // The exit waits past G2's quiet save: the tone on disk is right, written by that save, not the exit's.
  '--late-exit': { launch: 1, fails: ["L1 the exit saves G2's last change before its quiet save could"] },
  // Launch 0 is skipped and nothing is seeded: the chain launch finds an empty profile, so no G and no ECHO ever
  // exist, and every launch 1 check built on them fails with the upgrade's own.
  '--no-legacy': { launch: 1, fails: ['L1 slot A is [G, ECHO] after the upgrade', 'L1 G reads GAIN 1.5 from its legacy tone',
    'L1 slot A shows the legacy level 0.8', 'L1 the active ECHO send migrates with its value; the untouched RING MOD send is absent',
    'L1 rig.dev.json holds the upgrade', 'L1 the upgrade is heard: G 1.5 at level 0.8', 'L1 the chain is built: [G, Q, ECHO, G2]',
    'L1 the built chain is heard', 'L1 the record after the exit: [G, Q, ECHO, G2], levels 1.2 and 0.7', "L1 each CLAP unit's tone is its own"] },
  // With no record nothing comes back: every check on the restored chain fails (the marker, the reload and the
  // rate changes' own record checks still pass).
  '--drop-record': { launch: 2, fails: ['L2 rig_open answers present', 'L2 the chain is back: ids, kinds, order',
    'L2 G reads 1.5 and G2 0.25, each from its own tone', 'L2 ECHO keeps its value and its bypass', 'L2 the faders read 1.2 and 0.7',
    'L2 the restored chain is heard at 48000 Hz', 'L2 the chain is heard at 44100 Hz', 'L2 the chain is heard at 48000 Hz again',
    'L2 the disposable RING MOD enters the record and leaves it'] },
  '--swap-tones': { launch: 2, fails: ['L2 G reads 1.5 and G2 0.25, each from its own tone', 'L2 the restored chain is heard at 48000 Hz',
    'L2 the chain is heard at 44100 Hz', 'L2 the chain is heard at 48000 Hz again'] },
  '--keep-file': { launch: 4, fails: ['L4 Q is held: the chain is [G, ECHO, G2]', 'L4 the chain without Q is heard'] },
  // The app aborts again inside the restore: its exit and every launch 7 check fail (most "not reached").
  // `fault`: it holds only on its own fault, the app's own SIGABRT (134) and a marker it wrote anew naming G; a
  // launch that never started (Xvfb, the app) fails the same checks and proves nothing.
  '--drop-marker': { launch: 7, fault: true, fails: ['L7 the app ends by exit (its own status 0)', 'L7 the app lives through the restore',
    'L7 G is forgotten: the chain is [Q, ECHO]', 'L7 the first page shows the notice naming LF Test Gain once',
    'L7 a reload after rig_seen shows none', 'L7 the crash marker is gone', 'L7 the record and the tones lose G', 'L7 [Q, ECHO] is heard'] },
  // G loads, so the chain is [Q, ECHO, G], not [Q, ECHO].
  '--no-fault': { launch: 9, fails: ["L9 G's plate shows its failed load", 'L9 Q and ECHO are restored', 'L9 the record and the tones lose G'] },
  // The record deleted before launch 11: the sources' chains, the tone's GAIN, the SYNTH's pick and level.
  // `reached`: it holds only once launch 11 took that snapshot and measured each named check (none "not reached").
  '--drop-sources-record': { launch: 11, reached: 'sources-restart', fails: ['L11 both chains are back under their ids', "L11 T reads GAIN 1.5 from its own tone",
    "L11 S keeps its pick (Organ) and its level", "L11 the first key, no slot chosen, gives T's exact level: the keys stay with slot A's source, restored first",
    "L11 slot B's key plays S as before the restart"] },
  // Launch 13's O and R stripped of their params in the record (each then starts at its defaults): the params and
  // the sound. `reached` as above.
  '--drop-fx-params': { launch: 13, reached: 'fx-restart', fails: ['L13 O and R keep their params: R at level 1, O at depth 1, both on',
    'L13 the pulse through them sounds as before the restart'] },
};
const [app, fixtures, control] = process.argv.slice(2);
assert(app && existsSync(app) && fixtures, 'Arguments: APP (a debug binary built for http://127.0.0.1:14937) CHAIN_FIXTURES [CONTROL]');
assert(control === undefined || CONTROLS[control], `Unknown control ${control}; one of ${Object.keys(CONTROLS).join(', ')}`);
const LAST = control ? CONTROLS[control].launch : 13;
const MASTER = 0.5, PULSE = 0.1, G_GAIN = 1.5, G2_GAIN = 0.25, LEGACY_LEVEL = 0.8, LEVELS = [1.2, 0.7];
/** G2's GAIN for a moment in launch 1, saved by its quiet save before G2_GAIN comes back right before the exit. */
const G2_BEFORE = 0.5;
/** A plugin's tone is saved this long after its last change (`host/tone.rs` `SAVE_QUIET`, `lf_rig::SAVE_QUIET`). */
const SAVE_QUIET_MS = 2000;
/** LF Test Tone's GAIN in launch 10, set through its drawer (its default is 0.5). */
const T_GAIN = 1.5;
/** The SYNTH's pick (Organ, an index in `SYNTHS`) and its level for it. */
const S_PICK = 4, S_LEVEL = 0.5;
/** Launch 12's REVERB level and OTT depth, each its face knob's End (the defaults are 0.5). */
const FX_SET = { reverbLevel: 1, ottDepth: 1 };
/** A REVERB tail rings out within its IR's 2.62 s; a capture after this wait hears no earlier pulse's tail. */
const RING_OUT = 3000;
const dir = await mkdtemp(join(tmpdir(), 'bleeploop-rig-restart-'));
console.log('Probe files:', dir, control ? `(negative control ${control})` : '');
const signal = join(dir, 'chain-signal');
execFileSync('cc', ['-std=gnu11', '-O2', '-Wall', '-Wextra', '-Werror', 'verify/linux-app/chain-signal.c', '-o', signal, '-ljack']);
const runtime = join(dir, 'runtime');
const home = join(dir, 'home');
await mkdir(runtime, { mode: 0o700 });
await mkdir(home);
const env = { ...process.env, HOME: home, XDG_CONFIG_HOME: join(home, 'config'), XDG_CACHE_HOME: join(home, 'cache'),
  XDG_DATA_HOME: join(home, 'data'), XDG_STATE_HOME: join(home, 'state'), XDG_RUNTIME_DIR: runtime,
  PIPEWIRE_RUNTIME_DIR: runtime, PIPEWIRE_REMOTE: 'pipewire-0', PIPEWIRE_CONFIG_DIR: '/usr/share/pipewire', DISABLE_RTKIT: '1',
  BLEEPLOOP_CHAIN_PROBE_RUNTIME: runtime, GDK_BACKEND: 'x11', LP_NUM_THREADS: '1',
  LIBGL_ALWAYS_SOFTWARE: '1', WEBKIT_DISABLE_DMABUF_RENDERER: '1', NO_AT_BRIDGE: '1' };
for (const key of ['WAYLAND_DISPLAY', 'DISPLAY', 'XAUTHORITY', 'DBUS_SESSION_BUS_ADDRESS', 'PIPEWIRE_PROPS', 'PIPEWIRE_CONFIG_NAME',
  'PIPEWIRE_QUANTUM', 'PIPEWIRE_RATE', 'PIPEWIRE_LATENCY', 'JACK_DEFAULT_SERVER', 'CLAP_PATH', 'VST3_PATH',
  'BLEEPLOOP_TEST_CHAIN', 'BLEEPLOOP_TEST_GAIN_FAULT']) delete env[key];
// The scanner always includes the system roots: refuse a populated one, as chain-probe.mjs does.
for (const root of ['/usr/lib/clap', '/usr/local/lib/clap', '/usr/lib/vst3', '/usr/local/lib/vst3']) {
  const entries = await readdir(root).catch((error) => (error.code === 'ENOENT' ? [] : Promise.reject(error)));
  assert.equal(entries.length, 0, `The private probe requires an empty system plugin root: ${root}`);
}
const qBundle = join(home, '.vst3/LfTestSquare.vst3');
const qAway = join(dir, 'LfTestSquare.vst3.away');
await mkdir(join(home, '.clap'));
await copyFile(join(fixtures, 'clap/LfTestGain.clap'), join(home, '.clap/LfTestGain.clap'));
await copyFile(join(fixtures, 'clap/LfTestTone.clap'), join(home, '.clap/LfTestTone.clap'));
await mkdir(join(home, '.vst3'));
await cp(join(fixtures, 'vst3/LfTestSquare.vst3'), qBundle, { recursive: true });
// The chain shares the ordinary profile (`src-tauri/src/lib.rs`); the folder it kept until then must never appear.
const profile = join(home, 'data/com.bleeploop.app');
const chainTestDir = join(home, 'data/com.bleeploop.app.chain-test');
const recordFile = join(profile, 'rig.dev.json');
const markerFile = join(profile, 'rig-inflight.dev.json');
const tonesDir = join(profile, 'tones');

const children = [];
function start(cmd, args, extra = {}) {
  const child = spawn(cmd, args, { env: { ...env, ...extra }, detached: true, stdio: ['ignore', 'inherit', 'inherit'] });
  children.push(child);
  return child;
}
process.on('exit', () => killGroups(children));
process.on('SIGTERM', () => process.exit(143));
process.on('SIGINT', () => process.exit(130));

const checks = [];
function record(name, ok, detail) {
  checks.push({ name, ok: !!ok, detail });
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail ? ` (${detail})` : ''}`);
}
const json = (v) => JSON.stringify(v);

// ── the disk side ───────────────────────────────────────────────────────────────────────────────────
const readJson = (file) => {
  try {
    return JSON.parse(readFileSync(file, 'utf8'));
  } catch (error) {
    return error.code === 'ENOENT' ? null : { unreadable: String(error.message) };
  }
};
const readRecord = () => readJson(recordFile);
/** Slot A of the record as [id, kind] pairs, and both volumes. */
const recordA = (r = readRecord()) => r?.slots?.[0]?.units?.map((u) => [u.id, u.kind]) ?? null;
const recordB = (r = readRecord()) => r?.slots?.[1]?.units?.map((u) => [u.id, u.kind]) ?? null;
const recordVolumes = (r = readRecord()) => r?.slots?.map((s) => s.volume) ?? null;
/** The record keeps a level as the engine holds it, an f32. */
const sameLevels = (got, want) => got?.length === want.length && got.every((v, i) => v === Math.fround(want[i]) || v === want[i]);
const tones = async () => (await readdir(tonesDir).catch(() => [])).sort();
async function until(what, get, timeout = 15000) {
  const end = Date.now() + timeout;
  for (;;) {
    const value = await get();
    if (value) return value;
    if (Date.now() > end) return null;
    await sleep(50);
  }
}

// A tone file (`src-tauri/src/host/tone.rs`, `encode`): "BLTN", u16 version, four u32-prefixed fields
// (format, path, id, name), the u32-prefixed state, an FNV-1a 64 of all before it. The CLAP fixture's
// state is GAIN as one little-endian f64; LF Test Tone's (`id` dev.bleeploop.test-tone) is the same.
function toneGain(bytes, plugin = 'dev.bleeploop.test-gain') {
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
  assert.deepEqual([format, id, state.length], ['clap', plugin, 8]);
  return state.readDoubleLE(0);
}
/** A unit's tone file: `unit-<id>.tone`, else its pin `unit-<id>.pin` (the tone it started from, `tone.rs`). */
const unitTone = (id) => [join(tonesDir, `unit-${id}.tone`), join(tonesDir, `unit-${id}.pin`)].find((f) => existsSync(f)) ?? null;
async function toneOf(file, plugin) {
  if (file === null) return 'none';
  try {
    return toneGain(await readFile(file), plugin);
  } catch (error) {
    return error.code === 'ENOENT' ? 'none' : String(error.message);
  }
}

// ── the sound at the sink ───────────────────────────────────────────────────────────────────────────
// The 0.1 pulse through the chain, the slot level and master 0.5; the limiter may round only its edges.
function level(pcm, name, rate, expected) {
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
  record(name, ok, `want ${expected.toFixed(5)}: ${found.join(', ')}`);
}
let captures = 0;
async function hear(name, rate, expected) {
  const pcm = execFileSync('pw-jack', [signal, String(rate)], { env, timeout: 8000, maxBuffer: 2e6, stdio: ['ignore', 'pipe', 'inherit'] });
  await writeFile(join(dir, `capture-${++captures}-${rate}.f32`), pcm);
  level(pcm, name, rate, expected);
}
function channels(pcm, rate) {
  assert.equal(pcm.length, rate * 2 * 4, 'one second of stereo float32');
  return [0, 1].map((ch) => Float32Array.from({ length: rate }, (_, i) => pcm.readFloatLE((2 * i + ch) * 4)));
}
async function capture(rate) {
  const pcm = execFileSync('pw-jack', [signal, String(rate)], { env, timeout: 8000, maxBuffer: 2e6, stdio: ['ignore', 'pipe', 'inherit'] });
  await writeFile(join(dir, `capture-${++captures}-${rate}.f32`), pcm);
  return channels(pcm, rate);
}
/** A held source's DC level on both channels, from the capture's second JACK cycle on (its first can be
 * empty while the helper's links come up), each sample within 3 %: the input pulse and a SYNTH note must not
 * show. */
async function hearDc(name, expected, rate = 48000) {
  const s = await capture(rate);
  const e = s.map((c) => c.subarray(1024).reduce((m, v) => Math.max(m, Math.abs(v - expected)), 0));
  record(name, e.every((v) => v <= expected * 0.03), `want ${expected.toFixed(6)}: ${s.map((c, ch) => `ch ${ch + 1} mean ${(c.reduce((a, v) => a + v, 0) / c.length).toFixed(6)} max error ${e[ch].toFixed(6)}`).join(', ')}`);
}
/** A held SYNTH note: sounding and a note, not T's DC under it or alone (`swings`: slot A's T on the keys
 * reads as DC), and (with `before`) at that capture's RMS and timbre; returns this one. */
async function hearNote(name, before, rate = 48000) {
  const s = await capture(rate);
  const now = { rms: s.map(rms), spectrum: s.map((c) => spectrum(c, rate)) };
  const note = s.map(swings);
  const ratio = before ? now.rms.map((v, ch) => v / before.rms[ch]) : null;
  const sim = before ? now.spectrum.map((c, ch) => similarity(c, before.spectrum[ch])) : null;
  const ok = now.rms.every((v) => v > 1e-3) && note.every((x) => x.ok) &&
    (!before || (ratio.every((v) => Math.abs(v - 1) <= 0.05) && sim.every((v) => v >= SAME_INSTRUMENT)));
  record(name, ok, `${note.map((x, ch) => `ch ${ch + 1} ${x.detail}`).join(', ')}${before ? `; ratio to launch 10 ${ratio.map((v) => v.toFixed(4)).join(', ')} (want 1 ± 5 %), spectral similarity ${sim.map((v) => v.toFixed(4)).join(', ')}` : ''}`);
  return now;
}
/**
 * The pulse through slot A [G3, O, R]: per channel its onset, the plateau's mean from 5 to 19 ms into it (the
 * OTT's gain on G3's 0.05, before R's 20 ms pre-delay brings its wet) and the RMS of the tail from 60 ms on (R's
 * wet on what O made of the pulse: it scales with R's level and O's gain). Not from the pulse's 40 ms end: O's
 * crossovers delay its lows, so its own dry output runs about 8 ms past it (measured: a tail from 41 ms read
 * ×1.71/×1.77 for R's level ×2 on O's ×1.18; from 50, 60, 80 or 150 ms, ×2.37 on both channels).
 */
async function hearFx(rate = 48000) {
  const s = await capture(rate);
  return s.map((c) => {
    const onset = c.findIndex((v) => v > 0.01);
    if (!(onset > rate / 5 && onset < rate / 2)) return { onset, plateau: NaN, tail: NaN };
    const mid = c.subarray(onset + Math.round(rate * 0.005), onset + Math.round(rate * 0.019));
    return { onset, plateau: mid.reduce((a, v) => a + v, 0) / mid.length, tail: rms(c.subarray(onset + Math.round(rate * 0.06))) };
  });
}
const fxText = (f) => f.map((x, ch) => `ch ${ch + 1} onset ${x.onset}, plateau ${x.plateau.toFixed(5)}, tail RMS ${x.tail.toExponential(3)}`).join('; ');
// The levels, from the chain as built (never from what the page reports): G and G2 scale, Q squares
// (8 × |x| × x × 0.5), ECHO at level 0 adds no repeat.
const square = (x) => 8 * Math.abs(x) * x * 0.5;
const HEARD = {
  upgrade: PULSE * G_GAIN * LEGACY_LEVEL * MASTER,
  built: square(PULSE * G_GAIN) * G2_GAIN * LEVELS[0] * MASTER,
  noQ: PULSE * G_GAIN * G2_GAIN * LEVELS[0] * MASTER,
  qEcho: square(PULSE) * LEVELS[0] * MASTER,
};
/** T at T_GAIN through G3 (a fresh G, GAIN 0.5) at slot A's level; a source plays through the master
 * limiter's makeup (`chain-sources.mjs`). */
const TONE_LEVEL = 0.1 * T_GAIN * 0.5 * LEVELS[0] * MASTER * LIMITER_MAKEUP;
assert.equal(new Set(Object.values(HEARD)).size, 4, 'each chain is told apart by its level');
assert.notEqual(square(PULSE * G2_GAIN) * G_GAIN, square(PULSE * G_GAIN) * G2_GAIN, 'swapped tones must be heard');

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

// ── one launch ──────────────────────────────────────────────────────────────────────────────────────
const route = '/__rig_restart/' + randomUUID();
/** What the page's head script seeds: `seed`, the probe's own ECHO send (on, level 0), once per profile. */
const inject = { chain: true, seed: false };
let current = null;
let displays = 0;
/** The keys the probe itself writes on every page (its marker, the head script's settings): every other `lf.*` key
 * is the profile's own setup, which a chain launch must leave as it found it (unit-contract §6). The seeded ECHO
 * send (`SEED`) is the profile's setup from then on, compared by value: the upgrade reads it and must keep it. */
const PROBE_KEYS = new Set(['lf.guitarFirst', 'lf.clickVolume', 'lf.masterVolume', 'lf.audioDevices']);
const SEED = { 'lf.inputSend.echo': '1', 'lf.inputSend.echoLevel': '0' };
const setupKeys = (storage) => storage ? Object.fromEntries(Object.entries(storage).filter(([k]) => !k.startsWith('lf.probe.') && !PROBE_KEYS.has(k)).sort(([a], [b]) => a.localeCompare(b))) : null;

/**
 * Launch the app once and walk `steps`: each is a page action (`do`), optionally with `after(result)`,
 * the runner's side once the page reported it. `expect`: how the app ends (`exit`: its own graceful
 * exit, status 0; `kill`: the runner's SIGKILL, 137; `abort`: SIGABRT inside a plugin load, 134).
 * `declared`: the launch's checks, each recorded as failed if the launch never reached it.
 */
async function launch(n, { steps, expect = 'exit', declared = [], extra = {} }) {
  // `n`: a launch number, or the toggle pair's own names (`T1`, `T2`); the check names start with its tag.
  const tag = typeof n === 'number' ? `L${n}` : n;
  console.log(`\n── Launch ${tag} ${extra.BLEEPLOOP_TEST_CHAIN === '0' ? '(legacy, BLEEPLOOP_TEST_CHAIN=0)' : '(chain)'}${extra.BLEEPLOOP_TEST_GAIN_FAULT ? ` fault ${extra.BLEEPLOOP_TEST_GAIN_FAULT}` : ''}`);
  const before = checks.length;
  const files = { display: join(dir, `display-${n}`), pid: join(dir, `pid-${n}`), status: join(dir, `status-${n}`) };
  const exited = Promise.withResolvers();
  // `storage`: every `lf.*` key as the launch's first page found it, before the head script seeded or set anything.
  const run = (current = { n, steps, index: 0, pending: null, failed: null, ended: false, storage: null });
  inject.chain = extra.BLEEPLOOP_TEST_CHAIN !== '0';
  // The shell records the display, then runs the app (pw-jack execs it: the PID it prints is the app's
  // own) and records the app's own exit status, so an abort in the app is told apart from the wrapper's.
  const child = start('dbus-run-session', ['--', 'xvfb-run', '-a', '-n', String(150 + displays++), '-s', '-screen 0 1600x1000x24 -nolisten tcp',
    'sh', '-c', 'printf "%s\\n%s\\n" "$DISPLAY" "$XAUTHORITY" > "$0"; ulimit -c 0; pw-jack "$1" & echo $! > "$2"; wait $!; echo $? > "$3"',
    files.display, resolve(app), files.pid, files.status], extra);
  child.on('exit', (code, sig) => exited.resolve(code ?? sig));
  const timer = setTimeout(() => run.failed ??= 'no end within 150 seconds', 150000);
  const wrapper = await Promise.race([exited.promise, until('the end', () => run.failed || run.ended, 160000).then(() => null)]);
  run.ended = true;
  clearTimeout(timer);
  if (wrapper === null) {
    // The launch's own group: SIGTERM, SIGKILL after 3 s, confirmed gone (then its exit has come); it stays
    // tracked until then.
    if (!(await endGroups(children, [child])).length) await exited.promise;
  }
  const status = existsSync(files.status) ? Number(readFileSync(files.status, 'utf8').trim()) : null;
  const want = { exit: 0, kill: 137, abort: 134 }[expect];
  const reached = run.index >= steps.length;
  record(`${tag} the app ends by ${expect} (its own status ${want})`, status === want && (expect !== 'exit' || reached) && !run.failed,
    `app status ${status ?? 'not recorded: the wrapper failed'}, wrapper ${wrapper}, steps ${Math.min(run.index, steps.length)}/${steps.length}${run.failed ? `, ${run.failed}` : ''}`);
  const done = new Set(checks.slice(before).map((c) => c.name));
  for (const name of declared) if (!done.has(name)) record(name, false, 'not reached');
  current = null;
  return status;
}

/** The page's `next`: the result of the step it just did, then the step after. */
async function next(data) {
  const run = current;
  if (!run) throw new Error('no launch runs');
  if (data.page === 'new') {
    run.storage ??= data.storage ?? null;
    const step = run.pending;
    if (step && step.do !== 'reload') throw new Error(`a new page during ${step.do}`);
    if (step) {
      run.pending = null;
      await step.after?.(data.result);
    }
  } else {
    const step = run.pending;
    if (!step) throw new Error('a result for no step');
    run.pending = null;
    await step.after?.(data.result);
  }
  const step = run.steps[run.index++];
  if (!step) return { do: 'idle' };
  run.pending = step;
  const action = { ...step };
  delete action.after;
  // The page knows units by the ids the runner names.
  if (action.who) action.id = ids[action.who];
  return action;
}

// ── the steps ───────────────────────────────────────────────────────────────────────────────────────
const ids = {};
let snaps = {};
/** A control with `fault`: whether its own fault was seen (set where its launch ends). */
let faultSeen = false;
const units = (snap) => snap?.units?.map((u) => [u.id, u.kind]) ?? [];
const seatedAll = (snap) => snap?.units?.every((u) => u.state === 'seated');
const gainOf = (snap, id) => snap?.units?.find((u) => u.id === id)?.gain;
const toastsWith = (snap, text) => (snap?.toasts ?? []).filter((t) => `${t.message} ${t.detail ?? ''}`.includes(text));
const NOTICE = 'Could not restore the plugins';
/** The rig commands the page sent, counted as they leave (a call that never answers counts too). */
const rigCalls = (snap, cmd) => snap?.calls?.filter((c) => c === cmd).length ?? NaN;
const rigAnswer = (snap, cmd) => snap?.answers?.filter((a) => a.cmd === cmd).map((a) => a.ok ? a.body?.status : `error ${json(a.body)}`);
const settle = (count, extra) => ({ do: 'settle', count, ...extra });
/** The page's snapshot, then `check(snap)`. */
const snap = (key, check) => ({ do: 'snap', after: async (s) => {
  snaps[key] = s;
  console.log(`snapshot ${key}: ${json(s.units.map((u) => [u.id, u.kind, u.state, u.bypass, u.gain ?? u.params]))} levels ${json(s.levels)}`);
  await check?.(s);
} });
const sound = (name, expected, rate = 48000) => ({ do: 'hold', after: () => hear(name, rate, expected) });
const markerGone = (name) => ({ do: 'hold', after: async () => {
  const gone = await until('the marker gone', () => !existsSync(markerFile), 15000);
  record(name, gone, gone ? 'no rig-inflight.dev.json' : `still ${json(readJson(markerFile))}`);
} });
const rate = (r, count, name) => [
  { do: 'close' },
  { do: 'hold', after: () => setRate(r) },
  { do: 'open', rate: r, count },
  snap(`rate-${r}`, async (s) => {
    const r1 = readRecord();
    record(name, json(units(s)) === json(units(snaps.restart)) && seatedAll(s) && json(r1) === json(snaps.restartRecord),
      `chain ${json(units(s))}, record ${json(recordA(r1))} ${json(recordVolumes(r1))}`);
  }),
];
const exit = { do: 'exit' };
/** SIGKILL to launch `n`'s app: its own PID (the wrapper's child is pw-jack, which execs it), never the
 * dbus-run-session wrapper. */
function killApp(n) {
  const pid = Number(readFileSync(join(dir, `pid-${n}`), 'utf8'));
  const exe = execFileSync('readlink', [`/proc/${pid}/exe`], { encoding: 'utf8' }).trim();
  assert.equal(exe, resolve(app), 'the PID is the app');
  console.log(`SIGKILL to the app, PID ${pid}`);
  process.kill(pid, 'SIGKILL');
}

async function main() {
  const graph = start('pipewire', []);
  for (let i = 0; !existsSync(join(runtime, 'pipewire-0')); i++) {
    assert(i < 200 && graph.exitCode === null, 'Private PipeWire socket missing');
    await sleep(25);
  }
  for (const [node, media] of [['fixture_out', 'Audio/Sink'], ['fixture_src', 'Audio/Source/Virtual']]) {
    const props = `{ factory.name=support.null-audio-sink node.name=${node} node.description=${node} media.class=${media} object.linger=true audio.position=[ FL FR ] adapter.auto-port-config={ mode=dsp monitor=true position=preserve } }`;
    execFileSync('pw-cli', ['create-node', 'adapter', props], { env, timeout: 5000 });
  }
  const chain = { BLEEPLOOP_TEST_CHAIN: '1' };
  const legacy = { BLEEPLOOP_TEST_CHAIN: '0' };

  /** The profile's setup keys as launch 0's own snapshot holds them, with the seed L1's first page adds. */
  let keysL0 = null;

  // 0. A real legacy profile: the same binary with the chain switched off (`legacy`), G in slot A through its picker. The chain
  // launches after it run on this profile as it is: nothing is copied or injected but the probe's own ECHO send.
  if (control === '--no-legacy') console.log('Negative control: no launch 0 and no seed; the chain starts on an empty profile');
  else {
    let legacyKeys = null;
    await launch(0, { extra: legacy, steps: [
      { do: 'legacy', gain: G_GAIN, level: LEGACY_LEVEL, after: (r) => { legacyKeys = r.storage; } },
      exit,
    ] });
    const recall = (() => { try { return JSON.parse(legacyKeys?.['lf.rigRecall']); } catch { return null; } })();
    record('L0 lf.rigRecall names G in slot A', recall?.[0]?.format === 'clap' && recall[0].id === 'dev.bleeploop.test-gain' && recall[1] === null, json(recall));
    const legacyTones = await tones();
    const slot0 = legacyTones.find((f) => /^slot0-[0-9a-f]{16}\.tone$/.test(f));
    const slot0Gain = slot0 ? await toneOf(join(tonesDir, slot0)) : 'none';
    record('L0 slot0-*.tone holds GAIN 1.5', slot0Gain === G_GAIN, `${legacyTones.join(', ') || 'no tones'}: ${slot0Gain}`);
    inject.seed = true;
    keysL0 = setupKeys({ ...legacyKeys, ...SEED });
    console.log(`launch 0's setup keys with the seed: ${json(keysL0)}`);
  }

  // 1. The legacy upgrade, then the chain built on it.
  const L1 = ['L1 rig_open answers absent, the import present', 'L1 slot A is [G, ECHO] after the upgrade', 'L1 G reads GAIN 1.5 from its legacy tone',
    'L1 slot A shows the legacy level 0.8', 'L1 the active ECHO send migrates with its value; the untouched RING MOD send is absent',
    'L1 rig.dev.json holds the upgrade', 'L1 the upgrade is heard: G 1.5 at level 0.8', 'L1 the chain is built: [G, Q, ECHO, G2]',
    'L1 the built chain is heard', 'L1 the record after the exit: [G, Q, ECHO, G2], levels 1.2 and 0.7', "L1 each CLAP unit's tone is its own",
    "L1 G2's change goes to its tone once it goes quiet", "L1 the exit saves G2's last change before its quiet save could"];
  // The exit-time tone save: G2 is changed, its quiet save writes it, then G2 changes back and the app
  // exits at once, so only the exit's own save can put G2_GAIN on disk within SAVE_QUIET_MS of that change.
  if (control === '--kill-at-exit') console.log('Negative control: SIGKILL where launch 1 exits');
  if (control === '--late-exit') console.log(`Negative control: launch 1 exits ${SAVE_QUIET_MS + 1000} ms after G2's last change`);
  let lastChange = null;
  await launch(1, { extra: chain, expect: control === '--kill-at-exit' ? 'kill' : 'exit', declared: [...L1.slice(0, 9), L1[11]], steps: [
    settle(2), snap('upgrade', (s) => {
      record(L1[0], json(rigAnswer(s, 'rig_open')) === json(['absent']) && json(rigAnswer(s, 'rig_import')) === json(['present']),
        `open ${json(rigAnswer(s, 'rig_open'))}, import ${json(rigAnswer(s, 'rig_import'))}`);
      const [g, e] = s.units;
      Object.assign(ids, { G: g?.id, E: e?.id });
      const shape = s.units.map((u) => [u.kind, u.plugin?.format ?? null, u.plugin?.path?.split('/').pop() ?? null, u.state]);
      record(L1[1], json(shape) === json([['plugin', 'clap', 'LfTestGain.clap', 'seated'], ['echo', null, null, 'seated']]), json(shape));
      record(L1[2], g?.gain === G_GAIN, `G GAIN ${g?.gain}`);
      record(L1[3], s.levels[0] === LEGACY_LEVEL, `levels ${json(s.levels)}`);
      record(L1[4], e?.kind === 'echo' && e.bypass === false && e.params?.echoLevel === 0 && !s.units.some((u) => u.kind === 'ring'),
        `ECHO ${json(e)}`);
      const r = readRecord();
      const ra = r?.slots?.[0];
      record(L1[5], json(recordA(r)) === json([[ids.G, 'plugin'], [ids.E, 'echo']]) && ra?.volume === LEGACY_LEVEL &&
        ra.units[1]?.params?.echoLevel === 0 && !r.slots.some((s) => s.units.some((u) => u.kind === 'ring') || s.pending?.length),
        json(r));
    }),
    { do: 'live' },
    sound(L1[6], HEARD.upgrade),
    { do: 'scan' },
    { do: 'add', name: 'LF Test Square (VST3)', after: (r) => { ids.Q = r.id; } },
    { do: 'add', name: 'LF Test Gain (CLAP)', after: (r) => { ids.G2 = r.id; } },
    { do: 'param', who: 'G2', value: G2_GAIN },
    { do: 'move', who: 'Q', to: 1 },
    { do: 'level', slot: 0, value: LEVELS[0] },
    { do: 'level', slot: 1, value: LEVELS[1] },
    settle(4), snap('built', (s) => {
      record(L1[7], json(units(s)) === json([[ids.G, 'plugin'], [ids.Q, 'plugin'], [ids.E, 'echo'], [ids.G2, 'plugin']]) && seatedAll(s) &&
        gainOf(s, ids.G) === G_GAIN && gainOf(s, ids.G2) === G2_GAIN && json(s.levels) === json(LEVELS), `ids ${json(ids)}`);
    }),
    sound(L1[8], HEARD.built),
    { do: 'param', who: 'G2', value: G2_BEFORE },
    { do: 'hold', after: async () => {
      const saved = await until("G2's changed tone on disk", async () => (await toneOf(unitTone(ids.G2))) === G2_BEFORE);
      record(L1[11], saved, `${unitTone(ids.G2) ?? 'no tone or pin'}: ${await toneOf(unitTone(ids.G2))}`);
      lastChange = Date.now();
    } },
    { do: 'param', who: 'G2', value: G2_GAIN },
    ...(control === '--late-exit' ? [{ do: 'hold', after: () => sleep(SAVE_QUIET_MS + 1000) }] : []),
    control === '--kill-at-exit' ? { do: 'hold', after: () => killApp(1) } : exit,
  ] });
  {
    const r = readRecord();
    record(L1[9], json(recordA(r)) === json([[ids.G, 'plugin'], [ids.Q, 'plugin'], [ids.E, 'echo'], [ids.G2, 'plugin']]) &&
      sameLevels(recordVolumes(r), LEVELS), `${json(recordA(r))} ${json(recordVolumes(r))}`);
    const [g, g2] = [await toneOf(unitTone(ids.G)), await toneOf(unitTone(ids.G2))];
    record(L1[10], g === G_GAIN && g2 === G2_GAIN && unitTone(ids.Q) !== null,
      `G ${g}, G2 ${g2}, tones ${(await tones()).join(', ')}`);
    // The change is noted on the owner's turn after `lastChange`, so its quiet save cannot land sooner.
    const after = unitTone(ids.G2) && lastChange !== null ? Math.round(statSync(unitTone(ids.G2)).mtimeMs - lastChange) : null;
    record(L1[12], g2 === G2_GAIN && after !== null && after < SAVE_QUIET_MS,
      `G2 ${g2}, written ${after ?? '?'} ms after its last change (its quiet save waits ${SAVE_QUIET_MS})`);
    const data = await readdir(join(home, 'data')).catch(() => []);
    record('L1 the chain launch writes in com.bleeploop.app; no .chain-test folder exists', existsSync(recordFile) && !existsSync(chainTestDir),
      `rig.dev.json in com.bleeploop.app ${existsSync(recordFile)}; data folders ${json(data)}`);
  }
  if (LAST === 1) return;

  // T1 and T2: the toggle pair, before launch 4's removals retire anything into a slot file. The legacy launch (the
  // chain switched off) plays its own setup: G from `lf.rigRecall` at GAIN 1.5 (its slot file) and level 0.8, heard, and
  // leaves the record and the unit files alone. The chain launch after it finds the record `present` and restores
  // launch 1's chain as it was; neither carries the other's edits (unit-contract §6), and the chain changes no key.
  const sameKeys = (name, now, want) => record(name, now !== null && json(now) === json(want),
    json(now) === json(want) ? `${Object.keys(want ?? {}).length} keys` : `now ${json(now)}, want ${json(want)}`);
  const diskSide = async () => {
    const files = { 'rig.dev.json': await readFile(recordFile).catch(() => null) };
    for (const f of (await tones()).filter((f) => f.startsWith('unit-'))) files[f] = await readFile(join(tonesDir, f));
    return files;
  };
  const sameBytes = (a, b) => json(Object.keys(a)) === json(Object.keys(b)) && Object.keys(a).every((k) => a[k] && b[k]?.equals(a[k]));
  const T1 = ['T1 G is back in slot A from lf.rigRecall at GAIN 1.5 and level 0.8', 'T1 the legacy setup is heard: G 1.5 at level 0.8'];
  const diskBefore = await diskSide();
  /** The profile's setup keys as the legacy launch left them: its own snapshot at its last step. */
  let keysT1 = null;
  await launch('T1', { extra: legacy, declared: ['L1 every legacy lf.* key is as launch 0 left it', ...T1], steps: [
    { do: 'legacyCheck', level: LEGACY_LEVEL, after: (r) => {
      sameKeys('L1 every legacy lf.* key is as launch 0 left it', setupKeys(current.storage), keysL0);
      record(T1[0], r.plugin?.format === 'clap' && r.plugin.id === 'dev.bleeploop.test-gain' && r.tone === 'restored' && r.gain === G_GAIN &&
        r.level === LEGACY_LEVEL, json(r));
    } },
    { do: 'live' },
    sound(T1[1], HEARD.upgrade),
    { do: 'storage', after: (r) => { keysT1 = setupKeys(r.storage); } },
    exit,
  ] });
  const diskAfter = await diskSide();
  record('T1 rig.dev.json and every unit-* file are byte-identical after it', sameBytes(diskBefore, diskAfter),
    `before ${Object.keys(diskBefore).join(', ')}; after ${Object.keys(diskAfter).join(', ')}`);
  const T2 = ['T2 rig_open answers present, no import', "T2 the chain is launch 1's: [G, Q, ECHO, G2], G 1.5 and G2 0.25, faders 1.2 and 0.7"];
  await launch('T2', { extra: chain, declared: T2, steps: [
    settle(4), snap('toggle', (s) => {
      record(T2[0], json(rigAnswer(s, 'rig_open')) === json(['present']) && rigCalls(s, 'rig_import') === 0,
        `open ${json(rigAnswer(s, 'rig_open'))}, import calls ${rigCalls(s, 'rig_import')}, answers ${json(rigAnswer(s, 'rig_import'))}`);
      record(T2[1], json(units(s)) === json([[ids.G, 'plugin'], [ids.Q, 'plugin'], [ids.E, 'echo'], [ids.G2, 'plugin']]) && seatedAll(s) &&
        gainOf(s, ids.G) === G_GAIN && gainOf(s, ids.G2) === G2_GAIN && json(s.levels) === json(LEVELS),
        `${json(units(s))}, G ${gainOf(s, ids.G)}, G2 ${gainOf(s, ids.G2)}, levels ${json(s.levels)}`);
    }),
    exit,
  ] });

  // 2. The ordinary restart, a reload, 48 → 44.1 → 48 kHz, a disposable RING MOD, then SIGKILL.
  if (control === '--drop-record') {
    console.log('Negative control: rig.dev.json deleted before launch 2');
    await rm(recordFile);
  } else if (control === '--swap-tones') {
    console.log("Negative control: G's and G2's unit tones swapped before launch 2");
    const [a, b] = [unitTone(ids.G), unitTone(ids.G2)];
    const [bytesA, bytesB] = [await readFile(a), await readFile(b)];
    await rm(a);
    await rm(b);
    await writeFile(join(tonesDir, `unit-${ids.G}.tone`), bytesB);
    await writeFile(join(tonesDir, `unit-${ids.G2}.tone`), bytesA);
  }
  const L2 = ['L2 rig_open answers present', 'L2 the chain is back: ids, kinds, order', 'L2 G reads 1.5 and G2 0.25, each from its own tone',
    'L2 ECHO keeps its value and its bypass', 'L2 the faders read 1.2 and 0.7', 'L2 the restored chain is heard at 48000 Hz',
    'L2 the crash marker is gone after the settle', 'L2 a reload adds nothing', 'L2 at 44100 Hz the chain and the record are kept',
    'L2 the chain is heard at 44100 Hz', 'L2 back at 48000 Hz the chain and the record are kept', 'L2 the chain is heard at 48000 Hz again',
    'L2 the disposable RING MOD enters the record and leaves it'];
  const chain4 = () => [[ids.G, 'plugin'], [ids.Q, 'plugin'], [ids.E, 'echo'], [ids.G2, 'plugin']];
  const keysT2 = 'T2 every legacy lf.* key is as the legacy launch left it';
  await launch(2, { extra: chain, expect: 'kill', declared: [keysT2, ...L2], steps: [
    settle(4), markerGone(L2[6]), snap('restart', (s) => {
      sameKeys(keysT2, setupKeys(current.storage), keysT1);
      snaps.restartRecord = readRecord();
      record(L2[0], json(rigAnswer(s, 'rig_open')) === json(['present']) && rigCalls(s, 'rig_import') === 0,
        `open ${json(rigAnswer(s, 'rig_open'))}, import calls ${rigCalls(s, 'rig_import')}, answers ${json(rigAnswer(s, 'rig_import'))}`);
      record(L2[1], json(units(s)) === json(chain4()) && seatedAll(s), json(units(s)));
      record(L2[2], gainOf(s, ids.G) === G_GAIN && gainOf(s, ids.G2) === G2_GAIN, `G ${gainOf(s, ids.G)}, G2 ${gainOf(s, ids.G2)}`);
      const e = s.units.find((u) => u.id === ids.E);
      record(L2[3], e?.params?.echoLevel === 0 && e.bypass === false, json(e));
      record(L2[4], json(s.levels) === json(LEVELS), json(s.levels));
    }),
    { do: 'live' },
    sound(L2[5], HEARD.built),
    { do: 'reload' },
    settle(4), snap('reloaded', (s) => {
      record(L2[7], json(units(s)) === json(units(snaps.restart)) && seatedAll(s) && json(s.levels) === json(snaps.restart.levels) &&
        json(readRecord()) === json(snaps.restartRecord), `${json(units(s))} ${json(s.levels)}`);
    }),
    { do: 'live' },
    ...rate(44100, 4, L2[8]),
    sound(L2[9], HEARD.built, 44100),
    ...rate(48000, 4, L2[10]),
    sound(L2[11], HEARD.built),
    { do: 'add', name: 'RING MOD', after: (r) => { ids.R = r.id; } },
    { do: 'hold', after: async () => { snaps.ringIn = await until('RING MOD in the record', () => recordA()?.some(([id]) => id === ids.R)); } },
    { do: 'remove', who: 'R' },
    { do: 'hold', after: async () => {
      const out = await until('RING MOD out of the record', () => json(recordA()) === json(chain4()));
      record(L2[12], snaps.ringIn && out, `in ${!!snaps.ringIn}, out ${!!out}: ${json(recordA())}`);
      killApp(2);
    } },
  ] });
  if (LAST === 2) return;

  // 3. After the crash: the lock was the process's; nothing to tell.
  const L3 = ['L3 rig_open answers present (the lock went with the process)', 'L3 the chain is back without the RING MOD', 'L3 no rig notice'];
  await launch(3, { extra: chain, declared: L3, steps: [
    settle(4), markerGone('L3 the crash marker is gone after the settle'), snap('crash', (s) => {
      record(L3[0], json(rigAnswer(s, 'rig_open')) === json(['present']), json(rigAnswer(s, 'rig_open')));
      record(L3[1], json(units(s)) === json(chain4()) && seatedAll(s), json(units(s)));
      record(L3[2], !toastsWith(s, NOTICE).length, json(s.toasts));
    }),
    exit,
  ] });
  if (control === '--keep-file') console.log("Negative control: Q's bundle stays");
  else await rename(qBundle, qAway);

  // 4. Q's file is gone: held at its place, kept in the record with its tone.
  const L4 = ['L4 Q is held: the chain is [G, ECHO, G2]', 'L4 the chain without Q is heard', 'L4 the record after the exit still holds Q at its place',
    "L4 Q's unit tone is kept"];
  const qTone = unitTone(ids.Q);
  const qToneBytes = qTone && await readFile(qTone);
  await launch(4, { extra: chain, declared: L4.slice(0, 2), steps: [
    settle(3), markerGone('L4 the crash marker is gone after the settle'), snap('missing', (s) => {
      record(L4[0], json(units(s)) === json([[ids.G, 'plugin'], [ids.E, 'echo'], [ids.G2, 'plugin']]) && seatedAll(s), json(units(s)));
    }),
    { do: 'live' },
    sound(L4[1], HEARD.noQ),
    exit,
  ] });
  record(L4[2], json(recordA()) === json(chain4()), json(recordA()));
  const qNow = qTone && await readFile(qTone).catch(() => null);
  record(L4[3], qToneBytes && qNow && qNow.equals(qToneBytes), `${qTone ?? 'no tone or pin'}: ${qNow ? `${qNow.length} bytes` : 'none'}, unchanged ${!!(qToneBytes && qNow?.equals(qToneBytes))}`);
  if (LAST === 4) return;

  // 5. Q's file back: Q at its place under its id. Then G2 goes (the fault knob fails every G).
  if (!existsSync(qBundle)) await rename(qAway, qBundle);
  const L5 = ['L5 Q is back at its place under its id', 'L5 the chain with Q is heard', 'L5 the record after the exit: [G, Q, ECHO]'];
  await launch(5, { extra: chain, declared: L5.slice(0, 2), steps: [
    settle(4), markerGone('L5 the crash marker is gone after the settle'), snap('back', (s) => {
      record(L5[0], json(units(s)) === json(chain4()) && seatedAll(s), json(units(s)));
    }),
    { do: 'live' },
    sound(L5[1], HEARD.built),
    { do: 'remove', who: 'G2' },
    settle(3),
    exit,
  ] });
  record(L5[2], json(recordA()) === json([[ids.G, 'plugin'], [ids.Q, 'plugin'], [ids.E, 'echo']]), json(recordA()));

  // 6. The interrupted restore: G's init aborts the app inside its load.
  const L6 = ["L6 the crash marker names G"];
  await launch(6, { extra: { ...chain, BLEEPLOOP_TEST_GAIN_FAULT: 'abort' }, expect: 'abort', steps: [settle(3)] });
  const marker = readJson(markerFile);
  record(L6[0], json(marker?.units) === json([ids.G]), json(marker));

  // 7. The next start, the knob still at abort: G is forgotten after the first page's open answered, and the
  // notice reaches that page as native raises it (`rig:notice`); seen, a reload shows none.
  if (control === '--drop-marker') {
    console.log('Negative control: the crash marker deleted before launch 7');
    await rm(markerFile, { force: true });
  }
  const startL7 = Date.now();
  const L7 = ['L7 the app lives through the restore', 'L7 G is forgotten: the chain is [Q, ECHO]', 'L7 the first page shows the notice naming LF Test Gain once',
    'L7 a reload after rig_seen shows none', 'L7 the crash marker is gone',
    "L7 the record and the tones lose G", 'L7 [Q, ECHO] is heard'];
  const statusL7 = await launch(7, { extra: { ...chain, BLEEPLOOP_TEST_GAIN_FAULT: 'abort' }, declared: L7, steps: [
    settle(2), markerGone(L7[4]), snap('forgotten', async (s) => {
      record(L7[0], true, 'settled');
      record(L7[1], json(units(s)) === json([[ids.Q, 'plugin'], [ids.E, 'echo']]) && seatedAll(s), json(units(s)));
      const shown = toastsWith(s, NOTICE);
      record(L7[2], shown.length === 1 && shown[0].count === 1 && shown[0].detail?.includes('LF Test Gain'), json(s.toasts));
      const t = await tones();
      record(L7[5], json(recordA()) === json([[ids.Q, 'plugin'], [ids.E, 'echo']]) && unitTone(ids.G) === null, `${json(recordA())}; ${t.join(', ')}`);
    }),
    { do: 'live' },
    sound(L7[6], HEARD.qEcho),
    { do: 'reload' },
    settle(2), snap('seen', (s) => record(L7[3], !toastsWith(s, NOTICE).length, json(s.toasts))),
    exit,
  ] });
  if (control === '--drop-marker') {
    const m = readJson(markerFile);
    const fresh = existsSync(markerFile) && statSync(markerFile).mtimeMs >= startL7;
    faultSeen = statusL7 === 134 && fresh && json(m?.units) === json([ids.G]);
    console.log(`The control's own fault: app status ${statusL7}, marker ${fresh ? 'written in launch 7' : 'not written in launch 7'} ${json(m)}`);
  }
  if (LAST === 7) return;

  // 8. G again, under a fresh id.
  await launch(8, { extra: chain, declared: ['L8 G is added under a fresh id'], steps: [
    settle(2),
    { do: 'scan' },
    { do: 'add', name: 'LF Test Gain (CLAP)', after: (r) => {
      record('L8 G is added under a fresh id', r.id && ![ids.G, ids.G2, ids.Q, ids.E, ids.R].includes(r.id), `G ${r.id}`);
      ids.G = r.id;
    } },
    settle(3),
    exit,
  ] });

  // 9. The failing plugin: G's init fails; its plate shows it, the record and its tones lose it.
  if (control === '--no-fault') console.log('Negative control: no fault knob in launch 9');
  const L9 = ["L9 G's plate shows its failed load", 'L9 Q and ECHO are restored', 'L9 the record and the tones lose G'];
  const fault = control === '--no-fault' ? {} : { BLEEPLOOP_TEST_GAIN_FAULT: 'fail' };
  await launch(9, { extra: { ...chain, ...fault }, declared: L9.slice(0, 2), steps: [
    settle(2, { failed: true }), markerGone('L9 the crash marker is gone after the settle'), snap('failed', (s) => {
      const g = s.units.find((u) => u.id === ids.G);
      record(L9[0], g?.state === 'failed' && s.plates.some((p) => p.id === ids.G && p.state === 'failed'), `G ${json(g)}, plates ${json(s.plates)}`);
      record(L9[1], json(s.units.filter((u) => u.state === 'seated').map((u) => [u.id, u.kind])) === json([[ids.Q, 'plugin'], [ids.E, 'echo']]), json(units(s)));
    }),
    { do: 'hold', after: async () => {
      // The record without G is committed before its tone goes; wait on the state, not on time.
      await until('G out of the record', () => !recordA()?.some(([id]) => id === ids.G), 8000);
    } },
    exit,
  ] });
  const t9 = await tones();
  record(L9[2], json(recordA()) === json([[ids.Q, 'plugin'], [ids.E, 'echo']]) && unitTone(ids.G) === null, `${json(recordA())}; ${t9.join(', ')}`);
  if (LAST === 9) return;

  // 10. Source heads: slot A becomes [T, G3] (T's GAIN through its drawer), slot B a SYNTH on Organ at
  // level 0.5; each played from the PC key, then a graceful exit. The keys follow the player's add of S
  // (src/ui/state/chain.ts `keysFollowSources`), so slot B plays with no slot chosen; slot A by its card.
  const L10 = ['L10 slot A is [T, G3] and slot B [S] on Organ at level 0.5', "L10 the keys follow the player's add of S: slot B is the keys slot",
    "L10 the first key, no slot chosen, plays S: a note, not T's DC", "L10 slot A, chosen by its card, gives T's exact level",
    'L10 the record after the exit holds both chains, the pick and the level', "L10 T's tone holds GAIN 1.5"];
  const keyed = (name, hearing) => [{ do: 'key', down: true, after: (r) => { if (!r.held?.length) console.log(`${name}: no key held on the feed`); } },
    { do: 'hold', after: hearing }, { do: 'key', down: false }];
  const sNow = (s) => s?.unitsB?.find((u) => u.id === ids.S);
  const NONE = { rms: [NaN, NaN], spectrum: [[], []] };
  let organ = null;
  await launch(10, { extra: chain, declared: L10.slice(0, 4), steps: [
    settle(2),
    { do: 'remove', who: 'Q' }, { do: 'remove', who: 'E' }, settle(0),
    { do: 'scan' },
    { do: 'add', name: 'LF Test Tone (CLAP)', after: (r) => { ids.T = r.id; } },
    { do: 'add', name: 'LF Test Gain (CLAP)', after: (r) => { ids.G3 = r.id; } },
    // A fresh add came up at 0.25 in a first run (G2's last GAIN, by the level heard): set it plainly.
    { do: 'param', who: 'G3', value: 0.5 },
    snap('before-sources', (s) => { snaps.bBefore = s.unitsB.map((u) => [u.id, u.kind]); }),
    { do: 'drawer', who: 'T', value: T_GAIN },
    { do: 'add', slot: 1, name: 'Organ', after: (r) => { ids.S = r.id; } },
    { do: 'synthLevel', slot: 1, who: 'S', param: `gainOrgan`, value: S_LEVEL },
    settle(2), { do: 'settleB', count: 1 + (snaps.bBefore?.length ?? 0) },
    snap('sources', (s) => {
      const b = sNow(s);
      record(L10[0], json(units(s)) === json([[ids.T, 'plugin'], [ids.G3, 'plugin']]) && seatedAll(s) && gainOf(s, ids.T) === T_GAIN &&
        json(s.unitsB.map((u) => [u.id, u.kind])) === json([[ids.S, 'synth'], ...snaps.bBefore]) && s.unitsB.every((u) => u.state === 'seated') && b.params?.instrument === S_PICK &&
        b.params?.gainOrgan === S_LEVEL && json(s.levels) === json(LEVELS), `A ${json(units(s))} T GAIN ${gainOf(s, ids.T)}, B ${json(s.unitsB)}, levels ${json(s.levels)}`);
      record(L10[1], s.active === 1, `keys slot ${s.active}`);
    }),
    { do: 'keys' },
    ...keyed(L10[2], async () => { organ = await hearNote(L10[2], null); }),
    { do: 'activate', slot: 0 }, ...keyed(L10[3], () => hearDc(L10[3], TONE_LEVEL)),
    exit,
  ] });
  {
    const r = readRecord();
    const b = r?.slots?.[1]?.units?.[0];
    record(L10[4], json(recordA(r)) === json([[ids.T, 'plugin'], [ids.G3, 'plugin']]) && json(recordB(r)) === json([[ids.S, 'synth'], ...snaps.bBefore]) &&
      b?.params?.instrument === S_PICK && b?.params?.gainOrgan === S_LEVEL && sameLevels(recordVolumes(r), LEVELS), `${json(r?.slots)}`);
    const t = await toneOf(unitTone(ids.T), 'dev.bleeploop.test-tone');
    record(L10[5], t === T_GAIN, `${unitTone(ids.T) ?? 'no tone or pin'}: ${t}`);
  }
  if (control === '--drop-sources-record') {
    console.log('Negative control: rig.dev.json deleted before launch 11');
    await rm(recordFile);
  }

  // 11. The restart: both source heads back under their ids, T's GAIN from its own tone, S's pick and
  // level from the record. The restore adds slot A first (`lf_rig` restore.rs): T takes the keys while
  // nothing is chosen, and S, restored after, leaves them with A, whose T sounds; so the first key plays
  // T with no slot chosen, and slot B (its card) plays S as in launch 10. Then T goes, for launch 12.
  const L11 = CONTROLS['--drop-sources-record'].fails;
  await launch(11, { extra: chain, declared: L11, steps: [
    settle(2), { do: 'settleB', count: 1 + (snaps.bBefore?.length ?? 0) }, markerGone('L11 the crash marker is gone after the settle'),
    snap('sources-restart', (s) => {
      record(L11[0], json(units(s)) === json([[ids.T, 'plugin'], [ids.G3, 'plugin']]) && seatedAll(s) &&
        json(s.unitsB.map((u) => [u.id, u.kind])) === json([[ids.S, 'synth'], ...snaps.bBefore]) && s.unitsB.every((u) => u.state === 'seated'), `A ${json(units(s))}, B ${json(s.unitsB)}`);
      record(L11[1], gainOf(s, ids.T) === T_GAIN, `T GAIN ${gainOf(s, ids.T)}`);
      const b = sNow(s);
      record(L11[2], b?.params?.instrument === S_PICK && b?.params?.gainOrgan === S_LEVEL, json(b));
    }),
    { do: 'keys' },
    ...keyed(L11[3], () => hearDc(L11[3], TONE_LEVEL)),
    { do: 'activate', slot: 1 }, ...keyed(L11[4], async () => { await hearNote(L11[4], organ ?? NONE); }),
    ...(LAST > 11 ? [{ do: 'remove', who: 'T' }, { do: 'hold', after: async () => {
      await until('T out of the record', () => recordA() && !recordA().some(([id]) => id === ids.T), 8000);
    } }] : []),
    exit,
  ] });
  if (LAST === 11) return;

  // 12. A restored source takes the keys while nothing is chosen and the keys slot plays none: slot A is
  // [G3] (no source, its input not live), so S, restored in slot B, takes them; the first key plays S.
  // Then O and R from slot A's +, live, heard at their defaults and again with R's level and O's depth at 1
  // (each by its face knob), and a graceful exit.
  const L12 = ['L12 slot A is [G3], slot B [S, …] restored', 'L12 the restored S takes the keys: slot B is the keys slot',
    "L12 the first key, no slot chosen, plays S as in launch 10", 'L12 slot A is [G3, O, R], R at level 1 and O at depth 1 by their knobs, both on',
    'L12 the knobs change the sound: the OTT lifts the plateau, the tail grows', 'L12 the record after the exit holds [G3, O, R] with their params'];
  const fxSound = {};
  await launch(12, { extra: chain, declared: L12.slice(0, LAST > 12 ? 5 : 3), steps: [
    settle(1), { do: 'settleB', count: 1 + (snaps.bBefore?.length ?? 0) },
    snap('source-b-restart', (s) => {
      record(L12[0], json(units(s)) === json([[ids.G3, 'plugin']]) && seatedAll(s) &&
        json(s.unitsB.map((u) => [u.id, u.kind])) === json([[ids.S, 'synth'], ...snaps.bBefore]) && s.unitsB.every((u) => u.state === 'seated'), `A ${json(units(s))}, B ${json(s.unitsB)}`);
      record(L12[1], s.active === 1, `keys slot ${s.active}`);
    }),
    { do: 'keys' },
    ...keyed(L12[2], async () => { await hearNote(L12[2], organ ?? NONE); }),
    ...(LAST > 12 ? [
      { do: 'live' },
      { do: 'add', name: 'OTT', after: (r) => { ids.O = r.id; } },
      { do: 'add', name: 'REVERB', after: (r) => { ids.R = r.id; } },
      settle(3),
      { do: 'hold', after: async () => { await sleep(RING_OUT); fxSound.defaults = await hearFx(); } },
      { do: 'knob', slot: 0, name: 'REVERB', who: 'R', knob: 'level', key: 'End', param: 'reverbLevel', value: FX_SET.reverbLevel },
      { do: 'knob', slot: 0, name: 'OTT', who: 'O', knob: 'depth', key: 'End', param: 'ottDepth', value: FX_SET.ottDepth },
      snap('fx', (s) => {
        const [o, r] = [ids.O, ids.R].map((id) => s.units.find((u) => u.id === id));
        record(L12[3], json(units(s)) === json([[ids.G3, 'plugin'], [ids.O, 'ott'], [ids.R, 'reverb']]) && seatedAll(s) &&
          r?.params?.reverbLevel === FX_SET.reverbLevel && o?.params?.ottDepth === FX_SET.ottDepth && o.bypass === false && r.bypass === false, json(s.units));
      }),
      { do: 'hold', after: async () => {
        await sleep(RING_OUT);
        const set = (fxSound.set = await hearFx());
        const d = fxSound.defaults;
        const lift = set.map((x, ch) => x.plateau / d[ch].plateau), grow = set.map((x, ch) => x.tail / d[ch].tail);
        // O's DEPTH 1 against 0.5 on G3's steady 0.05: ×1.40 against ×1.18 (chain-fx.mjs `ottGain`); R's level 1
        // against 0.5 doubles its wet, on O's larger output: about 2.4 (measured: plateau 1.1845, tail 2.37).
        record(L12[4], lift.every((v) => v > 1.1 && v < 1.3) && grow.every((v) => v > 2 && v < 3),
          `at the defaults ${fxText(d)}; set ${fxText(set)}; plateau ratio ${lift.map((v) => v.toFixed(4)).join(', ')} (want 1.1..1.3), tail ratio ${grow.map((v) => v.toFixed(4)).join(', ')} (want 2..3)`);
      } },
    ] : []),
    exit,
  ] });
  if (LAST === 12) return;
  {
    const r = readRecord();
    const [o, rv] = [1, 2].map((i) => r?.slots?.[0]?.units?.[i]);
    record(L12[5], json(recordA(r)) === json([[ids.G3, 'plugin'], [ids.O, 'ott'], [ids.R, 'reverb']]) && o?.params?.ottDepth === FX_SET.ottDepth &&
      rv?.params?.reverbLevel === FX_SET.reverbLevel, json(r?.slots?.[0]));
  }
  if (control === '--drop-fx-params') {
    console.log("Negative control: O's and R's params deleted from rig.dev.json before launch 13");
    const r = readRecord();
    for (const u of r.slots[0].units) if (u.id === ids.O || u.id === ids.R) delete u.params;
    await writeFile(recordFile, json(r));
  }

  // 13. The restart: O and R back at their place under their ids with their params, and the pulse through slot A
  // as before the exit (the plateau within 2 %, the tail within 5 %).
  const L13 = ['L13 O and R are back at their place under their ids: [G3, O, R]', ...CONTROLS['--drop-fx-params'].fails];
  await launch(13, { extra: chain, declared: L13, steps: [
    settle(3), { do: 'settleB', count: 1 + (snaps.bBefore?.length ?? 0) },
    snap('fx-restart', (s) => {
      const [o, r] = [ids.O, ids.R].map((id) => s.units.find((u) => u.id === id));
      record(L13[0], json(units(s)) === json([[ids.G3, 'plugin'], [ids.O, 'ott'], [ids.R, 'reverb']]) && seatedAll(s), json(units(s)));
      record(L13[1], r?.params?.reverbLevel === FX_SET.reverbLevel && o?.params?.ottDepth === FX_SET.ottDepth && o.bypass === false && r.bypass === false,
        `O ${json(o)}, R ${json(r)}`);
    }),
    { do: 'live' },
    { do: 'hold', after: async () => {
      await sleep(1000);
      const now = await hearFx(), set = fxSound.set ?? [{}, {}];
      const plateau = now.map((x, ch) => x.plateau / set[ch].plateau), tail = now.map((x, ch) => x.tail / set[ch].tail);
      record(L13[2], plateau.every((v) => Math.abs(v - 1) <= 0.02) && tail.every((v) => Math.abs(v - 1) <= 0.05),
        `${fxText(now)}; to launch 12's: plateau ${plateau.map((v) => v.toFixed(4)).join(', ')} (want 1 ± 2 %), tail ${tail.map((v) => v.toFixed(4)).join(', ')} (want 1 ± 5 %)`);
    } },
    exit,
  ] });
}

let server;
try {
  server = await createServer({
    cacheDir: join(dir, 'vite'),
    server: { host: '127.0.0.1', port: 14937, strictPort: true, hmr: false, watch: null },
    plugins: [{
      name: 'private-native-rig-restart',
      transformIndexHtml: () => [
        { tag: 'script', injectTo: 'head-prepend', children: `
          window.__rigProbeUrl = ${json(route)};
          window.__rigProbeChain = ${inject.chain};
          // The rig commands' answers: Tauri's invoke answers over the ipc custom protocol, a fetch.
          // Each call is counted as it leaves (\`__rigCalls\`), before its reply is awaited.
          window.__rigAnswers = [];
          window.__rigCalls = [];
          const fetch0 = window.fetch.bind(window);
          window.fetch = async (input, init) => {
            const cmd = String(input?.url ?? input).split('/').pop();
            if (cmd === 'rig_open' || cmd === 'rig_import') window.__rigCalls.push(cmd);
            const response = await fetch0(input, init);
            if (cmd === 'rig_open' || cmd === 'rig_import') {
              void response.clone().text().then((text) => {
                let body = text;
                try { body = JSON.parse(text); } catch {}
                window.__rigAnswers.push({ cmd, ok: response.ok, body });
              });
            }
            return response;
          };
          // Every lf.* key as the page found it, before anything below writes one (the runner's \`storage\`).
          window.__rigProbeStorage = Object.fromEntries(Object.keys(localStorage).filter((k) => k.startsWith('lf.')).map((k) => [k, localStorage.getItem(k)]));
          ${inject.seed ? `if (!localStorage.getItem('lf.probe.rigRestartSeeded')) {
            ${Object.entries(SEED).map(([k, v]) => `localStorage.setItem(${json(k)}, ${json(v)});`).join('\n            ')}
            localStorage.setItem('lf.probe.rigRestartSeeded', '1');
          }` : ''}
          localStorage.setItem('lf.guitarFirst', '1');
          localStorage.setItem('lf.clickVolume', '0');
          localStorage.setItem('lf.masterVolume', '${MASTER}');
          localStorage.setItem('lf.audioDevices', '{"bufferFrames":512,"slotInputChannels":[0,1]}');
        ` },
        { tag: 'script', injectTo: 'body', attrs: { type: 'module', src: '/verify/linux-app/rig-restart-page.mjs' } },
      ],
      configureServer(dev) {
        dev.middlewares.use(route, async (req, res) => {
          try {
            assert.equal(req.method, 'POST');
            let body = '';
            for await (const chunk of req) body += chunk;
            const data = JSON.parse(body);
            if (data.phase === 'log') {
              console.log(`[page L${current?.n}] ${data.message}`);
              res.end('{}');
              return;
            }
            if (data.phase === 'failed') throw Error(data.message);
            res.setHeader('content-type', 'application/json');
            res.end(json(await next(data)));
          } catch (error) {
            console.log(`Launch ${current?.n}: ${error?.message ?? error}`);
            if (current) current.failed ??= String(error?.message ?? error);
            res.statusCode = 500;
            res.end(String(error));
          }
        });
      },
    }],
  });
  await server.listen();
  await main();
} catch (error) {
  record('the run', false, String(error?.stack ?? error));
} finally {
  // SIGTERM, SIGKILL after 3 s, and each process group confirmed gone before the profile goes.
  const left = await endGroups(children);
  if (left.length) record('the teardown', false, `process groups still there: ${left.join(', ')}`);
  await server?.close();
  // Keep only the raw captures.
  for (const name of await readdir(dir).catch(() => [])) {
    if (/^capture-\d+-\d+\.f32$/.test(name)) continue;
    await rm(join(dir, name), { recursive: true, force: true, maxRetries: 3 }).catch((e) => console.log(`Could not remove ${name}: ${e.message}`));
  }
}
const failed = checks.filter((c) => !c.ok);
if (control) {
  const { fails: want, reached, fault } = CONTROLS[control];
  const missed = want.filter((name) => !failed.some((c) => c.name === name));
  // A control with `reached` holds only on its fault measured: the launch took that snapshot, and no named
  // check failed for never being reached (a crash before it fails them all, and proves nothing).
  const unmeasured = reached ? want.filter((name) => failed.some((c) => c.name === name && c.detail === 'not reached')) : [];
  const short = reached && !snaps[reached] ? [`launch ${LAST} never took its snapshot ${reached}`] : [];
  if (fault && !faultSeen) short.push(`launch ${LAST} never showed the control's own fault`);
  // Exactly the named checks: any other failure, in its launch (its exit among them), before it, or in the
  // run and its teardown (`the run`, `the teardown`), means the control proves nothing.
  const setup = failed.filter((c) => !c.name.startsWith(`L${LAST} `));
  const extra = failed.filter((c) => c.name.startsWith(`L${LAST} `) && !want.includes(c.name));
  console.log(`Negative control ${control}: ${failed.length} of ${checks.length} checks failed: ${failed.map((c) => c.name).join('; ')}`);
  if (missed.length || setup.length || extra.length || unmeasured.length || short.length) {
    console.log(`CONTROL DID NOT HOLD: ${[missed.length && `passed what it must fail: ${missed.join('; ')}`, setup.length && `failed outside its launch: ${setup.map((c) => c.name).join('; ')}`,
      extra.length && `failed beyond its named checks in launch ${LAST}: ${extra.map((c) => c.name).join('; ')}`,
      unmeasured.length && `failed unmeasured (not reached): ${unmeasured.join('; ')}`, ...short].filter(Boolean).join('; ')}`);
    process.exitCode = 2;
  } else {
    console.log(`CONTROL HELD: launch ${LAST} failed exactly its named checks (${want.length}), nothing else failed (its exit and the teardown included).`);
    process.exitCode = 1;
  }
} else if (failed.length) {
  console.log(`FAIL: ${failed.length} of ${checks.length} checks:`);
  for (const c of failed) console.log(`  ${c.name}`);
  process.exitCode = 1;
} else {
  console.log(`PASS: ${checks.length} checks over sixteen launches: the legacy upgrade in place, a legacy launch and a chain launch after it, the restart, a reload, 48 → 44.1 → 48 kHz, a SIGKILL, a missing plugin and its return, an aborted restore and the next start, a failing plugin, source heads built, played and restored, the keys following each by the rule, and an OTT and a REVERB restored with their params and sound.`);
}
