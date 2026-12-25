// scripts/win-journey/app.mjs: one BleepLoop exe on its own data folder, driven over CDP the way
// scripts/release-smoke.mjs does it, for both the released v0.10.0 (fixed slots) and the chain build.

import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { basename, join, relative } from 'node:path';
import { chromium } from 'playwright';

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export function ps(script, env = {}) {
  const encoded = Buffer.from(`$ProgressPreference = 'SilentlyContinue'\ntry { [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false } catch { }\n${script}`, 'utf16le').toString('base64');
  return execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-EncodedCommand', encoded], { encoding: 'utf8', env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

/** Every file under `dir`: its path below it, size and sha256 (`held`: a running app has it locked). */
export function hashTree(dir, skip = '') {
  const out = {};
  const walk = (d) => {
    for (const e of readdirSync(d, { withFileTypes: true })) {
      const p = join(d, e.name);
      if (e.isDirectory()) {
        if (e.name !== skip) walk(p);
        continue;
      }
      let sha = 'held';
      try {
        sha = createHash('sha256').update(readFileSync(p)).digest('hex').slice(0, 16);
      } catch (err) {
        if (err.code !== 'EBUSY') throw err;
      }
      out[relative(dir, p).replaceAll('\\', '/')] = `${statSync(p).size} ${sha}`;
    }
  };
  if (existsSync(dir)) walk(dir);
  return out;
}
export function treeDiff(a, b) {
  const keys = [...new Set([...Object.keys(a), ...Object.keys(b)])].sort();
  return keys.filter((k) => a[k] !== b[k]).map((k) => (!(k in a) ? `new ${k}` : !(k in b) ? `gone ${k}` : `changed ${k}`));
}

/** The whole desktop: what a player sees, a plugin's own window included. */
export function desktopShot(file) {
  return ps(`Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$b = [System.Windows.Forms.SystemInformation]::VirtualScreen
$bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($b.Left, $b.Top, 0, 0, $bmp.Size)
$bmp.Save('${file}', [System.Drawing.Imaging.ImageFormat]::Png)`);
}

const alive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

export class App {
  /** @param {{ name: string, exe: string, id: string, port: number, out: string, chain: boolean, start?: (env: Record<string, string>) => number }} o
   * `start` opens the exe the way a player does and returns that window's process. */
  constructor(o) {
    Object.assign(this, o);
    this.profile = join(process.env.LOCALAPPDATA, this.id);
    this.logFile = join(this.profile, 'logs', 'bleeploop.log');
    this.shots = 0;
  }

  async launch() {
    this.logStart = existsSync(this.logFile) ? statSync(this.logFile).size : 0;
    const t0 = Date.now();
    const env = { WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${this.port}` };
    if (this.start) {
      const opened = this.start(env);
      this.pid = 0;
      const find = `Get-CimInstance Win32_Process -Filter "Name='${basename(this.exe)}'" | Where-Object { $_.ExecutablePath -eq '${this.exe}' } | Select-Object -First 1 -ExpandProperty ProcessId`;
      for (let i = 0; i < 180 && !this.pid; i++) {
        this.pid = Number(ps(find));
        if (!this.pid) await sleep(1000);
      }
      // A first start's copy brings the released app's log along: only what comes after it is this app's.
      const copied = this.logFile.replace(this.id, 'com.bleeploop.app');
      if (!this.logStart && existsSync(copied)) this.logStart = statSync(copied).size;
      if (!this.pid) throw Error(`${this.name}: the start file started nothing in ${Date.now() - t0} ms`);
      this.startMs = Date.now() - t0;
      await sleep(3000);
      this.startWindow = alive(opened) ? 'still open' : 'closed by itself';
    } else {
      const child = spawn(this.exe, [], { env: { ...process.env, ...env }, detached: true, stdio: 'ignore' });
      child.unref();
      this.pid = child.pid;
    }
    let version = null;
    for (let i = 0; i < 180 && !version && alive(this.pid); i++) {
      version = await fetch(`http://127.0.0.1:${this.port}/json/version`, { signal: AbortSignal.timeout(1000) }).then((r) => (r.ok ? r.json() : null)).catch(() => null);
      if (!version) await sleep(500);
    }
    const args = ps(`Get-CimInstance Win32_Process -Filter "ParentProcessId=${this.pid} AND Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -notmatch '--type=' } | Select-Object -First 1 -ExpandProperty CommandLine`);
    if (!version) throw Error(`${this.name}: no CDP answer in ${Date.now() - t0} ms (the app ${alive(this.pid) ? 'runs' : 'exited'}); webview2 ${args}`);
    this.browser = await chromium.connectOverCDP(`http://127.0.0.1:${this.port}`);
    this.page = null;
    for (let i = 0; i < 60 && !this.page; i++) {
      this.page = this.browser.contexts().flatMap((c) => c.pages()).find((p) => p.url().startsWith('http')) ?? null;
      if (!this.page) await sleep(250);
    }
    if (!this.page) throw Error(`${this.name}: CDP shows no page`);
    this.page.setDefaultTimeout(15_000);
    this.pageErrors = [];
    this.dialogs = [];
    this.page.on('dialog', (d) => {
      this.dialogs.push(`${d.type()}: ${d.message()}`);
      void d.accept();
    });
    const cdp = await this.page.context().newCDPSession(this.page);
    cdp.on('Runtime.exceptionThrown', ({ exceptionDetails: d }) => this.pageErrors.push(`uncaught: ${d.exception?.description ?? d.text}`));
    cdp.on('Runtime.consoleAPICalled', ({ type, args }) => {
      if (type === 'error') this.pageErrors.push(`console.error: ${args.map((x) => x.value ?? x.description ?? '').join(' ')}`);
    });
    cdp.on('Log.entryAdded', ({ entry }) => {
      if (entry.level === 'error') this.pageErrors.push(`log/${entry.source}: ${entry.text}`);
    });
    await cdp.send('Log.enable');
    await cdp.send('Runtime.enable');
    await this.page.waitForFunction(() => document.querySelectorAll('.lp-lane').length === 5, undefined, { timeout: 60_000 });
    // Every toast the page ever shows, however briefly.
    await this.page.evaluate(() => {
      const w = /** @type {any} */ (window);
      w.__toasts = [];
      const look = () => {
        for (const t of document.querySelectorAll('.toast')) {
          const text = /** @type {HTMLElement} */ (t).innerText.replace(/\s+/g, ' ').trim();
          if (!w.__toasts.includes(text)) w.__toasts.push(text);
        }
      };
      look();
      setInterval(look, 100);
      // Every stretch the page answered nothing: a press or a drawing would have waited that long.
      w.__stalls = [];
      let last = performance.now();
      setInterval(() => {
        const now = performance.now();
        if (now - last > 400) w.__stalls.push(Math.round(now - last));
        last = now;
      }, 50);
    });
    const by = this.start ? `the start file ran the exe after ${this.startMs} ms, its window ${this.startWindow}; ` : '';
    return `${by}${version.Browser}, up in ${Date.now() - t0} ms, data folder ${args.match(/--user-data-dir="?([^"]*?)"? --/)?.[1] ?? args.slice(0, 300)}`;
  }

  log() {
    if (!existsSync(this.logFile)) return [];
    const buf = readFileSync(this.logFile);
    return buf.subarray(buf.length < this.logStart ? 0 : this.logStart).toString('utf8').split(/\r?\n/).filter(Boolean);
  }
  async waitLog(re, seconds) {
    for (let i = 0; i < seconds * 4; i++) {
      const hit = this.log().find((l) => re.test(l));
      if (hit) return hit;
      await sleep(250);
    }
    return null;
  }
  badLog() {
    return this.log().filter((l) => /\]\[(ERROR|WARN)\]/.test(l));
  }
  glitches() {
    return this.log().filter((l) => /audio glitch/.test(l)).length;
  }
  toasts() {
    return this.page.evaluate(() => /** @type {any} */ (window).__toasts ?? []);
  }

  /** The page's stalls in ms since the last call. */
  stalls() {
    return this.page.evaluate(() => /** @type {any} */ (window).__stalls.splice(0));
  }

  async shot(label) {
    const file = join(this.out, `${String(++App.n).padStart(2, '0')}-${this.name}-${label}.png`);
    await this.page.screenshot({ path: file }).catch((e) => console.log(`  no screenshot: ${e.message}`));
    return file;
  }
  desktop(label) {
    const file = join(this.out, `${String(++App.n).padStart(2, '0')}-${this.name}-${label}-desktop.png`);
    try {
      desktopShot(file);
    } catch (e) {
      console.log(`  no desktop shot: ${String(e.message).slice(0, 200)}`);
    }
  }

  btn(label) {
    return this.page.locator(`button[aria-label="${label}"]`);
  }
  async pressed(label) {
    return (await this.btn(label).getAttribute('aria-pressed')) === 'true';
  }
  async setPressed(label, on) {
    if ((await this.pressed(label)) !== on) await this.btn(label).click();
    await this.page.waitForFunction(([l, v]) => document.querySelector(`button[aria-label="${l}"]`)?.getAttribute('aria-pressed') === v, [label, String(on)], { timeout: 10_000 });
  }
  /** Show a slot's line where the row folds one. */
  async showSlot(letter) {
    const fold = this.page.locator(`button[aria-label^="Show slot ${letter}"]`);
    if (await fold.count()) await fold.click();
    await sleep(200);
  }
  async setRange(locator, value) {
    await locator.focus();
    await locator.fill(String(value));
    await sleep(150);
  }
  /** The plugin in a slot, its first parameters as its own controls show them. */
  async params(letter, keepOpen = false) {
    await this.showSlot(letter);
    const slot = letter === 'A' ? 0 : 1;
    let box = this.page.locator(`#slot-${slot}-params input[type="range"]`);
    if (this.chain) {
      const name = this.page.locator(`.slot--${letter.toLowerCase()} .unit[data-kind="plugin"] .unit__name`).first();
      if (!(await name.count())) return null;
      await name.click();
      await sleep(1200);
      box = this.page.locator('.infx-pop:visible input[type="range"]');
    } else if (!(await box.count())) return null;
    const got = await box.evaluateAll((xs) => Object.fromEntries(xs.map((x) => [x.getAttribute('aria-label'), Number(/** @type {HTMLInputElement} */ (x).value)])));
    if (this.chain && !keepOpen) await this.escape();
    return got;
  }
  escape() {
    return this.page.keyboard.press('Escape');
  }

  // ── audio settings ────────────────────────────────────────────────────────────────────────────
  async openSettings() {
    if (!(await this.page.locator('#lf-audio-popover').isVisible())) await this.page.locator('button.tool--gear').click();
    await this.page.locator('#lf-audio-popover').waitFor({ state: 'visible' });
  }
  async closeSettings() {
    await this.escape();
    await this.page.locator('#lf-audio-popover').waitFor({ state: 'hidden' });
  }
  async devices() {
    await this.openSettings();
    const read = (label) =>
      this.page.evaluate((l) => {
        const s = /** @type {HTMLSelectElement | null} */ (document.querySelector(`select[aria-label="${l}"]`));
        return s && { value: s.value, shown: s.selectedOptions[0]?.textContent ?? null, options: [...s.options].map((o) => ({ value: o.value, text: o.textContent })) };
      }, label);
    const d = { input: await read('Audio input device'), output: await read('Output device'), rate: await read('Sample rate'), buffer: await read('Buffer size in frames') };
    d.engine = await this.page.evaluate(
      () => [...document.querySelectorAll('.audio-settings__diag-row')].map((r) => `${r.querySelector('span')?.textContent}: ${r.querySelector('b')?.textContent}`),
    );
    await this.closeSettings();
    return d;
  }

  // ── the looper ────────────────────────────────────────────────────────────────────────────────
  lanes() {
    return this.page.evaluate(() => [...document.querySelectorAll('.lp-lane')].map((l) => /** @type {HTMLElement} */ (l).dataset.state));
  }
  async waitLane(i, state, ms = 30_000) {
    await this.page.waitForFunction(([n, s]) => /** @type {HTMLElement | undefined} */ (document.querySelectorAll('.lp-lane')[/** @type {number} */ (n)])?.dataset.state === s, [i, state], { timeout: ms });
  }
  /** A take on lane `i`. The runner's virtual devices drop blocks now and then, and the app then refuses the
   * take rather than keep a hole in it: press again, as its toast says. Returns the presses it took. */
  async record(i, ms = 30_000) {
    for (let n = 1; n <= 20; n++) {
      await this.page.locator('.lp-lane').nth(i).locator('.lp-core').click();
      const end = Date.now() + ms;
      let left = false;
      while (Date.now() < end) {
        const s = (await this.lanes())[i];
        if (s === 'play') return n;
        if (s !== 'empty') left = true;
        else if (left) break;
        await sleep(100);
      }
      await sleep(500);
    }
    throw Error(`track ${i + 1} kept no take in 20 presses`);
  }
  async clearLane(i) {
    await this.btn(`Track ${i + 1} clear`).click();
    await this.btn(`Track ${i + 1} clear, press again to confirm`).click();
    await this.waitLane(i, 'empty');
  }
  /** Slot A's ECHO and REVERB on or off. */
  async effects(on) {
    await this.showSlot('A');
    if (this.chain) {
      for (const n of ['ECHO', 'REVERB']) {
        const lamp = this.page.locator(`.slot--a button[aria-label="${n} on"]`);
        if ((await lamp.getAttribute('aria-pressed')) !== String(on)) await lamp.click();
      }
    } else {
      const fold = this.btn('Input effects');
      const folded = (await fold.count()) > 0;
      if (folded) await fold.click();
      for (const n of ['Input echo', 'Input reverb']) await this.setPressed(n, on);
      if (folded) await this.escape();
    }
    await sleep(500);
  }
  async fixedOneBar() {
    await this.setPressed('Fixed take length', true);
    const key = this.btn('Fixed take length');
    for (let k = 0; k < 40; k++) {
      const bars = Number.parseInt((await key.locator('.k-key__v').textContent()) ?? '', 10);
      if (bars === 1) break;
      await key.press(bars > 1 ? 'ArrowDown' : 'ArrowUp');
    }
    await this.page.evaluate(() => /** @type {HTMLElement | null} */ (document.activeElement)?.blur());
  }
  async exportTo(file) {
    const { copyFileSync, rmSync } = await import('node:fs');
    const t0 = Date.now();
    await this.btn('Export loops as a zip of WAV files').click();
    // Read inside the page: a toast can be gone again before a second call from here reaches it.
    const got = await this.page.waitForFunction(() => {
      const t = [...document.querySelectorAll('.toast')].find((x) => /Exported |Could not export/.test(x.textContent ?? ''));
      if (!t) return null;
      const r = { said: /** @type {HTMLElement} */ (t).innerText.replace(/\s+/g, ' '), detail: t.querySelector('.toast__detail')?.textContent ?? '' };
      /** @type {HTMLElement | null} */ (t.querySelector('.toast__close'))?.click();
      return r;
    }, undefined, { timeout: 150_000, polling: 100 });
    const { said, detail } = /** @type {{ said: string, detail: string }} */ (await got.jsonValue());
    const path = (detail.split('as WAV. ')[1] ?? '').trim();
    if (!said.includes('Exported ') || !existsSync(path)) throw Error(`export: ${said}`);
    copyFileSync(path, file);
    rmSync(path);
    return `${Date.now() - t0} ms, stalls ${JSON.stringify(await this.stalls())}: ${said}`;
  }

  // ── what the player sees ──────────────────────────────────────────────────────────────────────
  /** The rig as the page draws it, its stored keys, the saved jam and the files behind it. */
  async snap() {
    const page = this.page;
    const s = { slots: {} };
    for (const letter of ['A', 'B']) {
      await this.showSlot(letter);
      const slot = await page.evaluate(
        ([l, chain]) => {
          const el = document.querySelector(`.slot--${String(l).toLowerCase()}`);
          const val = (sel) => {
            const x = /** @type {any} */ (el?.querySelector(sel));
            return x ? (x.selectedOptions ? (x.selectedOptions[0]?.textContent ?? x.value) : x.value) : null;
          };
          const vol = el?.querySelector('.slot__vbar');
          return {
            source: chain ? undefined : val('.slot__source'),
            text: chain ? undefined : [...(el?.querySelectorAll('.plate') ?? [])].map((p) => /** @type {HTMLElement} */ (p).innerText.replace(/\s+/g, ' ').trim().slice(0, 60)),
            units: chain
              ? [...(el?.querySelectorAll('.unit') ?? [])].map((u) => ({
                  label: u.getAttribute('aria-label'),
                  state: /** @type {HTMLElement} */ (u).dataset.state,
                  on: u.querySelector('.plate__lamp')?.getAttribute('aria-pressed'),
                }))
              : undefined,
            input: val('.slot__in'),
            live: el?.querySelector('.slot__live')?.getAttribute('aria-pressed') ?? null,
            level: vol ? `${/** @type {HTMLInputElement} */ (vol).value} (${vol.getAttribute('aria-valuetext')})` : null,
            errors: [...(el?.querySelectorAll('.pc__err') ?? [])].map((e) => e.textContent),
          };
        },
        [letter, this.chain],
      );
      s.slots[letter] = slot;
    }
    s.page = await page.evaluate(() => ({
      master: document.querySelector('[aria-label="Master volume"]')?.getAttribute('aria-valuenow'),
      bpm: document.querySelector('[aria-label*=" BPM"]')?.getAttribute('aria-label'),
      lanes: [...document.querySelectorAll('.lp-lane')].map((l, i) => `${/** @type {HTMLElement} */ (l).dataset.state} vol ${/** @type {any} */ (l.querySelector(`[aria-label="Track ${i + 1} volume"]`))?.value ?? '?'}`),
      modes: ['Metronome click', 'Fixed take length', 'Retake', 'Auto record', 'Stop playing loops at loop end'].map((n) => `${n}: ${document.querySelector(`button[aria-label="${n}"]`)?.getAttribute('aria-pressed')} ${document.querySelector(`button[aria-label="${n}"] .k-key__v`)?.textContent ?? ''}`.trim()),
      toasts: /** @type {any} */ (window).__toasts,
      storage: Object.fromEntries(Object.keys(localStorage).sort().map((k) => [k, localStorage.getItem(k)])),
    }));
    s.jam = await page.evaluate(async () => {
      const names = (await indexedDB.databases()).map((d) => d.name);
      if (!names.includes('bleeploop')) return { names };
      const db = await new Promise((ok, no) => {
        const r = indexedDB.open('bleeploop');
        r.onsuccess = () => ok(r.result);
        r.onerror = () => no(r.error);
      });
      const out = {};
      const store = /** @type {IDBDatabase} */ (db).transaction('recovery').objectStore('recovery');
      const all = (req) => new Promise((ok, no) => ((req.onsuccess = () => ok(req.result)), (req.onerror = () => no(req.error))));
      const [keys, values] = await Promise.all([all(store.getAllKeys()), all(store.getAll())]);
      for (const [i, k] of keys.entries()) {
        const v = values[i];
        const bytes = v?.bytes ? new Uint8Array(v.bytes) : null;
        const sha = bytes ? [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))].slice(0, 8).map((b) => b.toString(16).padStart(2, '0')).join('') : null;
        out[String(k)] = { size: bytes?.length ?? null, sha, ...Object.fromEntries(Object.entries(v ?? {}).filter(([n]) => n !== 'bytes').map(([n, x]) => [n, String(x).slice(0, 80)])) };
      }
      /** @type {IDBDatabase} */ (db).close();
      return { names, records: out };
    }).catch((e) => ({ error: String(e) }));
    s.tones = tones(join(this.profile, 'tones'));
    const rig = join(this.profile, 'rig.json');
    if (existsSync(rig)) s.rig = JSON.parse(readFileSync(rig, 'utf8'));
    s.update = { log: this.log().filter((l) => /\[update\]/.test(l)).map((l) => l.slice(l.indexOf('[update]'))), offered: await page.locator('button[aria-controls="lf-update-popover"]').count() };
    s.badLog = this.badLog();
    s.glitches = this.glitches();
    s.pageErrors = [...this.pageErrors];
    return s;
  }

  // ── close ─────────────────────────────────────────────────────────────────────────────────────
  /** Close it as the window's X does and wait until nothing holds its folder. */
  async close() {
    const t0 = Date.now();
    // WM_CLOSE to the app's own window: with a plugin's window open, the process's "main window" is that one.
    const sent = ps(`Add-Type -TypeDefinition @"
using System; using System.Runtime.InteropServices;
public static class Wj {
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
}
"@
$h = [Wj]::FindWindowW('BleepLoopMainWindow', [NullString]::Value)
$owner = [uint32]0
[Wj]::GetWindowThreadProcessId($h, [ref]$owner) | Out-Null
if ($owner -eq ${this.pid}) { [Wj]::PostMessageW($h, 16, [IntPtr]::Zero, [IntPtr]::Zero) } else { "window $h belongs to $owner" }`);
    while (alive(this.pid) && Date.now() - t0 < 60_000) await sleep(200);
    const ms = Date.now() - t0;
    const hung = alive(this.pid);
    if (hung) {
      this.desktop('hung-at-close');
      execFileSync('taskkill', ['/T', '/F', '/PID', String(this.pid)], { stdio: 'ignore' });
    }
    await this.browser?.close().catch(() => {});
    let held = '1';
    for (let i = 0; i < 60 && held !== '0'; i++) {
      held = ps(`@(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -match '${this.id.replaceAll('.', '\\.')}' }).Count`);
      if (held !== '0') await sleep(500);
    }
    await sleep(1000);
    return { sent, ms, hung, dialogs: this.dialogs, webviewsLeft: held, bad: this.badLog(), glitches: this.glitches(), last: this.log().slice(-3) };
  }
}
App.n = 0;

