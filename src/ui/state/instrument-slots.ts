import { createSignal } from 'solid-js';
import { noteFailedRead } from './persist';

/**
 * The two instrument slots' shared state cell + the per-slot operation chain. A LEAF module: `instrument.ts` (the
 * keys slot, the levels), `native-io.ts` (GO LIVE) and `sound-chain.ts` (a sound's recall) read it and serialise on
 * the chain, so what they share lives here. The guitar-first install's marker lives here too
 * (`guitarFirstInstall`, `startLineOwed`), as a leaf every module that reads it can import.
 */

// My sounds serializes recalls. While a chain is being replaced or rolled back, a new take
// would freeze edits halfway through and block the rollback as well.
export const [replacingChain, setReplacingChain] = createSignal(false);

// Present only on a guitar-first install. Its value says whether the empty looper's start line is still
// owed: `START_LINE_OWED` until any lane first holds a loop, `PLAYED` from then on.
const GUITAR_FIRST_KEY = 'lf.guitarFirst';
const START_LINE_OWED = '1';
const PLAYED = 'played';

/**
 * Whether this install opened guitar-first: nothing of BleepLoop's (no `lf.` key) was stored when it
 * first ran, so it keeps the guitar-first defaults for everything its player has not set: both slots
 * empty, slot A's input on In 1 by default, a reset of the picks included (`audio-settings.ts`
 * `defaultSlotInputChannels`), the keyboard hidden until the first built-in synth is picked (`layout-store.ts`) and the empty looper's start line until the first loop
 * (`startLineOwed`). An install that stored anything before this rule existed keeps today's defaults to
 * the pixel. The first call on a fresh install stores the marker, so every later call and launch
 * agrees; its callers read it while the modules load, before the app stores anything. Unreadable
 * storage counts as an earlier install.
 */
export function guitarFirstInstall(): boolean {
  try {
    if (localStorage.getItem(GUITAR_FIRST_KEY) !== null) return true;
    for (let i = 0; i < localStorage.length; i++) if (localStorage.key(i)?.startsWith('lf.')) return false;
    localStorage.setItem(GUITAR_FIRST_KEY, '1');
    return true;
  } catch {
    noteFailedRead();
    return false;
  }
}

// The start line as this install stored it, read once on first use (the lanes' setup, or the feed's
// first lane that holds a loop), after the modules that decide the install (`instrument.ts`,
// `layout-store.ts`) have loaded. Not at this module's own load, so importing this leaf touches no
// storage. `startLineEnded` is the reactive part.
let startLineStored: boolean | undefined;
const [startLineEnded, setStartLineEnded] = createSignal(false);

/**
 * Whether the empty looper's start line is still owed (`lane-state.ts` `startLine`): only on a
 * guitar-first install whose marker still says so, and only until any lane first holds a loop
 * (`endStartLine`). A cancelled arm leaves it owed. Reactive.
 */
export function startLineOwed(): boolean {
  if (startLineEnded()) return false;
  if (startLineStored === undefined) {
    try {
      startLineStored = guitarFirstInstall() && localStorage.getItem(GUITAR_FIRST_KEY) === START_LINE_OWED;
    } catch {
      startLineStored = false;
    }
  }
  return startLineStored;
}

/**
 * The first loop exists (a committed take, overdubbing included, or one a session import or recovery
 * restored; a take in flight is none yet): the start line ends for good on this install, CLEAR ALL,
 * reloads and restarts included. One caller, the engine store as it applies each lane event
 * (`engine-store.ts` `applyLane`), so a loop cleared within the feed frame that committed it counts. A
 * no-op when the line is not owed, so a returning player's storage is never written.
 */
export function endStartLine(): void {
  if (!startLineOwed()) return;
  setStartLineEnded(true);
  try {
    localStorage.setItem(GUITAR_FIRST_KEY, PLAYED);
  } catch {
    /* unwritable storage: the line still ends for this run */
  }
}

/** This document's session with the native host began (`boot.ts`). */
export const [nativeHostReady, setNativeHostReady] = createSignal(false);

/** The slot the keys and MIDI play. */
export const [activeSlot, setActiveSlotSignal] = createSignal<0 | 1>(0);
/** The slot whose notes the player last chose, or played, this launch; null before. A restore that hands the keys
 * over leaves it. */
export const [notesSlot, setNotesSlot] = createSignal<0 | 1 | null>(null);

// Number of source operations (a sound's recall) either running or queued for each slot. Incrementing when
// one is enqueued (rather than when it starts) keeps the UI continuously pending between two. A GO LIVE op
// (`serializeLive`) is no source op and is not counted.
const [slotPendingCounts, setSlotPendingCounts] = createSignal<[number, number]>([0, 0]);
export { slotPendingCounts };

/** Copy a 2-tuple with index `i` replaced by `v` (signals hold tuples immutably). */
export function withAt<T>(arr: readonly [T, T], i: 0 | 1, v: T): [T, T] {
  const next = [...arr] as [T, T];
  next[i] = v;
  return next;
}

/**
 * Per-slot operation chain: a sound's recall (a source op, `serializeSlot`) and GO LIVE's press (`serializeLive`)
 * are async with native-IPC await points, and two on one slot would otherwise interleave. Chaining each slot's
 * mutations makes call N+1 start only after call N fully settles. Failures don't break the chain (`.then(op, op)`
 * runs the next op regardless; the swallowed tail keeps it from going unhandled).
 */
const slotOpChain: [Promise<unknown>, Promise<unknown>] = [Promise.resolve(), Promise.resolve()];
/** A GO LIVE op on `slot`'s chain, in order with its source ops but none itself: the slot shows no
 * pending source, and a press made meanwhile queues behind it (`src/ui/instrument/live.ts`). */
export function serializeLive<T>(slot: 0 | 1, op: () => Promise<T>): Promise<T> {
  const run = slotOpChain[slot].then(op, op);
  slotOpChain[slot] = run.then(
    () => {},
    () => {},
  );
  return run;
}

/** A source op on `slot`'s chain: the slot shows it pending (`slotPendingCounts`) until it settles. */
export function serializeSlot<T>(slot: 0 | 1, op: () => Promise<T>): Promise<T> {
  setSlotPendingCounts((prev) => withAt(prev, slot, prev[slot] + 1));
  return serializeLive(slot, op).finally(() => {
    setSlotPendingCounts((prev) => withAt(prev, slot, Math.max(0, prev[slot] - 1)));
  });
}
