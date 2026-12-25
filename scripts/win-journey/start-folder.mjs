// scripts/win-journey/start-folder.mjs: the folder a player gets (the start file, the exe and a page to read), and the
// double-click on it. Its texts carry letters that neither codepage 437 nor 1252 has all of.

import { copyFileSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { ps } from './app.mjs';
import { makeStart } from './start/make.mjs';

const odd = (text) => `${text} \u00e9\u00f1\u00df \u017e\u0165 \u00ab\u00bb '\u2019`;
export const START = 'Start \u017elu\u0165.cmd';
export const PAGE = 'Read \u017elu\u0165.html';
export const TEXTS = {
  page: PAGE,
  open: odd('BleepLoop is open.'),
  noExe: odd('No exe.'),
  nothing: odd('Nothing saved.'),
  copying: odd('Copying.'),
  leave: odd('Leave this window open.'),
  full: `{0} ${odd('is full.')}`,
  broken: `Not whole: robocopy {0} ${odd('')}`,
  refused: 'Would not start: {0}',
  failed: 'Something went wrong: {0}',
  enter: odd('Press Enter'),
};

/** Lay out `folder` with `exe` as the trial build (none: without it). */
export function trialFolder(folder, exe) {
  mkdirSync(folder, { recursive: true });
  makeStart({ file: START, ...TEXTS }, folder);
  if (exe) copyFileSync(exe, join(folder, 'BleepLoop Trial.exe'));
  writeFileSync(join(folder, PAGE), '<!doctype html><meta charset="utf-8"><title>Read me</title><p>A page to read.</p>');
  return folder;
}

/** Open the start file through the shell, as Explorer does, from another folder. Returns its window's process. */
export function doubleClick(folder, env = {}) {
  return Number(ps(`(Start-Process -FilePath '${join(folder, START)}' -WorkingDirectory $env:SystemRoot -PassThru).Id`, { PSExecutionPolicyPreference: 'Restricted', ...env }));
}

/** The browsers that run, a line each: process id and command line, which names the page it was opened with. */
export function browsers() {
  return ps(`Get-CimInstance Win32_Process | Where-Object { $_.Name -in 'msedge.exe', 'chrome.exe', 'firefox.exe' -and $_.CommandLine -notmatch '--type=' } | ForEach-Object { "$($_.ProcessId) $($_.CommandLine)" }`);
}
