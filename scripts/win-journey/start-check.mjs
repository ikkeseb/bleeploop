// scripts/win-journey/start-check.mjs: the start file alone, on invented data folders and with a stand-in for the
// trial exe, so that a whole copy can be compared before anything uses it. Exits 1 when a case fails.
//
//   node scripts/win-journey/start-check.mjs [--out=<folder>]

import { spawn, spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { desktopShot, hashTree, ps, sleep, treeDiff } from './app.mjs';
import { browsers, doubleClick, trialFolder, START, TEXTS } from './start-folder.mjs';

const out = resolve(process.argv.find((a) => a.startsWith('--out='))?.slice(6) ?? 'out-start');
mkdirSync(out, { recursive: true });
const root = mkdtempSync(join(tmpdir(), 'start-check '));
const folder = trialFolder(join(root, 'BleepLoop \u017elu\u0165 & 100% (1)'), join(process.env.SystemRoot, 'System32', 'whoami.exe'));
let failed = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failed++;
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail === '' ? '' : `: ${detail}`}`);
};

/** A player's saved folder, as far as a copy cares: nesting, a long path, an empty file and folder, a read-only file. */
function world(name, saved = true) {
  const local = join(root, name);
  const dir = join(local, 'com.bleeploop.app');
  mkdirSync(local);
  if (!saved) return local;
  const deep = join(dir, 'EBWebView', ...Array.from({ length: 6 }, (_, i) => `${i}`.repeat(40)));
  for (const d of [join(dir, 'tones'), join(dir, 'empty'), deep]) mkdirSync(d, { recursive: true });
  writeFileSync(join(dir, 'rig.json'), '{"rig":"this one"}');
  writeFileSync(join(dir, 'none'), '');
  writeFileSync(join(dir, 'tones', '\u017elu\u0165 [1].tone'), Buffer.alloc(3_000_000, 7));
  writeFileSync(join(deep, 'x'.repeat(60)), 'deep');
  ps(`(Get-Item -LiteralPath '${join(dir, 'none')}').IsReadOnly = $true`);
  return local;
}
/** Run the start file with nobody at its keyboard: what it said, and its exit code. */
function run(local, from = folder) {
  const t0 = Date.now();
  // A runner may allow every script; a player's Windows allows none.
  const env = { ...process.env, LOCALAPPDATA: local, PSExecutionPolicyPreference: 'Restricted' };
  const r = spawnSync('cmd.exe', ['/d', '/s', '/c', `""${join(from, START)}""`], { env, cwd: process.env.SystemRoot, windowsVerbatimArguments: true, input: '', encoding: 'utf8', timeout: 120_000 });
  const said = `${r.stdout}${r.stderr}`.trim();
  console.log(`     [exit ${r.status}, ${Date.now() - t0} ms] ${said.replace(/\s*\n\s*/g, ' | ')}`);
  return { code: r.status, said };
}
const paths = (local) => ['com.bleeploop.app', 'com.bleeploop.trial', 'com.bleeploop.trial.kopi'].map((d) => join(local, d));
/** Every folder's and file's attributes and write time, which a hash does not see. */
const marks = (dir) => ps(`Get-ChildItem -LiteralPath '${dir}' -Recurse -Force | Where-Object { $_.FullName.Length -lt 250 } | ForEach-Object { "$($_.FullName) $($_.Attributes) $($_.LastWriteTimeUtc.Ticks)" }; exit 0`);

{
  const local = world('first');
  const [app, trial, half] = paths(local);
  const [hash, mark] = [hashTree(app), marks(app)];
  const r = run(local);
  check('a first start makes the copy', r.code === 0 && existsSync(trial) && !existsSync(half));
  check('  the copy is whole', treeDiff(hash, hashTree(trial)).length === 0 && existsSync(join(trial, 'empty')), treeDiff(hash, hashTree(trial)).join(', '));
  check('  the saved folder is untouched', treeDiff(hash, hashTree(app)).length === 0 && marks(app) === mark);
  check('  its texts arrive with their letters', r.said.includes(TEXTS.copying) && r.said.includes(TEXTS.leave));
  await sleep(2000);
  const page = browsers();
  check('  the page opens', /Read(%20| )(%C5%BE|\u017e)lu/i.test(page), page);
  writeFileSync(join(trial, 'rig.json'), 'used');
  const again = run(local);
  check('a second start copies nothing', again.code === 0 && again.said === '' && hashTree(trial)['rig.json'] !== hash['rig.json']);
}
{
  const local = world('half');
  const [app, trial, half] = paths(local);
  cpSync(app, half, { recursive: true });
  mkdirSync(join(half, 'left over'));
  writeFileSync(join(half, 'left over', 'x'), 'x');
  // The same size and time as the real one, other bytes: what a copy cut short can look like.
  writeFileSync(join(half, 'rig.json'), Buffer.alloc(statSync(join(app, 'rig.json')).size));
  ps(`(Get-Item -LiteralPath '${join(half, 'rig.json')}').LastWriteTimeUtc = (Get-Item -LiteralPath '${join(app, 'rig.json')}').LastWriteTimeUtc`);
  const r = run(local);
  const d = treeDiff(hashTree(app), hashTree(trial));
  check('a half copy is made anew', r.code === 0 && !existsSync(half) && d.length === 0, d.join(', '));
}
{
  const local = world('held');
  const [app, trial] = paths(local);
  const file = join(app, 'rig.json');
  const holder = spawn('powershell.exe', ['-NoProfile', '-Command', `$f = [IO.File]::Open('${file}', 'Open', 'ReadWrite', 'None'); 'held'; Start-Sleep 60`], { stdio: ['ignore', 'pipe', 'ignore'] });
  await new Promise((r) => holder.stdout.once('data', r));
  const r = run(local);
  check('a file it cannot read: no trial, and it says so', r.code === 1 && r.said.includes(TEXTS.broken.split('{0}')[0]) && !existsSync(trial));
  holder.kill();
  await sleep(1000);
  const after = run(local);
  check('  and the next try succeeds', after.code === 0 && treeDiff(hashTree(app), hashTree(trial)).length === 0);
}
{
  const local = world('nothing', false);
  const r = run(local);
  check('nothing saved: it says so and makes nothing', r.code === 1 && r.said.includes(TEXTS.nothing) && readdirSync(local).length === 0);
}
{
  const local = world('no-exe');
  const bare = trialFolder(join(root, 'bare'), null);
  const r = run(local, bare);
  check('no exe beside it: it says so and copies nothing', r.code === 1 && r.said.includes(TEXTS.noExe) && !existsSync(paths(local)[1]));
}
{
  // Two impatient double-clicks: one copy, both windows gone.
  const local = world('twice');
  const [app, trial, half] = paths(local);
  const pids = [doubleClick(folder, { LOCALAPPDATA: local }), doubleClick(folder, { LOCALAPPDATA: local })];
  let left = pids;
  for (let i = 0; i < 60 && left.length; i++) {
    await sleep(500);
    left = pids.filter((p) => ps(`@(Get-Process -Id ${p} -ErrorAction SilentlyContinue).Count`) !== '0');
  }
  check('two starts at once: one whole copy, both windows close', !left.length && !existsSync(half) && treeDiff(hashTree(app), hashTree(trial)).length === 0);
}
{
  // The window as a player meets it, kept open by its question.
  const local = world('window', false);
  const pid = doubleClick(folder, { LOCALAPPDATA: local });
  await sleep(8000);
  desktopShot(join(out, 'start-window.png'));
  check('a refusal keeps its window open', ps(`@(Get-Process -Id ${pid} -ErrorAction SilentlyContinue).Count`) === '1');
  spawnSync('taskkill', ['/T', '/F', '/PID', String(pid)]);
}
try {
  rmSync(root, { recursive: true, force: true });
} catch (e) {
  console.log(`     left ${root}: ${e.message}`);
}
console.log(failed ? `${failed} failed` : 'all held');
process.exit(failed ? 1 : 0);
