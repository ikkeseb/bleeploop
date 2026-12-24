// verify/guards/feed-channel.mjs — the native engine's IPC as the real platform host speaks it: retired
// feed Channels release their registered callbacks, even when a missing message index prevents Tauri's
// ordinary end-of-channel cleanup, and a session crosses whole, both ways, in small bodies one at a time.
// Runs the real platform host and its installed Channel under the module hooks, with scripted
// native replies and a fake clock. Covers watchdog replacement, unsubscribe and subscribe failure;
// cannot see WebView2, garbage collection, Tauri's native map of unfetched large payloads or the native
// side of a session's parts (`src-tauri/src/session_parts.rs` tests that).
// Run: node verify/guards/feed-channel.mjs

import assert from 'node:assert/strict';
import { mock } from 'node:test';
import { setImmediate as settle } from 'node:timers/promises';
import '../harness/hooks.ts';

let passed = 0;
let failed = 0;
async function check(name, fn) {
  try {
    await fn();
    passed++;
  } catch (err) {
    failed++;
    console.error(`FAIL: ${name}\n  ${err.message}`);
  }
}

const callbacks = new Map();
const subscriptions = [];
const acks = [];
let nextId = 1;
let stuck = false;
let feedReply = () => Promise.resolve();
let sessionReply = null;
const internals = {
  transformCallback(callback) {
    const id = nextId++;
    callbacks.set(id, callback);
    return id;
  },
  unregisterCallback(id) {
    callbacks.delete(id);
  },
  invoke(command, args, options) {
    if (sessionReply) return sessionReply(command, args, options);
    if (command === 'engine_feed') {
      // Keep only the public id: the harness must not hold the Channel alive itself.
      subscriptions.push(args.channel.id);
      return feedReply();
    }
    if (command === 'engine_feed_ack') {
      acks.push(args.seq);
      return Promise.resolve(stuck);
    }
    throw new Error(`Unexpected IPC command: ${command}`);
  },
};
globalThis.window = { __TAURI_INTERNALS__: internals };
mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
const { tauriPlatform } = await import('../../src/platform/host.tauri.ts');
const frame = (seq) => ({ seq, reset: false, events: [], device: [], status: null, anchor: null, meter: null, peaks: [] });
const received = [];
let stop = tauriPlatform.engine.subscribe((value) => received.push(value.seq));
await settle();
const first = subscriptions.at(-1);
// Retain this callback solely to simulate a delivery already queued before unregisterCallback.
const queuedFirst = callbacks.get(first);
queuedFirst({ index: 1, message: frame(11) });
queuedFirst({ index: 2, message: frame(12) });
queuedFirst({ index: 3, end: true });
await check('an index gap parks frames and prevents ordinary end cleanup', () => {
  assert.deepEqual(received, []);
  assert.ok(callbacks.has(first));
});

stuck = true;
mock.timers.tick(1000);
await settle();
stuck = false;
const second = subscriptions.at(-1);
await check('the heartbeat resubscribes after a stuck ack', () => {
  assert.deepEqual(acks, [null]);
  assert.equal(subscriptions.length, 2);
  assert.notEqual(second, first);
  assert.ok(callbacks.has(second), 'replacement callback must remain registered');
});
await check('watchdog replacement unregisters the gapped Channel', () => {
  assert.equal(callbacks.has(first), false, 'retired Channel callback is still registered');
});
await check('a queued retired delivery is ignored; the replacement delivers and acks', async () => {
  queuedFirst({ index: 0, message: frame(10) });
  assert.deepEqual(received, []);
  callbacks.get(second)({ index: 0, message: frame(20) });
  assert.deepEqual(received, [20]);
  mock.timers.tick(100);
  await settle();
  assert.deepEqual(acks, [null, 20]);
});
stop();
await check('unsubscribe retires the live Channel and stops ack timers', async () => {
  assert.equal(callbacks.has(second), false, 'unsubscribed Channel callback is still registered');
  mock.timers.tick(1000);
  await settle();
  assert.deepEqual(acks, [null, 20]);
});

