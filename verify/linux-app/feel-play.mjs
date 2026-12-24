// What feel.mjs does in the app's page (feel-rig.mjs `exec`), on the controls a player uses, by their labels.
import { setTimeout as sleep } from 'node:timers/promises';
import { until } from './feel-rig.mjs';

export const exec = (l, script, args = [], bound = 10000) => l.rig.exec(l, script, args, bound);
/** The page answers and shows its lanes. */
export const pageUp = (l) => until('the page', () => exec(l, 'return document.readyState === "complete" && !!document.querySelector(".lp-lane .lp-core")', [], 500).catch(() => false), 20000, 25);
/** The device runs: it answers its status. */
export const deviceUp = (l) => until('the audio device', () => exec(l, 'return window.__TAURI_INTERNALS__.invoke("engine_status").then((s) => s && s.sampleRate, () => null)'), 15000, 25);
const click = (l, css, what = css) => until(what, () => exec(l, 'const e = document.querySelector(arguments[0]); if (!e || e.disabled) return false; e.click(); return true', [css]), 8000);
/** Click the first element `css` whose text starts with `text`. */
export const clickText = (l, css, text) => until(`${text} (${css})`, () => exec(l, 'const e = [...document.querySelectorAll(arguments[0])].find((e) => e.textContent.trim().startsWith(arguments[1]) && !e.disabled); if (!e) return false; e.click(); return true', [css, text]), 8000);
export const openSounds = (l) => click(l, '.slot--a .unit-add');
export const lanes = (l) => exec(l, 'return [...document.querySelectorAll(".lp-lane")].map((e) => e.dataset.state)');
const seated = (l) => exec(l, 'const u = [...document.querySelectorAll(".slot--a .unit")]; return u.length === 1 && u[0].dataset.state === "seated"');

export async function addAmp(l) {
  await openSounds(l);
  await clickText(l, '[role="menuitem"]', 'BleepLoop Amp');
  await until('the amp seated', () => seated(l), 15000);
}
export async function live(l, on = true) {
  const css = '[aria-label="Live input for slot A"]';
  const is = () => exec(l, 'return document.querySelector(arguments[0])?.getAttribute("aria-pressed")', [css]);
  await until('LIVE shown', is);
  if ((await is()) !== String(on)) await click(l, css);
  await until(`LIVE ${on}`, async () => (await is()) === String(on), 5000);
}
/** The amp's own parameters through its drawer: { name: value }. Answers every name it lists. */
export async function amp(l, values) {
  const drawer = '.slot--a [aria-label="BleepLoop Amp: parameters"], .slot--a .unit__name';
  await click(l, drawer);
  await until('the drawer', () => exec(l, 'return document.querySelectorAll(".fxp-param__range").length > 0'), 5000);
  const names = await exec(l, `return [...document.querySelectorAll('.fxp-param__range')].map((e) => {
    const v = arguments[0][e.getAttribute('aria-label')];
    if (v !== undefined) { e.value = v; e.dispatchEvent(new Event('input', { bubbles: true })); }
    return e.getAttribute('aria-label') + '=' + e.value; })`, [values]);
  await sleep(300);
  await exec(l, 'document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); return 1');
  if (await exec(l, 'return document.querySelectorAll(".fxp-param__range").length > 0')) await click(l, drawer);
  return names;
}
export async function saveSound(l, name) {
  await openSounds(l);
  await clickText(l, '.sound-library__save', '+');
  await until('the name field', () => exec(l, `const e = document.querySelector('[aria-label="Name this sound"]');
    if (!e) return false;
    e.value = arguments[0];
    e.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    return true;`, [name]));
  await until(`${name} saved`, () => exec(l, 'return !document.querySelector(".sound-library")'), 8000);
}
/** Put the session zip in the page's memory, ready for `importJam`. */
export async function carryJam(l, bytes) {
  await exec(l, 'window.__FEELparts = []; return 1');
  const part = 3 << 18;
  for (let o = 0; o < bytes.length; o += part) {
    await exec(l, 'window.__FEELparts.push(Uint8Array.from(atob(arguments[0]), (c) => c.charCodeAt(0))); return 1', [Buffer.from(bytes.buffer, bytes.byteOffset + o, Math.min(part, bytes.length - o)).toString('base64')]);
  }
  await exec(l, 'window.__FEELzip = new File(window.__FEELparts, "jam.zip", { type: "application/zip" }); delete window.__FEELparts; return window.__FEELzip.size');
}
/** Pick the carried zip in the app's import; answers when the pick landed (ms), the wait's start: the file is
 * in memory already, so a slow disk is not in it. */
