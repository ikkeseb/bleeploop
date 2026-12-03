// A W3C WebDriver client over fetch, for WebKitWebDriver (the `webkitgtk-6.0` package's /usr/bin/WebKitWebDriver)
// driving a Tauri Linux build directly: no tauri-driver, no npm dependency. The build turns WebKit automation
// on only with TAURI_WEBVIEW_AUTOMATION=true in its environment (upstream tauri-runtime-wry), so nothing here
// ships to players. Used by appimage-chain.mjs. What the driver does, measured against the release AppImage:
// - Capabilities: only `webkitgtk:browserOptions {binary, args}` (`launch` below); no browserName.
// - The driver adds no argv; to the app's environment it adds only WEBKIT_INSPECTOR_SERVER (a 127.0.0.1 port)
//   and GTK_OVERLAY_SCROLLING. Everything else the app sees is the driver's own environment, so the caller
//   puts HOME/XDG, DISPLAY, the audio server and TAURI_WEBVIEW_AUTOMATION on the driver process, started
//   by its absolute path with `--host=127.0.0.1 --port=<free>`; `driverReady` accepts only that process's
//   own listener (the port is free when chosen, not held until the driver binds it).
// - A launch whose automation is off never answers new-session, nor fails it: bound it (`newSession`).
// - The element key below (not the one some clients guess); `execute` runs under the page's CSP but is not
//   blocked by it, and a Promise returned from sync execute is awaited.
// - Never delete the session while the app lives: the driver SIGKILLs its child (no native shutdown).
//   End the app first from the page (`fireAndLose`), wait for its pid to go, then delete the session.
// - The driver spawns without setsid: the app and its WebKit children stay in the driver's session.
import { readFileSync, readdirSync, readlinkSync } from 'node:fs';
import { createServer } from 'node:net';
import { setTimeout as sleep } from 'node:timers/promises';

const ELEMENT = 'element-6066-11e4-a52e-4f735466cecf';
/** WebDriver's key codepoints for the keys the runners press. */
export const KEYS = { home: '\uE011', end: '\uE010', pageDown: '\uE00F', pageUp: '\uE00E', escape: '\uE00C', arrowDown: '\uE015' };
export const el = (id) => ({ [ELEMENT]: id });
/** The capabilities that launch `binary` with no arguments. */
export const launch = (binary) => ({ alwaysMatch: { 'webkitgtk:browserOptions': { binary, args: [] } } });

class WebDriverError extends Error {
  constructor(status, error, message) {
    super(`${status} ${error}: ${message}`);
    this.status = status;
    this.error = error;
  }
}