/** Each tone file: its plugin and, for the amp, its values. The file: MAGIC, version u16, four length-prefixed
 * strings (format, path, id, name), the length-prefixed state, FNV-1a 64 (src-tauri/src/host/tone.rs). */
export function tones(dir) {
  if (!existsSync(dir)) return {};
  const out = {};
  for (const name of readdirSync(dir).sort()) {
    const b = readFileSync(join(dir, name));
    const short = createHash('sha256').update(b).digest('hex').slice(0, 12);
    try {
      let at = 6;
      const field = () => {
        const n = b.readUInt32LE(at);
        at += 4 + n;
        return b.subarray(at - n, at);
      };
      const [format, , id] = [field(), field(), field(), field()].map(String);
      const state = field();
      out[name] = { sha: short, plugin: `${format} ${id}`, state: state.length, ...(id === 'dev.bleeploop.amp' ? { hex: state.toString('hex').slice(0, 400) } : {}) };
    } catch {
      out[name] = { sha: short, size: b.length };
    }
  }
  return out;
}

// ── sound: the stems of an export ────────────────────────────────────────────────────────────────
import { inflateRawSync } from 'node:zlib';

export function unzip(file) {
  const b = readFileSync(file);
  let e = b.length - 22;
  while (b.readUInt32LE(e) !== 0x06054b50) e--;
  const out = {};
  let at = b.readUInt32LE(e + 16);
  for (let n = b.readUInt16LE(e + 10); n > 0; n--) {
    const method = b.readUInt16LE(at + 10);
    const size = b.readUInt32LE(at + 20);
    const [nl, xl, cl] = [28, 30, 32].map((o) => b.readUInt16LE(at + o));
    const local = b.readUInt32LE(at + 42);
    const name = b.subarray(at + 46, at + 46 + nl).toString();
    const from = local + 30 + b.readUInt16LE(local + 26) + b.readUInt16LE(local + 28);
    const raw = b.subarray(from, from + size);
    out[name] = method === 8 ? inflateRawSync(raw) : raw;
    at += 46 + nl + xl + cl;
  }
  return out;
}