export async function importJam(l) {
  const at = await exec(l, `const input = document.querySelector('input[type=file][accept=".zip"]'), files = new DataTransfer();
    files.items.add(window.__FEELzip);
    input.files = files.files;
    const at = performance.timeOrigin + performance.now();
    input.dispatchEvent(new Event('change', { bubbles: true }));
    return at;`);
  await until('five lanes playing', async () => (await lanes(l)).every((s) => s === 'play'), 15000, 50);
  return { at };
}
/** ✕ ALL, its two presses. */
export async function clearAll(l) {
  for (let n = 0; n < 2; n++) {
    await clickText(l, 'button', n ? 'CONFIRM' : '✕ ALL');
    await sleep(120);
  }
  await until('the looper empty', async () => (await lanes(l)).every((s) => s === 'empty'), 5000);
}
export const status = (l) => exec(l, 'return window.__TAURI_INTERNALS__.invoke("engine_status")');
/** Pick a saved sound; answers when the press landed and when its menu closed behind it (ms). */
export async function pickSound(l, name) {
  await openSounds(l);
  await until(`${name} listed`, () => exec(l, 'return [...document.querySelectorAll(".sound-library__row span")].some((e) => e.textContent === arguments[0])', [name]), 5000);
  return exec(l, `const row = [...document.querySelectorAll('.sound-library__row')].find((e) => e.querySelector('span')?.textContent === arguments[0]);
    const now = () => performance.timeOrigin + performance.now(), at = now();
    row.click();
    return new Promise((done, fail) => { const wait = setInterval(() => { if (!document.querySelector('.sound-library')) { clearInterval(wait); done({ at, done: now() }); } else if (now() - at > 9000) { clearInterval(wait); fail(new Error('the sound did not load: ' + (document.querySelector('.sound-library [role=alert]')?.textContent ?? ''))); } }, 5); });`, [name]);
}
/** A key of the looper's own, with nothing focused. */
export async function key(l, value) {
  await exec(l, `document.activeElement?.blur?.();
    for (const type of ['keydown', 'keyup']) document.body.dispatchEvent(new KeyboardEvent(type, { key: arguments[0], bubbles: true, cancelable: true }));
    return 1;`, [value]);
}
/** Runs in the page: time every animation frame's callbacks and the feed's, and with `arguments[0]` count what
 * is drawn on canvases: the pixels each rectangle call covers, and the whole of each canvas a frame touched
 * (what a compositor uploads or copies again). Counting costs time, so the timed pass leaves it off. */
export const WATCH_FRAMES = `
  const count = arguments[0], W = window;
  const S = W.__FEELframes ??= (() => {
    const S = { on: false, count: false };
    S.reset = () => Object.assign(S, { last: 0, stamp: -1, intervals: [], each: [], js: 0, feedJs: 0, pixels: 0, touched: 0, calls: 0, canvases: new Set() });
    S.flush = () => { for (const c of S.canvases) S.touched += c.width * c.height; S.canvases.clear(); };
    const raf = W.requestAnimationFrame.bind(W);
    W.requestAnimationFrame = (cb) => raf((t) => {
      if (S.on && t !== S.stamp) { if (S.stamp >= 0) S.intervals.push(t - S.stamp); S.stamp = t; S.each.push(0); S.flush(); }
      const from = performance.now();
      cb(t);
      if (S.on) { const ms = performance.now() - from; S.js += ms; S.each[S.each.length - 1] += ms; }
    });
    // The feed's messages arrive through Tauri's callback table.
    const table = W.__TAURI_INTERNALS__.callbacks;
    for (const [id, fn] of table) table.set(id, (data) => { const from = performance.now(); const r = fn(data); if (S.on) S.feedJs += performance.now() - from; return r; });
    const touch = (ctx, area) => { if (!S.on || !S.count) return; S.calls++; S.pixels += area; if (ctx.canvas.isConnected) S.canvases.add(ctx.canvas); };
    for (const [proto, names] of [[CanvasRenderingContext2D.prototype, ['fillRect', 'clearRect', 'drawImage', 'fill', 'stroke', 'strokeRect', 'fillText', 'putImageData']], [W.WebGLRenderingContext?.prototype, ['drawArrays', 'drawElements', 'clear']], [W.WebGL2RenderingContext?.prototype, ['drawArrays', 'drawElements', 'clear']]]) {
      for (const name of proto ? names : []) {
        const real = proto[name];
        if (!real) continue;
        proto[name] = function (...a) {
          if (S.on && S.count) {
            const c = this.canvas, whole = c.width * c.height;
            let area = 0;
            if (name.endsWith('Rect') || name === 'drawImage') {
              const [w, h] = name === 'drawImage' ? (a.length > 5 ? [a[7], a[8]] : [a[3] ?? a[0].width, a[4] ?? a[0].height]) : [a[2], a[3]];
              const m = this.getTransform();
              area = Math.min(whole, Math.abs(w * h * (m.a * m.d - m.b * m.c)));
            } else if (name.startsWith('draw')) area = whole;
            touch(this, area);
          }
          return real.apply(this, a);
        };
      }
    }
    S.read = () => { S.on = false; S.flush(); const { intervals, each, js, feedJs, pixels, touched, calls } = S; return { intervals, each, js, feedJs, pixels, touched, calls }; };
    return S;
  })();
  S.reset();
  S.count = count;
  S.on = true;
  return 1;`;
