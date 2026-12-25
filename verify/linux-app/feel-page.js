// Runs in the app's page before anything of its own (feel-mark.c adds it): it writes down when the page asked
// native code for what, when the controls a player reaches for could be used, and it presses them the moment
// they can be. All times are wall-clock ms. What it answers reaches the runner on the app's stdout, through
// `frontend_log`. The first line is replaced by the runner.
const FEEL_PLAN = {};
(() => {
  if (window.__FEEL || window !== window.top) return;
  const now = () => performance.timeOrigin + performance.now();
  const F = (window.__FEEL = { marks: { page: now() }, ipc: [], long: [], tasks: [] });
  const say = (word, value) => window.__TAURI_INTERNALS__.invoke('frontend_log', { message: `${word} ${JSON.stringify(value)}` });
  /** The runner's question `id` (feel-rig.mjs `exec`): its script's value, or what it threw. */
  F.answer = async (id, script) => {
    try { say('FEELANS', { id, value: (await script()) ?? null }); } catch (e) { say('FEELANS', { id, error: String(e?.message ?? e) }); }
  };
  const once = (name) => { F.marks[name] ??= now(); };

  // What crosses to native code: each call with its size and answer.
  const fetchReal = window.fetch;
  window.fetch = function (url, init) {
    const cmd = typeof url === 'string' && url.startsWith('ipc://') ? decodeURIComponent(url.split('/').pop()) : null;
    const p = fetchReal.apply(this, arguments);
    if (cmd === null) return p;
    const body = init?.body;
    const row = [now(), cmd, typeof body === 'string' ? body.length : body?.byteLength ?? 0, null, null];
    if (F.ipc.length < 4000) F.ipc.push(row);
    p.then((r) => { row[3] = now(); if (cmd === 'engine_open') once('device open'); row[4] = Number(r.headers.get('content-length')) || null; }, () => {});
    return p;
  };

  // The recovery's own steps: the database, its record, the session worker.
  const timed = (proto, name, label) => {
    const real = proto[name];
    proto[name] = function (...a) {
      const what = label.call(this, a), r = real.apply(this, a);
      once(`${what} >`);
      r.addEventListener('success', () => once(`${what} <`));
      return r;
    };
  };
  timed(IDBFactory.prototype, 'open', (a) => `database ${a[0]}`);
  timed(IDBObjectStore.prototype, 'get', function () { return `read from ${this.name}`; });
  window.Worker = class extends window.Worker {
    postMessage(message, transfer) {
      once(`worker ${message?.job} >`);
      this.addEventListener('message', ({ data }) => once(`worker ${message?.job} ${data?.asked ? 'asked' : '<'}`));
      super.postMessage(message, transfer);
    }
  };

  document.addEventListener('DOMContentLoaded', () => once('DOMContentLoaded'));
  window.addEventListener('load', () => once('load'));
  const q = (css) => document.querySelector(css);
  /** Press `el` when it can take a press and none is under way; a press the app drops is pressed again. Not
   * before the device is open: the app shows its keys as ready then, and drops what is pressed on them. */
  const lastPress = {};
  const press = (name, el) => {
    if (!F.marks['device open'] || !el || el.disabled || el.getAttribute('aria-busy') === 'true' || now() - (lastPress[name] ?? 0) < 100) return;
    lastPress[name] = now();
    once(`${name} first pressed`);
    F.presses = { ...F.presses, [name]: (F.presses?.[name] ?? 0) + 1 };
    el.click();
  };
  const look = () => {
    const lanes = [...document.querySelectorAll('.lp-lane')];
    if (lanes.length) once('lanes in the page');
    const rec = q('.lp-lane .lp-core');
    if (rec && !rec.disabled) once('REC enabled');
    const states = lanes.map((e) => e.dataset.state).join();
    if (states && states !== F.laneStates) { F.laneStates = states; (F.lanes ??= []).push([now(), states]); }
    if (lanes.length && lanes[0].dataset.state !== 'empty') once('REC taken');
    if (lanes.length && lanes.every((e) => e.dataset.state === 'play')) once('lanes shown playing');
    const live = q('[aria-label="Live input for slot A"]');
    if (live && !live.disabled) once('LIVE enabled');
    if (live?.getAttribute('aria-pressed') === 'true') once('LIVE on');
    if (q('.slot--a .unit[data-state="seated"]')) once('amp seated');
    if (FEEL_PLAN.rec && !F.marks['REC taken']) press('REC', rec);
    if (FEEL_PLAN.live && !F.marks['LIVE on']) press('LIVE', live);
  };
  if (FEEL_PLAN.rec || FEEL_PLAN.live) {
    const again = setInterval(() => { look(); if ((!FEEL_PLAN.rec || F.marks['REC taken']) && (!FEEL_PLAN.live || F.marks['LIVE on'])) clearInterval(again); }, 25);
  }
  new MutationObserver(look).observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ['disabled', 'aria-pressed', 'data-state', 'class'] });
  try { new PerformanceObserver((l) => { for (const e of l.getEntries()) once(e.name); }).observe({ type: 'paint', buffered: true }); } catch {}
  if (FEEL_PLAN.tell) {
    // Told once every wanted mark is there and the launch has gone quiet, or at the bound.
    const from = now();
    const poll = setInterval(() => {
      const have = FEEL_PLAN.tell.every((name) => F.marks[name]);
      if (now() - from < 15000 && !(have && now() - Math.max(...FEEL_PLAN.tell.map((name) => F.marks[name])) > 1500)) return;
      clearInterval(poll);
      say('FEEL', F);
    }, 100);
  }
})();