const subscribeError = new Error('scripted subscribe failure');
feedReply = () => Promise.reject(subscribeError);
const errors = [];
const realError = console.error;
try {
  console.error = (...args) => errors.push(args);
  stop = tauriPlatform.engine.subscribe(() => {});
  await settle();
} finally {
  console.error = realError;
}
const rejected = subscriptions.at(-1);
await check('a failed subscribe retires its own Channel', () => {
  assert.equal(callbacks.has(rejected), false, 'failed subscribe Channel callback is still registered');
});
await check('a failed subscribe still reports its error', () => {
  assert.deepEqual(errors, [['[host.tauri] engine feed subscribe failed', subscribeError]]);
});
stop();

// A late rejection from a superseded subscription must not retire its replacement.
let rejectOld;
feedReply = () => new Promise((_, reject) => { rejectOld = reject; });
const stopOld = tauriPlatform.engine.subscribe(() => {});
const old = subscriptions.at(-1);
feedReply = () => Promise.resolve();
stop = tauriPlatform.engine.subscribe(() => {});
const current = subscriptions.at(-1);
rejectOld(subscribeError);
await settle();
await check('replacing a subscriber retires it even before its invoke settles', () => {
  assert.equal(callbacks.has(old), false, 'superseded subscriber callback is still registered');
  assert.ok(callbacks.has(current));
  stopOld();
  assert.ok(callbacks.has(current), 'old unsubscribe must not retire the current subscriber');
});
await check('missing Tauri internals make retirement a no-op', () => {
  delete window.__TAURI_INTERNALS__;
  try {
    assert.doesNotThrow(stop);
  } finally {
    window.__TAURI_INTERNALS__ = internals;
    internals.unregisterCallback(current);
  }
});

// A session's parts: a scripted native side that refuses a second body while one is out.
const PART = 4 * 1024 * 1024;
const jam = Uint8Array.from({ length: 2 * PART + 7 }, (_, i) => Math.imul(i, 2654435761) >>> 24);
async function session(answer, run) {
  let out = false;
  sessionReply = async (...call) => {
    assert.equal(out, false, 'a part was sent before the one before it was answered');
    out = true;
    await settle();
    out = false;
    return answer(...call);
  };
  try {
    return await run(tauriPlatform.engine);
  } finally {
    sessionReply = null;
  }
}
const parts = (command, args) => {
  if (command === 'engine_snapshot') return { id: 5, total: jam.length };
  assert.deepEqual([command, args.id], ['engine_snapshot_part', 5]);
  return jam.slice(args.offset, args.offset + PART).buffer;
};
await check('a snapshot larger than one part comes back byte for byte', async () => {
  const bytes = await session(parts, (engine) => engine.snapshot(false));
  assert.ok(Buffer.from(jam).equals(Buffer.from(bytes)));
});
await check('a snapshot that fails halfway is an error, never a short jam', async () => {
  const halfway = (then) => (command, args) => (args.offset > 0 ? then(args) : parts(command, args));
  const gone = halfway(() => Promise.reject(new Error('let go')));
  await assert.rejects(session(gone, (engine) => engine.snapshot(false)), /let go/);
  await assert.rejects(session(halfway(() => new ArrayBuffer(0)), (engine) => engine.snapshot(false)), /came back empty/);
  await assert.rejects(session(halfway(() => new ArrayBuffer(2 * PART)), (engine) => engine.snapshot(false)), RangeError);
});
await check('a load goes in small parts under the id its first part was given', async () => {
  const sent = [];
  const take = (command, body, { headers }) => {
    assert.equal(command, 'engine_load_session');
    sent.push({ body, headers });
    return Number(headers.offset) + body.length < jam.length ? 9 : null;
  };
  await session(take, (engine) => engine.loadSession(jam));
  const total = String(jam.length);
  assert.deepEqual(sent.map((s) => s.headers), [
    { offset: '0', total },
    { offset: String(PART), total, id: '9' },
    { offset: String(2 * PART), total, id: '9' },
  ]);
  assert.ok(sent.every((s) => s.body.length <= PART));
  assert.ok(Buffer.concat(sent.map((s) => s.body)).equals(Buffer.from(jam)));
});
await check('a load refused at a part is an error and sends no more', async () => {
  let calls = 0;
  const refuse = () => (++calls === 2 ? Promise.reject(new Error('refused')) : 9);
  await assert.rejects(session(refuse, (engine) => engine.loadSession(jam)), /refused/);
  assert.equal(calls, 2);
});

mock.timers.reset();
console.log(`\n=== RESULT: ${passed}/${passed + failed} checks passed, ${failed} failed ===`);
process.exit(failed === 0 ? 0 : 1);
