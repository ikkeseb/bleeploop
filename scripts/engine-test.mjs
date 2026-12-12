// scripts/engine-test.mjs — the engine's tests on demand: `cargo test -p lf-engine -p lf-rig
// --no-default-features` from src-tauri/ (the pure engine crate and the rig record's rules, no device, no SDK),
// the binaries side by side as memory allows (scripts/cargo-test.mjs). Not in `pnpm check`: minutes even
// warm, so the pre-push hook leaves them to CI's engine job, which runs them on a push to main or dev, or a
// pull request into main, that touches native code (scripts/ci-changes.mjs). Where cargo is absent (the Mac
// has no Rust toolchain) it warns and skips; a cargo that is there but fails (a broken toolchain, a refused
// spawn, a signal) fails the run with its error.
//
//   pnpm test:engine                    every test
//   pnpm test:engine --changed [<rev>]  what the files changed since <rev> reach (default: the merge-base
//                                       with the upstream, else origin/dev, else HEAD; uncommitted and untracked files
//                                       included): nothing under the two crates, their runner scripts, verify/fixtures/ or the
//                                       Cargo files skips; only test files `tests/<x>.rs` runs those; only
//                                       lf-engine's looper.rs (with or without test files) runs LOOPER_TESTS and
//                                       those; else all

import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { changedSince } from '../verify/harness/probe-select.mjs';
import { cargoTest, defaultJobs } from './cargo-test.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const cwd = join(root, 'src-tauri');
const args = ['test', '-p', 'lf-engine', '-p', 'lf-rig', '--no-default-features'];

// lf-engine's test files that drive the looper (takes, dubs, the grid, sessions). A diff that touches only
// lf-engine's looper.rs runs these, not the slot, unit and synth binaries that dominate the whole run's time
// (scripts/cargo-test.mjs WEIGHTS); CI's whole round still runs every test on push. A renamed file fails the
// selection loudly, so the list cannot rot silently.
const LOOPER_SRC = 'src-tauri/crates/lf-engine/src/looper.rs';
const LOOPER_TESTS = [
  'actions', 'align', 'auto_record', 'click_grid', 'copy', 'count_in', 'dub_feedback', 'fade', 'first_take',
  'fixed_bars', 'gestures', 'golden_jam', 'jobs', 'later_arm', 'loop_end_stop', 'meter', 'mix_feed', 'multiply',
  'overdub_undo_reverse', 'phase_preserve', 'playback_edges', 'punch_out', 'punch_ramps', 'retake',
  'seam_continuity', 'session', 'take_chain', 'take_heard', 'toggles', 'trim',
];

const REACHES = /^(scripts\/(cargo|engine)-test\.mjs$|verify\/harness\/probe-select\.mjs$|src-tauri\/crates\/lf-(engine|rig)\/|verify\/fixtures\/|src-tauri\/(Cargo\.(toml|lock)|rust-toolchain|\.cargo\/)|\.cargo\/|rust-toolchain)/;

/**
 * What a change's files ask of the engine's tests: `null` to skip, else cargo test's extra arguments
 * (none: every test).
 * @param {string[]} files root-relative, `/`-separated
 * @returns {string[] | null}
 */
export function engineSelection(files) {
  const reached = files.filter((f) => REACHES.test(f) && !f.endsWith('.md'));
  if (reached.length === 0) return null;
  const tests = reached.map((f) => /^src-tauri\/crates\/(lf-engine|lf-rig)\/tests\/(\w+)\.rs$/.exec(f));
  const others = reached.filter((_, i) => !tests[i]);
  if (others.some((f) => f !== LOOPER_SRC)) return [];
  const live = tests.filter((m) => m && existsSync(join(root, m[0])));
  if (others.length) {
    for (const name of LOOPER_TESTS) {
      const path = `src-tauri/crates/lf-engine/tests/${name}.rs`;
      if (!existsSync(join(root, path))) throw new Error(`engine-test.mjs LOOPER_TESTS names ${path}, which is gone: update the list`);
      live.push([path, 'lf-engine', name]);
    }
  }
  if (live.length === 0) return null;
  return [...new Set(live.map((m) => m[1]))].flatMap((crate) => ['-p', crate]).concat([...new Set(live.map((m) => m[2]))].flatMap((t) => ['--test', t]));
}

/**
 * What `cargo --version`'s outcome means for the run: `skip` only when no cargo executable exists
 * (the spawn's ENOENT), `fail` for any other spawn error, a non-zero exit or a signal, else `run`.
 * @param {import('node:child_process').SpawnSyncReturns<string>} probe
 * @returns {{ verdict: 'run' | 'skip' | 'fail', why: string }}
 */
export function cargoPresence(probe) {
  if (probe.error) {
    const code = /** @type {NodeJS.ErrnoException} */ (probe.error).code;
    return { verdict: code === 'ENOENT' ? 'skip' : 'fail', why: probe.error.message };
  }
  if (probe.signal) return { verdict: 'fail', why: `cargo --version was killed by ${probe.signal}` };
  if (probe.status !== 0) return { verdict: 'fail', why: `cargo --version exited ${probe.status}: ${String(probe.stderr ?? '').trim()}` };
  return { verdict: 'run', why: String(probe.stdout ?? '').trim() };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const at = process.argv.indexOf('--changed');
  if (at >= 0) {
    const rev = process.argv[at + 1];
    const files = changedSince(rev);
    const extra = engineSelection(files);
    if (extra === null) {
      console.log(`  SKIP  test:engine --changed  (${files.length} changed file(s): none under lf-engine, lf-rig, verify/fixtures/ or the Cargo files, or only removed test files)`);
      process.exit(0);
    }
    if (extra.length) args.splice(1, 4, ...extra);
    console.log(`  test:engine --changed: ${files.length} changed file(s) reach ${extra.length ? 'only the test files below' : 'the whole engine: every test'}`);
  }
  const presence = cargoPresence(spawnSync('cargo', ['--version'], { cwd, encoding: 'utf8' }));
  if (presence.verdict === 'skip') {
    console.warn(`  SKIP  cargo ${args.join(' ')}  (no cargo on this machine: ${presence.why})`);
    process.exit(0);
  }
  if (presence.verdict === 'fail') {
    console.error(`  FAIL  cargo ${args.join(' ')}  (cargo is installed but does not start: ${presence.why})`);
    process.exit(1);
  }

  const jobs = defaultJobs();
  console.log(`  cargo ${args.join(' ')}  (${jobs} binaries at once)`);
  const started = Date.now();
  // A `--test` pick may be a rig whose tests are all `#[ignore]`d (tests/listen.rs): none passing is no failure there.
  const { code, out, passed } = await cargoTest(args.slice(1), { jobs, requirePass: !args.includes('--test') });
  const seconds = ((Date.now() - started) / 1000).toFixed(0);
  console.log(`  ${code === 0 ? 'PASS' : 'FAIL'}  cargo ${args.join(' ')}  ${seconds} s, ${passed} tests passed`);
  if (code !== 0) process.stderr.write(`${out.trim().slice(-4000)}\n`);
  process.exit(code === 0 ? 0 : 1);
}
