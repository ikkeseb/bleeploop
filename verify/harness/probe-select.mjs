// verify/harness/probe-select.mjs — what a change touches, for the `--changed` round a session runs while
// it builds: `changedSince` lists the files (verify/run-probes.mjs and scripts/engine-test.mjs read it),
// `selectProbes` picks the browser probes they reach. CI and a release still run every probe
// (`pnpm probe --ci`). Over the 442 commits from 2026-07 to 2026-12 that changed `src/`, the rule picked
// 456 of the 498 probes those commits had to edit alongside (92 %).
//
// The rule, per changed file:
// - shared ground (the runner, the harness, the engine fake, the app's entry and build config): every probe;
// - a probe file: that probe;
// - a file under `src/`: each probe whose text names the file's path (without its extension), its
//   directory, or its module name as an import path ends; a `.tsx` or `.css` file also reaches the
//   layout probes, which measure every screen.
// Anything else (Rust, docs, scripts) reaches no probe.

import { spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');

const EVERY = ['verify/harness/', 'verify/run-probes.mjs', 'package.json', 'pnpm-lock.yaml', 'vite.config.ts', 'src/params.ts',
  'index.html', 'tsconfig.json', 'src/main.tsx', 'src/app.tsx', 'src/env.d.ts', 'src/platform/host.web.ts',
  'src/platform/host.inert.ts', 'src/platform/index.ts'];
const LAYOUT = ['contact-sheet', 'layout-reachability', 'transport-auto-layout'];

const escape = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/**
 * The files changed since `rev` (default: the merge-base with the branch's upstream, else origin/dev, else HEAD), the
 * uncommitted and untracked ones included; root-relative, `/`-separated. Throws on a git error.
 * @param {string} [rev]
 * @returns {string[]}
 */
export function changedSince(rev) {
  const git = (...args) => {
    const r = spawnSync('git', args, { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    if (r.error || r.status !== 0) throw new Error(`git ${args.join(' ')}: ${(r.stderr || r.error?.message || '').trim()}`);
    return r.stdout.split('\n').filter(Boolean);
  };
  let base = rev;
  if (!base) {
    // The upstream's merge-base; a branch without one (a local worktree branch) measures from dev's.
    for (const ref of ['@{upstream}', 'origin/dev']) {
      try {
        base = git('merge-base', 'HEAD', ref)[0];
        break;
      } catch {}
    }
    base ??= 'HEAD';
  }
  return [...new Set([...git('diff', '--name-only', '--no-renames', base), ...git('ls-files', '--others', '--exclude-standard')])];
}

/**
 * @param {string[]} files changed paths, root-relative, `/`-separated
 * @param {Map<string, string>} probes probe name → its source text (the CI set: no `@no-ci` probe)
 * @returns {Map<string, string>} each picked probe → the changed file that reached it
 */
export function selectProbes(files, probes) {
  const picked = new Map();
  const pick = (name, file) => picked.has(name) || picked.set(name, file);
  for (const file of files) {
    if (EVERY.some((p) => (p.endsWith('/') ? file.startsWith(p) : file === p))) {
      for (const name of probes.keys()) pick(name, file);
      continue;
    }
    const probe = /^verify\/probes\/([^/]+)\.mjs$/.exec(file)?.[1];
    if (probe) {
      if (probes.has(probe)) pick(probe, file);
      continue;
    }
    if (!file.startsWith('src/') || file.endsWith('.md')) continue;
    const stem = file.replace(/\.(tsx?|css|mjs|js)$/, '');
    const dir = file.slice(0, file.lastIndexOf('/') + 1);
    const base = new RegExp(`[/'"\`]${escape(stem.slice(stem.lastIndexOf('/') + 1))}(\\.tsx?)?['"\`]`);
    for (const [name, text] of probes) {
      if (text.includes(stem) || (dir !== 'src/' && text.includes(dir)) || base.test(text)) pick(name, file);
    }
    if (/\.(tsx|css)$/.test(file)) for (const name of LAYOUT) if (probes.has(name)) pick(name, file);
  }
  return picked;
}