export class Driver {
  constructor(base) {
    this.base = base.replace(/\/$/, '');
    this.id = null;
  }
  async raw(method, path, body, timeoutMs = 60000) {
    const init = { method, signal: AbortSignal.timeout(timeoutMs) };
    if (body !== undefined) Object.assign(init, { headers: { 'content-type': 'application/json; charset=utf-8' }, body: JSON.stringify(body) });
    const res = await fetch(this.base + path, init);
    const text = await res.text();
    let json;
    try {
      json = JSON.parse(text);
    } catch {
      throw new WebDriverError(res.status, 'bad json', text.slice(0, 300));
    }
    const value = json.value;
    if (!res.ok || (value && typeof value === 'object' && 'error' in value && value.error)) {
      throw new WebDriverError(res.status, value?.error ?? 'unknown', value?.message ?? text.slice(0, 300));
    }
    return value;
  }
  s(path) {
    if (!this.id) throw new Error('no session');
    return `/session/${this.id}${path}`;
  }
  /** A new session, bounded: a launch with automation off never answers (the caller's bound ends the wait). */
  async newSession(capabilities, timeoutMs = 30000) {
    const value = await this.raw('POST', '/session', { capabilities }, timeoutMs);
    this.id = value.sessionId;
    this.capabilities = value.capabilities;
    return value;
  }
  async deleteSession(timeoutMs = 20000) {
    const value = await this.raw('DELETE', this.s(''), undefined, timeoutMs);
    this.id = null;
    return value;
  }
  exec(script, args = []) { return this.raw('POST', this.s('/execute/sync'), { script, args }); }
  /**
   * Run a script that ends the app (its own `app_confirm_close`): the call cannot get an answer, so the
   * driver's "Session terminated without a reply" is the expected outcome. Answers that message, or the
   * script's value if the app outlived the call.
   */
  async fireAndLose(script) {
    try {
      return { answered: true, value: await this.exec(script) };
    } catch (error) {
      return { answered: false, value: error.message };
    }
  }
  async find(css) { return (await this.raw('POST', this.s('/element'), { using: 'css selector', value: css }))[ELEMENT]; }
  async findAll(css) { return (await this.raw('POST', this.s('/elements'), { using: 'css selector', value: css })).map((e) => e[ELEMENT]); }
  click(id) { return this.raw('POST', this.s(`/element/${id}/click`), {}); }
  rect(id) { return this.raw('GET', this.s(`/element/${id}/rect`)); }
  /** Trusted keys into an element (focused first by the driver): `KEYS` for the named ones. */
  sendKeys(id, text) { return this.raw('POST', this.s(`/element/${id}/value`), { text }); }
  actions(actions) { return this.raw('POST', this.s('/actions'), { actions }); }
  releaseActions() { return this.raw('DELETE', this.s('/actions')); }
  screenshot() { return this.raw('GET', this.s('/screenshot')); }
  /** One key held (`down`) or let go, as the keyboard input source of the session. */
  key(value, down) { return this.actions([{ type: 'key', id: 'keyboard', actions: [{ type: down ? 'keyDown' : 'keyUp', value }] }]); }
}

/** A free TCP port on 127.0.0.1 (for `WebKitWebDriver --host=127.0.0.1 --port=`). */
export function freePort() {
  return new Promise((resolve, reject) => {
    const srv = createServer().on('error', reject).listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

/**
 * The inode of the socket listening on 127.0.0.1:`port` (TCP, state LISTEN), from /proc/net/tcp; null when
 * none listens there yet.
 */
function listenerInode(port) {
  const local = `0100007F:${port.toString(16).toUpperCase().padStart(4, '0')}`;
  for (const line of readFileSync('/proc/net/tcp', 'utf8').split('\n').slice(1)) {
    const f = line.trim().split(/\s+/);
    if (f[1] === local && f[3] === '0A') return f[9];
  }
  return null;
}
/** Whether `pid` holds the socket `inode` among its open files. */
function holdsSocket(pid, inode) {
  try {
    return readdirSync(`/proc/${pid}/fd`).some((fd) => {
      try { return readlinkSync(`/proc/${pid}/fd/${fd}`) === `socket:[${inode}]`; } catch { return false; }
    });
  } catch {
    return false;
  }
}

/**
 * Wait until the driver `child` (spawned with `--host=127.0.0.1 --port=<port>`) itself listens on `port` and
 * answers /status. The port is free when chosen but not held until the driver binds it: a listener there that
 * `child` does not hold is someone else's (another driver that won the bind would launch the app outside the
 * caller's rig), so it throws rather than answer; so does a child that exits first (its bind failed). The
 * caller retries on another port.
 */
export async function driverReady(base, child, port, bound = 5000) {
  for (const end = Date.now() + bound; ;) {
    if (child.exitCode !== null || child.signalCode !== null) throw new Error(`WebKitWebDriver for port ${port} exited (${child.exitCode ?? child.signalCode}) before it listened`);
    const inode = listenerInode(port);
    if (inode !== null) {
      if (!holdsSocket(child.pid, inode)) throw new Error(`127.0.0.1:${port} is held by another process, not the driver ${child.pid}`);
      try {
        await fetch(base + '/status', { signal: AbortSignal.timeout(1000) });
        return;
      } catch {}
    }
    if (Date.now() > end) throw new Error(`WebKitWebDriver at ${base} did not listen`);
    await sleep(50);
  }
}
