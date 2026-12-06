// scripts/cargo-test.mjs — `cargo test`, its test binaries run side by side, longest first. Cargo runs them
// one after another, and most of the wall time is a few binaries with one long test each: the same
// binaries in a pool finish in about the longest one's time. Built by cargo (`--no-run`), each binary is
// then run as cargo runs it (its package's directory, `CARGO_MANIFEST_DIR`, the target's `deps` on the
// library path), and the doc-tests go through `cargo test --doc`. A binary's own tests keep libtest's
// threads. Not carried over from cargo: its other `CARGO_*` variables and the toolchain's own library
// directory (no test here reads the first or links the second; a binary that needed either would fail to
// start, which fails the run).
//
//   node scripts/cargo-test.mjs [--jobs N] [--shard I/N] <cargo test's package and feature arguments>
//   node scripts/cargo-test.mjs --workspace --no-default-features
//
// `--jobs` is how many binaries run at once. The default is one per logical processor, but no more than
// the free memory holds at 4 GiB a binary (`units` peaked at 5.9 GB on the dev PC's 16 threads), at
// least 1; on 16 processors with the memory free that ran the workspace's 47 binaries in 143 s against
// cargo's 443. `--jobs 1` runs them one at a time. `--shard I/N` runs the I-th of N parts, split by
// WEIGHTS so the parts take about as long (CI's matrix jobs); the doc-tests run in part 1 only, and not
// at all with a `--test` filter (cargo refuses `--doc` beside it). Exit 0 = every binary run and the
// doc-tests succeeded, with at least one test passed.

import { spawn } from 'node:child_process';
import { availableParallelism, freemem } from 'node:os';
import { delimiter, dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const cwd = join(dirname(fileURLToPath(import.meta.url)), '..', 'src-tauri');

// Seconds per test binary in a Windows CI run (rust-test.yml, 2026-12, four at once): the order binaries
// start in and the shard split. A binary not listed weighs WEIGHT_UNKNOWN; refresh the table when a
// shard runs far longer than the others.
const WEIGHTS = {
  synth_unit: 1177, app_lib: 913, units: 905, gestures: 613, golden_jam: 556, chain: 332, later_arm: 271,
  multiply: 253, first_take: 131, meter: 127, retake: 114, playback_edges: 112, render_master: 101,
  sound: 91, tuner: 73, count_in: 70, note_ownership: 67, share_mix: 66, stereo: 65, actions: 64, ott: 60,
  trim: 50, session: 47, click_grid: 44, input_fx: 40, overdub_undo_reverse: 39, scope: 36, punch_ramps: 33,
  pan: 30, pitch: 28, toggles: 27, loop_end_stop: 27, punch_out: 25, slots: 25, gain_glide: 25,
  phase_preserve: 22, jobs: 19, copy: 15, seam_continuity: 15, synth: 14, perf: 12, align: 10,
  fixed_bars: 10, auto_record: 10, fade: 9, lf_engine: 8, chain_edges: 8, voices: 7, mixer: 7, unit_param: 6,
  dub_feedback: 5, mix_feed: 5, peaks: 3, fx_reverb: 3, fx_filter_stutter: 2, fx_delay_pitch: 2, restore: 1,
  store: 1, amp: 1, reverb_ir: 1, refs_finite: 1, v0_1_0_exports: 1, marker: 1, fixture: 1, tone_refs: 1,
  clap: 1, place: 1, lf_rig: 1, app: 1, listen: 1, limiter: 1, lf_amp_clap: 1, export_memory: 1, project: 1,
};
const WEIGHT_UNKNOWN = 30;
const weight = (name) => WEIGHTS[name] ?? WEIGHT_UNKNOWN;

/** Binaries at once by default: one per logical processor, no more than the free memory holds at 4 GiB each, at least 1. */
export function defaultJobs() {
  const free = process.availableMemory?.() ?? freemem();
  return Math.max(1, Math.min(availableParallelism(), Math.floor(free / 2 ** 32)));
}

/**
 * Part `index` of `count` (1-based) of `binaries`, longest first. Each binary, longest first, goes to the
 * part with the least weight so far (ties: the lower part), so every binary lands in exactly one part and
 * every part's runner computes the same split.
 * @template {{ name: string, exe: string }} B
 * @param {B[]} binaries
 * @param {number} index
 * @param {number} count
 * @returns {B[]}
 */
export function shardOf(binaries, index, count) {
  const key = (b) => `${b.name} ${b.exe}`;
  const sorted = [...binaries].sort((a, b) => weight(b.name) - weight(a.name) || key(a).localeCompare(key(b)));
  const load = Array(count).fill(0);
  return sorted.filter(({ name }) => {
    const part = load.indexOf(Math.min(...load));
    load[part] += weight(name);
    return part === index - 1;
  });
}

function runProcess(command, args, options, onChunk) {
  return new Promise((resolve) => {
    const child = spawn(command, args, { stdio: ['ignore', 'pipe', 'pipe'], ...options });
    let [stdout, stderr] = ['', ''];
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
      onChunk?.(chunk, 'stdout');
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
      onChunk?.(chunk, 'stderr');
    });
    child.on('error', (e) => resolve({ code: -1, stdout, stderr: `${stderr}${e}\n` }));
    child.on('close', (code) => resolve({ code: code ?? -1, stdout, stderr }));
  });
}

