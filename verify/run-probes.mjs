// verify/run-probes.mjs — run browser probes from verify/probes/ against a Vite server of their own.
//
//   pnpm probe <name> [<name> …] [probe args]   one or more probes; a single probe streams its output
//   pnpm probe --all                            every probe
//   pnpm probe --ci                             every probe without an `@no-ci <reason>` header line
//   pnpm probe --changed [<rev>]                the CI probes the files changed since <rev> reach (default:
//                                               the merge-base with the upstream, else origin/dev, else HEAD; uncommitted and
//                                               untracked files included; verify/harness/probe-select.mjs)
//   pnpm probe --list                           names, and the reason a probe stays out of CI
//   -j <n>                                      probes at once (default 1 for named probes, else 4)
//
// Starts Vite on a free port (no HMR, no watcher) and stops it afterwards; `--url=<server>` reuses a
// running one instead. Each probe runs as its own Node process with `--url`; it passes when it exits 0
// and printed a `=== RESULT: … passed ===` line. Output lands in logs/probes/<name>.log. The longest
// run first, by the last passing run's times (logs/probes/times.json, else the file's size), so a slow
// probe never starts last. Run side by side, a probe that fails runs once more alone and that verdict
// counts, and a probe whose header carries `@alone <reason>` runs alone before the others. Coverage and
// categories: verify/README.md.

import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { createServer as createNetServer } from 'node:net';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { changedSince, selectProbes } from './harness/probe-select.mjs';
import { runProbe } from './harness/run-probe.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const probesDir = join(here, 'probes');
const logDir = join(here, '..', 'logs', 'probes');
const TIMEOUT_MS = 15 * 60_000;

const all = readdirSync(probesDir).filter((f) => f.endsWith('.mjs')).map((f) => f.slice(0, -4)).sort();
const noCi = new Map();
const aloneNames = new Set();
for (const name of all) {
  const source = readFileSync(join(probesDir, `${name}.mjs`), 'utf8');
  const reason = source.match(/@no-ci\s+(.+)/)?.[1];
  if (reason) noCi.set(name, reason.replace(/\s*\*\/\s*$/, '').trim());
  if (/^\s*\*\s*@alone\s/m.test(source)) aloneNames.add(name);
}

const args = process.argv.slice(2);
/** `flag`'s value (the next argument unless it starts with `-`; '' without one), removed from `args`. */
const take = (flag) => {
  const at = args.indexOf(flag);
  if (at < 0) return undefined;
  const value = args[at + 1]?.startsWith('-') === false ? args[at + 1] : '';
  args.splice(at, value ? 2 : 1);
  return value;
};
const jobsArg = take('-j');
const changedRev = take('--changed');
const opts = new Set(args.filter((a) => a.startsWith('--') && !a.includes('=')));
const reuseUrl = args.find((a) => a.startsWith('--url='))?.slice(6);
const names = args.filter((a) => !a.startsWith('--'));
// Everything else (`--case=…`, `--headed`) passes through to the probes.
const passThrough = args.filter((a) => a.startsWith('--') && !a.startsWith('--url=') && !['--all', '--ci', '--list'].includes(a));

if (opts.has('--list')) {
  const pad = Math.max(...all.map((n) => n.length));
  for (const name of all) console.log(`  ${name.padEnd(pad)}  ${noCi.has(name) ? `no CI: ${noCi.get(name)}` : 'CI'}`);
  process.exit(0);
}

const unknown = names.filter((n) => !all.includes(n.replace(/\.mjs$/, '')));
if (unknown.length) {
  console.error(`unknown probe(s): ${unknown.join(', ')} — pnpm probe --list`);
  process.exit(1);
}
const ci = all.filter((n) => !noCi.has(n));
let selected = opts.has('--all') ? all : opts.has('--ci') ? ci : names.map((n) => n.replace(/\.mjs$/, ''));
if (changedRev !== undefined) {
  let files;
  try {
    files = changedSince(changedRev);
  } catch (e) {
    console.error(`probe --changed: ${e.message}`);
    process.exit(1);
  }
  const picked = selectProbes(files, new Map(ci.map((n) => [n, readFileSync(join(probesDir, `${n}.mjs`), 'utf8')])));
  const reasons = new Set(picked.values());
  console.log(`probe --changed: ${files.length} changed file(s) reach ${picked.size} of ${ci.length} CI probes`);
  if (reasons.size === 1 && picked.size === ci.length) console.log(`  every probe  (${[...reasons][0]})`);
  else for (const [name, file] of [...picked].sort()) console.log(`  pick  ${name}  (${file})`);
  if (picked.size === 0) process.exit(0);
  selected = [...picked.keys()];
}
const jobs = jobsArg === undefined ? (names.length ? 1 : 4) : Number(jobsArg);
if (selected.length === 0 || !(Number.isInteger(jobs) && jobs > 0)) {
  console.error('usage: pnpm probe <name…> | --all | --ci | --changed [<rev>] | --list   [-j <n>] [--url=<running server>]');
  process.exit(1);
}
if (opts.has('--ci')) for (const [name, reason] of noCi) console.log(`  SKIP  ${name}  (${reason})`);