/** An export's stems: each track's sha, length, level and harmonics of the 220 Hz test tone, in dB. */
export function stems(file) {
  const out = { tracks: {} };
  for (const [name, data] of Object.entries(unzip(file))) {
    if (name.endsWith('-session.json')) {
      out.session = JSON.parse(data.toString());
      continue;
    }
    const m = name.match(/-(track\d|master)\.wav$/);
    if (!m) {
      (out.other ??= []).push(`${name} ${data.length}`);
      continue;
    }
    let at = 12;
    let fmt = null;
    let pcm = null;
    while (at + 8 <= data.length) {
      const id = data.subarray(at, at + 4).toString();
      const n = data.readUInt32LE(at + 4);
      if (id === 'fmt ') fmt = { tag: data.readUInt16LE(at + 8), ch: data.readUInt16LE(at + 10), rate: data.readUInt32LE(at + 12), bits: data.readUInt16LE(at + 22) };
      if (id === 'data') pcm = data.subarray(at + 8, at + 8 + n);
      at += 8 + n + (n & 1);
    }
    const bytes = fmt.bits / 8;
    const frames = pcm.length / bytes / fmt.ch;
    const side = (c) => Float64Array.from({ length: frames }, (_, i) => (fmt.bits === 32 ? pcm.readFloatLE((i * fmt.ch + c) * 4) : pcm.readInt16LE((i * fmt.ch + c) * 2) / 32768));
    const db = (x) => (x > 1e-7 ? Math.round(200 * Math.log10(x)) / 10 : -140);
    const measure = (x) => {
      const from = Math.floor(x.length / 2); // the steady half: an echo's and a reverb's build-up is over
      const n = Math.floor((x.length - from) / (fmt.rate / 20)) * (fmt.rate / 20);
      const harm = [1, 2, 3, 4, 5, 6, 7, 8].map((k) => {
        const w = (2 * Math.PI * 220 * k) / fmt.rate;
        let [re, im] = [0, 0];
        for (let i = 0; i < n; i++) {
          re += x[from + i] * Math.cos(w * i);
          im += x[from + i] * Math.sin(w * i);
        }
        return db((2 * Math.hypot(re, im)) / n);
      });
      let [sum, peak] = [0, 0];
      for (const v of x) {
        sum += v * v;
        peak = Math.max(peak, Math.abs(v));
      }
      return { rms: db(Math.sqrt(sum / x.length)), peak: db(peak), harm };
    };
    out.tracks[m[1]] = { frames, rate: fmt.rate, sha: createHash('sha256').update(pcm).digest('hex').slice(0, 16), left: measure(side(0)), right: measure(side(Math.min(1, fmt.ch - 1))) };
  }
  return out;
}

/** 4 s of a 220 Hz sine at -14 dBFS peak, both sides, 48 kHz 16-bit. */
export function writeTone(file) {
  const n = 48_000 * 4;
  const b = Buffer.alloc(44 + n * 4);
  b.write('RIFF', 0);
  b.writeUInt32LE(36 + n * 4, 4);
  b.write('WAVEfmt ', 8);
  b.writeUInt32LE(16, 16);
  b.writeUInt16LE(1, 20);
  b.writeUInt16LE(2, 22);
  b.writeUInt32LE(48_000, 24);
  b.writeUInt32LE(192_000, 28);
  b.writeUInt16LE(4, 32);
  b.writeUInt16LE(16, 34);
  b.write('data', 36);
  b.writeUInt32LE(n * 4, 40);
  for (let i = 0; i < n; i++) {
    const v = Math.round(0.2 * 32767 * Math.sin((2 * Math.PI * 220 * i) / 48_000));
    b.writeInt16LE(v, 44 + i * 4);
    b.writeInt16LE(v, 46 + i * 4);
  }
  writeFileSync(file, b);
}