/**
 * `cargo test <args>` with the test binaries (part `shard[0]` of `shard[1]`) in a pool of `jobs`.
 * @param {string[]} args cargo test's package and feature arguments
 * @param {{ jobs?: number, shard?: [number, number], requirePass?: boolean, run?: typeof runProcess, log?: (text: string) => void }} [options] `log` takes everything cargo and the tests print
 * @returns {Promise<{ code: number, out: string, binaries: number, passed: number }>} `out`: the failed steps' output; `binaries`: those run
 */
export async function cargoTest(args, { jobs = defaultJobs(), shard = [1, 1], requirePass = true, log = () => {}, run = runProcess } = {}) {
  if (!(Number.isInteger(jobs) && jobs > 0)) throw new Error(`cargoTest: jobs ${jobs}: expected a whole number above 0`);
  // The build: cargo's messages name each test binary and its package's manifest.
  const build = await run('cargo', ['test', ...args, '--no-run', '--message-format=json-render-diagnostics'], { cwd }, (chunk, stream) => {
    if (stream === 'stderr') log(String(chunk));
  });
  if (build.code !== 0) return { code: build.code, out: build.stderr, binaries: 0, passed: 0 };
  const binaries = [];
  for (const line of build.stdout.split('\n')) {
    if (!line.startsWith('{')) continue;
    const message = JSON.parse(line);
    if (message.reason === 'compiler-artifact' && message.profile?.test && message.executable) {
      binaries.push({ exe: message.executable, manifest: message.manifest_path, name: message.target.name });
    }
  }
  if (binaries.length === 0) return { code: 1, out: 'cargo test --no-run named no test binary\n', binaries: 0, passed: 0 };
  const mine = shardOf(binaries, ...shard);
  log(`\n     ${mine.length} of ${binaries.length} test binaries (part ${shard.join('/')}), ${jobs} at once\n`);

  let [next, passed] = [0, 0];
  const failed = [];
  const worker = async () => {
    while (next < mine.length) {
      const { exe, manifest, name } = mine[next++];
      // Where the dynamic loader looks, by platform (cargo's own rule).
      const libs = process.platform === 'win32' ? 'PATH' : process.platform === 'darwin' ? 'DYLD_FALLBACK_LIBRARY_PATH' : 'LD_LIBRARY_PATH';
      const env = { ...process.env, CARGO_MANIFEST_DIR: dirname(manifest), [libs]: [dirname(exe), process.env[libs]].filter(Boolean).join(delimiter) };
      const started = Date.now();
      const result = await run(exe, [], { cwd: dirname(manifest), env });
      const text = `\n     Running ${name} (${exe}) ${((Date.now() - started) / 1000).toFixed(1)} s\n${result.stdout}${result.stderr}`;
      log(text);
      for (const m of result.stdout.matchAll(/test result: \w+\. (\d+) passed;/g)) passed += Number(m[1]);
      if (result.code !== 0) failed.push(text);
    }
  };
  await Promise.all(Array.from({ length: Math.min(jobs, mine.length) }, worker));

  if (shard[0] === 1 && !args.includes('--test')) {
    const docs = await run('cargo', ['test', ...args, '--doc'], { cwd }, (chunk) => log(String(chunk)));
    for (const m of docs.stdout.matchAll(/test result: \w+\. (\d+) passed;/g)) passed += Number(m[1]);
    if (docs.code !== 0) failed.push(`\n     Doc-tests\n${docs.stdout}${docs.stderr}`);
  }
  if (requirePass && passed === 0 && failed.length === 0) failed.push('cargo test: no test passed\n');
  return { code: failed.length ? 1 : 0, out: failed.join('\n'), binaries: mine.length, passed };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = process.argv.slice(2);
  const take = (flag) => (args.includes(flag) ? args.splice(args.indexOf(flag), 2)[1] : undefined);
  const jobsArg = take('--jobs');
  const jobs = jobsArg === undefined ? defaultJobs() : Number(jobsArg);
  const shard = (take('--shard') ?? '1/1').split('/').map(Number);
  if (!(Number.isInteger(jobs) && jobs > 0) || !(shard.length === 2 && shard.every(Number.isInteger) && shard[0] >= 1 && shard[0] <= shard[1])) {
    console.error('usage: node scripts/cargo-test.mjs [--jobs N] [--shard I/N] <cargo test arguments>');
    process.exit(1);
  }
  const started = Date.now();
  const result = await cargoTest(args, { jobs, shard: /** @type {[number, number]} */ (shard), log: (text) => process.stdout.write(text) });
  if (result.code !== 0) process.stderr.write(`\n=== FAILED ===\n${result.out.trim().slice(-8000)}\n`);
  console.log(`\n=== cargo test ${args.join(' ')}: ${result.code === 0 ? 'ok' : 'FAILED'}, ${result.passed} tests passed in ${result.binaries} binaries, ${((Date.now() - started) / 1000).toFixed(0)} s ===`);
  process.exit(result.code === 0 ? 0 : 1);
}