const timesPath = join(logDir, 'times.json');
const times = existsSync(timesPath) ? JSON.parse(readFileSync(timesPath, 'utf8')) : {};
const weight = (n) => times[n] ?? statSync(join(probesDir, `${n}.mjs`)).size / 1000;
selected = [...selected].sort((a, b) => weight(b) - weight(a));

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = createNetServer();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

let vite;
let baseUrl = reuseUrl;
if (!baseUrl) {
  const { createServer } = await import('vite');
  const port = await freePort();
  vite = await createServer({
    logLevel: 'warn',
    server: { host: '127.0.0.1', port, strictPort: true, hmr: false, watch: null },
  });
  await vite.listen();
  baseUrl = `http://127.0.0.1:${port}`;
  console.log(`probe: Vite on ${baseUrl}`);
}

const sideBySide = Math.min(jobs, selected.length) > 1;
// A probe whose header carries `@alone <reason>` has timing bars that miss under its neighbours' load: run
// side by side, it runs first, alone, and the rest after it, side by side.
const alone = sideBySide ? selected.filter((n) => aloneNames.has(n)) : [];
const pass = selected.filter((n) => !alone.includes(n));
const passSideBySide = Math.min(jobs, pass.length) > 1;
const stream = selected.length === 1;
mkdirSync(logDir, { recursive: true });

async function run(name) {
  const row = await runProbe(join(probesDir, `${name}.mjs`), [`--url=${baseUrl}`, ...passThrough], { timeoutMs: TIMEOUT_MS, stream });
  writeFileSync(join(logDir, `${name}.log`), row.out);
  return { name, ...row };
}

const rows = [];
const started = Date.now();
/** Run `queue` with `width` probes at once, each row reported as it ends; `note` follows its time. */
async function runAll(queue, width, note = '') {
  let next = 0;
  const worker = async () => {
    while (next < queue.length) {
      const name = queue[next++];
      if (!stream && width === 1) process.stdout.write(`  …     ${name}\r`);
      const row = await run(name);
      rows.push(row);
      console.log(`  ${row.ok ? 'PASS' : 'FAIL'}  ${name}  ${row.seconds.toFixed(1)} s${note}${row.ok ? '' : row.timedOut ? '  (timed out)' : `  (exit ${row.code})`}`);
      if (!row.ok && !stream) process.stderr.write(`\n----- FAIL: ${name} -----\n${row.out.trim()}\n\n`);
    }
  };
  await Promise.all(Array.from({ length: Math.min(width, queue.length) }, worker));
}
try {
  await runAll(alone, 1, '  (alone, by its @alone line)');
  const firstSideBySide = rows.length;
  await runAll(pass, jobs);
  // The timing probes (frame budgets, sample counts) can miss under the load of their neighbours: a probe
  // that failed side by side runs once more alone, and only that run's verdict counts. A real defect fails
  // both; the summary names every probe that passed only alone.
  // The first run's log is kept above the second's, and on CI a probe that passed only alone is a warning
  // on the run's page.
  if (passSideBySide) {
    for (const [i, row] of rows.entries()) {
      if (row.ok || i < firstSideBySide) continue;
      const again = await run(row.name);
      writeFileSync(join(logDir, `${row.name}.log`), `${row.out}\n----- run again alone -----\n${again.out}`);
      console.log(`  ${again.ok ? 'PASS' : 'FAIL'}  ${row.name}  ${again.seconds.toFixed(1)} s  (alone, after failing side by side)`);
      if (!again.ok) process.stderr.write(`\n----- FAIL alone: ${row.name} -----\n${again.out.trim()}\n\n`);
      else if (process.env.GITHUB_ACTIONS) console.log(`::warning title=probe ${row.name}::failed side by side, passed alone (logs/probes/${row.name}.log)`);
      rows[i] = { ...again, retried: true };
    }
  }
} finally {
  await vite?.close();
}

// A failed run's time says nothing about the probe's length, and a probe argument may change it.
for (const r of rows) if (r.ok && !passThrough.length) times[r.name] = Math.round(r.seconds);
writeFileSync(timesPath, `${JSON.stringify(times, null, 1)}\n`);

const failed = rows.filter((r) => !r.ok);
const retried = rows.filter((r) => r.ok && r.retried).map((r) => r.name);
const total = rows.reduce((s, r) => s + r.seconds, 0);
const wall = (Date.now() - started) / 1000;
console.log(`\n=== ${rows.length - failed.length}/${rows.length} probes passed in ${wall.toFixed(0)} s (${total.toFixed(0)} s of probe time, ${jobs} at once)${retried.length ? `; passed only alone: ${retried.join(', ')}` : ''}${failed.length ? `; FAILED: ${failed.map((r) => r.name).join(', ')}` : ''} ===`);
process.exit(failed.length === 0 ? 0 : 1);
