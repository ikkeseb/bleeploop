/**
 * OWNS: local recovery of committed loops (IndexedDB): when to save, restore or delete a jam.
 *
 * - A save holds the committed loops only, and lands while the player keeps capturing: a take in flight
 *   has no loop yet, and a lane mid-overdub is saved as its loop before the layer (the source's
 *   snapshot). Committed audio that changed (a take, a layer landing, an undo: `committedAudio`) saves on
 *   the next poll, so a take survives an abrupt exit; a mix-only change waits for `QUIET_MS` without
 *   another change, so a fader drag costs one save.
 *   A failure retries a still-dirty jam with capped backoff. The player hears of it once for each new
 *   committed audio that fails, never for a mix, and once more when a save works again.
 * - Only the player's clear that emptied the looper empties the recovery (`SessionSource.clearToken`,
 *   spent by the deletion). A looper that went empty because it was replaced (another sample rate, a
 *   fault) keeps its last jam in recovery.
 * - Each sample rate has its own jam. The engine cannot play loops at another rate (no resampling), so a
 *   jam waits for a device at its own rate. `LATEST` holds the most recent jam, and each other rate's waits
 *   under its own key (`keptKey`). A save supersedes the jam kept at its rate and moves a latest at
 *   another rate to that rate's key; a player's clear deletes its engine's rate's jam from both places;
 *   starting or switching to that rate restores its jam from either, and it becomes the latest.
 *   If a new take beats that restore, its first save keeps the unplayed predecessor separately.
 *   Clearing the new jam brings the predecessor back, including after a relaunch.
 * - The jam a player's clear deletes stays in memory for one undo (`undoClear`) while the looper stays
 *   blank: a take, an import or a restore drops it, and so does closing the app. Nothing of it is written,
 *   so a cleared jam never comes back by itself at the next launch.
 * - A clear takes two presses, and the first saves what no save holds yet (`saveUnsaved`), so the undo has
 *   the loop recorded just before it. The clear itself never waits for that save. One that took a loop the
 *   save still missed offers the last saved jam, and bringing it back says that the newest loop is missing.
 */
import { createSignal } from 'solid-js';
import { notifyError, notifyNote } from '../notify';
import { encodeRecovery } from './recovery-encode';
import { exportBase, snapshotBars, type StemSnapshot } from './stem-archive';
import { importSession } from './import';
import type { ClearToken, SessionSource } from './session-source';
import type { FxState } from '../ui/state/fx-metadata';
import type { TrackState } from '../ui/state/looper-types';
import { parseZip } from './unzip';

const DB_NAME = 'bleeploop';
const DB_VERSION = 1;
const STORE = 'recovery';
/** The most recent jam, whatever its rate. */
const LATEST = 'latest';
/** The key of the jam kept at `rate` while `LATEST` holds one at another rate. */
const KEPT_PREFIX = 'kept-';
const keptKey = (rate: number) => `${KEPT_PREFIX}${rate}`;
const POLL_MS = 500;
const QUIET_MS = 2000;
const RETRY_MS = 2000;
const MAX_RETRY_MS = 60_000;

interface RecoveryRecord {
  key: string;
  savedAt: number;
  /** The jam's sample rate. Records from before it was stored name it only in their archive. */
  rate?: number;
  bytes: ArrayBuffer;
}

interface JamFingerprint {
  /** The committed jam, cheaply: what a save would hold changes only when this does. */
  value: string;
  /** Every lane EMPTY: a restore may load into it. */
  blank: boolean;
  /** Some lane holds a committed loop. */
  committed: boolean;
  /** `value` without the lanes' mixes: a save records its snapshot's mix in them (`persistedFingerprint`). */
  parts: FingerprintParts;
}

/** A fingerprint's master, and each lane's part before its mix (`loop`: the lane holds one, so a mix
 * follows; `length` and `revision` build its head with a state, `laneHead`). */
interface FingerprintParts {
  master: string;
  lanes: { index: number; head: string; loop: boolean; length: number; revision: number }[];
}

/** A lane's head in a fingerprint: a lane with no loop gives only its revision; one with a loop its
 * transport state too (mid-overdub reads as the loop it plays, as a save holds it). */
function laneHead(index: number, state: TrackState, length: number, revision: number): string {
  if (state === 'EMPTY' || state === 'RECORDING') return `${index}:-:${revision}`;
  return `${index}:${state === 'OVERDUBBING' ? 'PLAYING' : state}:${length}:${revision}`;
}

/** A lane's mix in a fingerprint: each effect's params in key order, whatever order they were built in,
 * and every number as an f32 holds it (a `Mix` prints an FX param's f32, a snapshot the value it was sent
 * as: one mix must give one part). */
function mixPart(volume: number, muted: boolean, dubFeedback: number, pan: number, fx: readonly FxState[]): string {
  const effects = fx.map((s) => [s.bypassed, ...Object.keys(s.params).sort().map((key) => Math.fround(s.params[key]))]);
  return `${Math.fround(volume)}:${Number(muted)}:${Math.fround(dubFeedback)}:${Math.fround(pan)}:${JSON.stringify(effects)}`;
}

/** The committed audio alone: the master and each loop's length and revision, without transport or mix. */
function committedAudio(parts: FingerprintParts): string {
  return `${parts.master}|${parts.lanes.map((l) => (l.loop ? `${l.length}:${l.revision}` : '-')).join('|')}`;
}

function joinFingerprint(parts: FingerprintParts, mixOf: (i: number) => string): string {
  return `${parts.master}|${parts.lanes.map((l) => (l.loop ? `${l.head}:${mixOf(l.index)}` : l.head)).join('|')}`;
}

/**
 * What a save of `snapshot` records as saved: the inspection it was taken for, with each lane's
 * transport state and mix as the snapshot carries them (the engine's where it pinned the loops), not as
 * inspected before. A state or mix that changed between the two (PLAYING inspected, STOPPED pinned) then
 * leaves the jam dirty when it is back where it was inspected. The revision and length stay the
 * inspection's: a loop that changed after it is dirty by its revision.
 */
function persistedFingerprint(inspected: JamFingerprint, snapshot: StemSnapshot): string {
  const lanes = inspected.parts.lanes.map((lane) => {
    const t = lane.loop ? snapshot.tracks.find((track) => track.index === lane.index) : undefined;
    return t ? { ...lane, head: laneHead(lane.index, t.state, lane.length, lane.revision) } : lane;
  });
  return joinFingerprint({ ...inspected.parts, lanes }, (i) => {
    const t = snapshot.tracks.find((track) => track.index === i);
    return t ? mixPart(t.volume, t.muted, t.dubFeedback ?? 1, t.pan ?? 0, t.fx) : 'none';
  });
}

/** The outcome of the startup restore; `keptAt`: the latest jam's rate when it is not this device's. */
interface Restore {
  restored: boolean;
  keptAt: number | null;
}

let database: Promise<IDBDatabase> | null = null;
let operation: Promise<void> = Promise.resolve();
let readyPromise: Promise<void> = Promise.resolve();
let stopActive: (() => void) | null = null;
/** The looper the recovery reads and restores into; `start` sets it. */
let source: SessionSource | null = null;

/** The looper `start` set; a call before it is a bug. */
function jam(): SessionSource {
  if (!source) throw new Error('recovery has not started');
  return source;
}
/** Whether `start` ever ran: before it, `flush` must not replace a recovery nothing has tried to restore. */
let started = false;
/** Preserve the last valid archive while live state still matches a failed restore's rollback. */
let failedRestoreFingerprint = '';
/** The rate of the jam in `LATEST`: null when there is none, undefined until read (or unreadable). */
let latestRate: number | null | undefined;
/** A failed first read leaves the scan due before any save or clear can replace an unseen jam. */
let startupScanPending = false;
/** `LATEST` is the jam a restore loaded, and no save has yet compared it with what the engine holds. */
let restoredUnchecked = false;
/** These rates have left the engine or failed to load. A new take must preserve their unseen archive. */
const unrestoredRates = new Set<number>();
// A dropped-engine frame can carry a clear already being written on the recovery queue.
const spentClears = new WeakSet<ClearToken>();

/** Each loop the last save holds: its lane and the revision it had (`holdForUndo`). Null until the first save
 * after a start, a restore or an undone clear: the copy then holds what was loaded, and misses what the player
 * has closed since (`takesAtLoad`, `SessionSource.takes`). */
let savedLoops: Map<number, number> | null = null;
let takesAtLoad = 0;
/** `saveUnsaved` of the recovery that runs. */
let saveDirty: (() => void) | null = null;

/** A saved jam a clear deleted; `partial`: the clear took a loop this copy does not hold. */
interface UndoCopy {
  bytes: ArrayBuffer;
  rate: number;
  partial: boolean;
}

/** The saved jam the player's last clear-to-empty deleted, held for one undo; null when none. */
let undoCopy: UndoCopy | null = null;
/** The copy an undo loaded, until a save holds the jam again: the clear deleted it from disk, so while
 * saves fail (a full disk) a second clear has nothing else to come back to. */
let broughtBack: UndoCopy | null = null;
const [undoRate, setUndoRate] = createSignal<number | null>(null);
function holdUndo(copy: UndoCopy | null): void {
  undoCopy = copy;
  setUndoRate(copy?.rate ?? null);
}

function spendClear(token: ClearToken): void {
  spentClears.add(token);
  broughtBack = null;
  jam().spendClear(token);
}

function openDatabase(): Promise<IDBDatabase> {
  if (database) return database;
  database = new Promise<IDBDatabase>((resolve, reject) => {
    const request = indexedDB.open(DB_NAME, DB_VERSION);
    request.onupgradeneeded = () => {
      if (!request.result.objectStoreNames.contains(STORE)) {
        request.result.createObjectStore(STORE, { keyPath: 'key' });
      }
    };
    request.onsuccess = () => {
      request.result.onversionchange = () => {
        request.result.close();
        database = null;
      };
      resolve(request.result);
    };
    request.onerror = () => reject(request.error ?? new Error('IndexedDB open failed'));
  }).catch((error) => {
    // Cache successful/in-flight opens, never a failure that would disable saving until reload.
    database = null;
    throw error;
  });
  return database;
}

function transactionDone(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    // A failed request aborts its transaction, and only then does `tx.error` name why (a full disk).
    tx.onabort = () => reject(tx.error ?? new Error('IndexedDB transaction aborted'));
  });
}

function requestResult<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error('IndexedDB request failed'));
  });
}

/** What the store holds is no recovery record: no retry reads it. */
class InvalidRecord extends Error {}

async function readRecord(key: string): Promise<RecoveryRecord | null> {
  const db = await openDatabase();
  const tx = db.transaction(STORE, 'readonly');
  const done = transactionDone(tx);
  // Observe both failures immediately: an aborted request also rejects its transaction.
  const [value] = await Promise.all([requestResult(tx.objectStore(STORE).get(key)), done]);
  if (value === undefined) return null;
  const record = value as Partial<RecoveryRecord>;
  if (
    record.key !== key ||
    typeof record.savedAt !== 'number' ||
    !(record.bytes instanceof ArrayBuffer) ||
    (record.rate !== undefined && typeof record.rate !== 'number')
  ) {
    throw new InvalidRecord('Saved recovery data has an invalid shape');
  }
  return record as RecoveryRecord;
}

/** One write transaction: `place` puts its requests on the store. One that throws as it is placed (a
 * quota error) aborts the transaction, so none of its writes land without the others. */
async function write(place: (store: IDBObjectStore) => void): Promise<void> {
  const db = await openDatabase();
  const tx = db.transaction(STORE, 'readwrite');
  const done = transactionDone(tx);
  try {
    place(tx.objectStore(STORE));
  } catch (error) {
    tx.abort();
    await done.catch(() => undefined);
    throw error;
  }
  await done;
}

/** A record's sample rate: stored, or read from its archive's session.json (undefined if unreadable). */
function recordRate(record: RecoveryRecord): number | undefined {
  if (record.rate !== undefined) return record.rate;
  try {
    const entry = parseZip(new Uint8Array(record.bytes)).find((e) => e.name.endsWith('-session.json'));
    const rate: unknown = entry && (JSON.parse(new TextDecoder().decode(entry.data)) as { sampleRate?: unknown }).sampleRate;
    return typeof rate === 'number' ? rate : undefined;
  } catch {
    return undefined;
  }
}

/** A known rate that is not `rate`: that jam cannot play here, and waits for a launch at its own. */
const elsewhere = (known: number | null | undefined, rate: number): known is number => typeof known === 'number' && known !== rate;

async function readLatest(): Promise<RecoveryRecord | null> {
  const latest = await readRecord(LATEST);
  latestRate = latest ? recordRate(latest) : null;
  if (startupScanPending) {
    await markStartupArchives();
    startupScanPending = false;
  }
  return latest;
}

async function latestRateNow(): Promise<number | null | undefined> {
  if (latestRate === undefined || startupScanPending) await readLatest();
  return latestRate;
}

// Only a collision uses numeric array keys. The old jam stays behind the newer one until a clear,
// including across a restart. Another collision pushes one more jam without replacing either.
const conflictsAt = (rate: number) => IDBKeyRange.bound([rate, 0], [rate, Infinity]);

function keepBeforeReplacing(store: IDBObjectStore, key: string, rate: number): void {
  const old = store.get(key);
  const last = store.openKeyCursor(conflictsAt(rate), 'prev');
  last.onsuccess = () => {
    if (!old.result) return;
    const sequence = last.result ? (last.result.key as number[])[1] + 1 : 1;
    store.add({ ...old.result, key: [rate, sequence] });
  };
}

/** Save a jam at `rate` as the latest. It supersedes the jam kept at its rate, and a latest at another
 * rate moves to that rate's key. A refused restore keeps the earlier jam in this same transaction. */
async function saveLatest(bytes: Uint8Array<ArrayBuffer>, rate: number): Promise<void> {
  const from = await latestRateNow();
  const record: RecoveryRecord = { key: LATEST, savedAt: Date.now(), rate, bytes: bytes.buffer };
  await write((store) => {
    if (unrestoredRates.has(rate)) {
      // Another rate may have been cleared, leaving only this rate's kept slot.
      const previous = from === null || elsewhere(from, rate) ? keptKey(rate) : LATEST;
      keepBeforeReplacing(store, previous, rate);
    }
    if (elsewhere(from, rate)) {
      // Read before the put below replaces it; moved aside once read.
      const previous = store.get(LATEST);
      previous.onsuccess = () => {
        const old = previous.result as RecoveryRecord | undefined;
        if (old) store.put({ ...old, key: keptKey(from), rate: from } satisfies RecoveryRecord);
      };
    }
    store.put(record);
    store.delete(keptKey(rate));
  });
  latestRate = rate;
  unrestoredRates.delete(rate);
}

/** Clear the live jam at this rate. True when a previously unplayed jam now occupies its slot. */
async function deleteJam(rate: number): Promise<boolean> {
  const mine = !elsewhere(await latestRateNow(), rate);
  // The player cleared the new take before its first save. Its predecessor is still in place.
  if (unrestoredRates.has(rate)) return true;
  let recovered = false;
  await write((store) => {
    if (mine) store.delete(LATEST);
    store.delete(keptKey(rate));
    const last = store.openCursor(conflictsAt(rate), 'prev');
    last.onsuccess = () => {
      const cursor = last.result;
      if (!cursor) return;
      store.put({ ...cursor.value, key: mine ? LATEST : keptKey(rate) });
      cursor.delete();
      recovered = true;
    };
  });
  if (mine) latestRate = recovered ? rate : null;
  return recovered;
}

/** The jam kept at `rate`, just restored, becomes the latest; a `latest` at another rate moves to its own
 * key. */
async function promote(kept: RecoveryRecord, rate: number, latest: RecoveryRecord | null): Promise<void> {
  const from = latestRate;
  await write((store) => {
    if (latest && typeof from === 'number') store.put({ ...latest, key: keptKey(from), rate: from } satisfies RecoveryRecord);
    store.put({ ...kept, key: LATEST, rate } satisfies RecoveryRecord);
    store.delete(keptKey(rate));
  });
  latestRate = rate;
}

/** Serialize restore/save/delete so a slow IndexedDB write can never overtake a newer snapshot. */
function serialized<T>(task: () => Promise<T>): Promise<T> {
  const next = operation.then(task, task);
  operation = next.then(() => undefined, () => undefined);
  return next;
}

/**
 * Cheap metadata-only dirty check of the committed jam. A lane with no loop (EMPTY, or a take in
 * flight) gives only its revision; a lane mid-overdub reads as the loop it plays, which the save holds
 * until the layer commits. PCM is copied only inside persistCurrent().
 */
function inspectJam(): JamFingerprint {
  const master = jam().masterFramesValue();
  let blank = master === 0;
  let committed = false;
  const lanes: FingerprintParts['lanes'] = [];

  for (let i = 0; i < jam().trackCount; i++) {
    const state = jam().stateOf(i);
    const revision = jam().revision(i);
    if (state !== 'EMPTY') blank = false;
    const loop = state !== 'EMPTY' && state !== 'RECORDING';
    const length = loop ? jam().trackInfo(i).lengthFrames : 0;
    if (loop) committed = true;
    lanes.push({ index: i, head: laneHead(i, state, length, revision), loop, length, revision });
  }

  const parts = { master: committed ? String(master) : '-', lanes };
  const value = joinFingerprint(parts, (i) =>
    mixPart(jam().trackVolume(i), jam().trackMuted(i), jam().trackDubFeedback(i), jam().trackPan(i), jam().fxState(i)),
  );
  return { value, blank, committed, parts };
}

/**
 * Keep what the clear `token` is about to delete for one undo, also when a save still missed a loop it took
 * (`partial`): an older jam is worth more than none. A new take cleared before its first save deletes
 * nothing: its unplayed predecessor comes back instead (`deleteJam`). A failed read throws, so nothing is
 * deleted unheld and the clear is tried again.
 */
async function holdForUndo(token: ClearToken): Promise<void> {
  const from = await latestRateNow();
  if (unrestoredRates.has(token.rate)) return;
  const record = await readRecord(elsewhere(from, token.rate) ? keptKey(token.rate) : LATEST).catch((error: unknown) => {
    if (error instanceof InvalidRecord) return null;
    throw error;
  });
  const bytes = record?.bytes ?? (broughtBack?.rate === token.rate ? broughtBack.bytes : null);
  const whole = savedLoops
    ? token.loops.every(({ lane, revision }) => savedLoops!.get(lane) === revision)
    : jam().takes() === takesAtLoad;
  holdUndo(bytes && { bytes, rate: token.rate, partial: !whole });
}

/** Nothing is committed. The player's clear that emptied the looper deletes the jam at the rate it emptied,
 * once (its device may have stopped since); a looper that was replaced keeps it. */
async function forgetJam(): Promise<void> {
  const token = jam().clearToken();
  if (token) {
    await holdForUndo(token);
    const recover = await deleteJam(token.rate);
    spendClear(token);
    if (recover && jam().sampleRate() === token.rate) await restoreAt(token.rate, jam().loadSession);
  }
  failedRestoreFingerprint = '';
}

/** Persist the jam `snapshot` inspected; resolves with the fingerprint that now counts as saved: the
 * saved snapshot's (`persistedFingerprint`), else the inspected one. */
async function persistCurrent(snapshot = inspectJam()): Promise<string> {
  if (failedRestoreFingerprint && snapshot.value === failedRestoreFingerprint) return snapshot.value;
  // "Nothing committed" is decided BEFORE the grid is validated. A first take in flight has no loop and
  // the master grid is still 0 frames: the whole-bar check below would reject that as a save failure and
  // the close guard would warn about losing loops that never existed.
  if (!snapshot.committed) {
    await forgetJam();
    return snapshot.value;
  }
  const committed = await jam().exportSnapshot();
  if (committed.tracks.length === 0) {
    await forgetJam();
    return snapshot.value;
  }
  // The first save after a restore keeps the archive when the jam did not move, and only then.
  await saveSnapshot(committed, restoredUnchecked);
  restoredUnchecked = false;
  savedLoops = new Map(snapshot.parts.lanes.filter((l) => l.loop).map((l) => [l.index, l.revision]));
  return persistedFingerprint(snapshot, committed);
}

/** `LATEST`'s archive when it may hold a jam at `rate`, for the session worker to compare a snapshot with
 * (`latestHolds`, `recovery-worker.ts`): the stems to the byte, and the session but for when it was
 * written, every number as an f32 holds it (`mixPart`). Null when it cannot hold one, or is unreadable: a
 * needless save costs less than a lost take. */
async function latestArchive(rate: number): Promise<ArrayBuffer | null> {
  if (latestRate === null || elsewhere(latestRate, rate)) return null;
  return (await readRecord(LATEST).catch(() => null))?.bytes ?? null;
}

/** Save `committed` (it holds a loop) as the latest jam at its rate. */
async function saveSnapshot(committed: StemSnapshot, compareRestored = false): Promise<void> {
  const rate = committed.sampleRate;
  const bpm = committed.bpm;
  const masterFrames = committed.masterLengthFrames;
  const bars = snapshotBars(committed);
  // Before any compare: a saved jam is whole bars, so a grid that is not cannot be one.
  if (!Number.isInteger(bars) || bars < 1) {
    const { num, den } = committed.meter;
    throw new Error(`Current loop grid is not whole bars (${masterFrames} frames at ${bpm} BPM in ${num}/${den})`);
  }
  // A failed switch may leave the same jam live. Keeping it as its own predecessor would undo CLEAR ALL.
  const latest = compareRestored || unrestoredRates.has(rate) ? await latestArchive(rate) : null;
  // The snapshot holds copies of the PCM with each lane's state as it was read; the worker compares and
  // encodes them off the UI thread. The serialized save queue keeps a slow encode/write from overtaking a
  // newer save or CLEAR ALL.
  const bytes = await encodeRecovery({ snapshot: committed, meta: { bpm, bars }, base: exportBase(), ...(latest ? { latest } : {}) });
  if (bytes) await saveLatest(bytes, rate);
  else unrestoredRates.delete(rate); // `LATEST` already holds it.
  broughtBack = null;
  failedRestoreFingerprint = '';
}

// The latest record carries its rate; older jams name theirs in their keys. Only read the keys,
// since other rates' PCM may be large. Each stays protected until its own restore or save.
async function markStartupArchives(): Promise<void> {
  if (typeof latestRate === 'number') unrestoredRates.add(latestRate);
  const db = await openDatabase();
  const tx = db.transaction(STORE, 'readonly');
  const keys = tx.objectStore(STORE).getAllKeys(IDBKeyRange.bound(KEPT_PREFIX, `${KEPT_PREFIX}\uffff`));
  const [kept] = await Promise.all([requestResult(keys), transactionDone(tx)]);
  for (const key of kept) {
    const rate = Number(String(key).slice(KEPT_PREFIX.length));
    if (rate > 0 && key === keptKey(rate)) unrestoredRates.add(rate);
  }
}

/** Restore the jam at the running rate into a blank looper: the latest one, or else the one kept at this
 * rate, which then becomes the latest. */
async function restoreLatestImpl(rebuilt?: SessionSource, startup = false): Promise<Restore> {
  try {
    const from = rebuilt ?? jam();
    const rate = from.sampleRate();
    if (startup) startupScanPending = true;
    const latest = await readLatest();
    const here = latest && !elsewhere(latestRate, rate) ? latest : null;
    const kept = here ? null : await readRecord(keptKey(rate));
    const saved = here ?? kept;
    // After a rate change the feed may still show the previous engine. The new engine checks its
    // own empty-lane precondition atomically when it takes the load.
    if (!saved || (!rebuilt && !inspectJam().blank)) {
      failedRestoreFingerprint = '';
      return { restored: false, keptAt: !saved && elsewhere(latestRate, rate) ? latestRate : null };
    }
    const takes = from.takes();
    // The import takes the archive's buffer; a kept jam's is written again as the latest (`promote`).
    await importSession(saved === kept ? new Uint8Array(saved.bytes) : saved.bytes, from);
    if (saved === kept) await promote(kept, rate, latest);
    unrestoredRates.delete(rate);
    restoredUnchecked = true;
    savedLoops = null;
    takesAtLoad = takes;
    failedRestoreFingerprint = '';
    console.info(`[autosave] restored local recovery from ${new Date(saved.savedAt).toISOString()}`);
    return { restored: true, keptAt: null };
  } catch (error) {
    const current = inspectJam();
    // Avoid retrying the same blank state. A live take that beat the restore still needs to save.
    failedRestoreFingerprint = current.blank ? current.value : '';
    throw error;
  }
}

async function restoreAt(rate: number, loadSession: SessionSource['loadSession']): Promise<void> {
  try {
    await restoreLatestImpl({ ...jam(), sampleRate: () => rate, loadSession });
    unrestoredRates.delete(rate);
  } catch (error) {
    unrestoredRates.add(rate);
    reportFailure('Jam recovery failed after a rate change', 'Could not load the saved loops. Any new takes are saved separately. Clearing all the new takes deletes them and retries loading the saved loops.', error);
  }
}

/** The owner can report a rebuild even when the fallback never opened a stream. Remember the
 * departed rate on the save queue, behind any save of the old engine. A clear from before the reset
 * still belongs to that engine and must precede protection of whatever remains. */
function loopsDropped(rate: number, clear: ClearToken | null): void {
  if (!started) return;
  void serialized(async () => {
    try {
      if (clear?.rate === rate && !spentClears.has(clear)) {
        await holdForUndo(clear);
        await deleteJam(rate);
        spendClear(clear);
      }
    } finally {
      unrestoredRates.add(rate);
    }
  }).catch((error) => reportFailure('Jam recovery failed after device loss', 'Could not clear the saved loops after the device disconnected.', error));
}

/** An intact, closed engine may reopen immediately or on the player's next pick. */
async function restoreOnOpen(rate: number, previousRate: number, loadSession: SessionSource['loadSession']): Promise<void> {
  if (rate === previousRate) {
    if (!unrestoredRates.has(rate)) return;
    // The worker answers null when the latest holds the snapshot (it encodes only one that it does not).
    const intact = await jam().exportSnapshot().then(async (snapshot) => {
      if (snapshot.sampleRate !== rate || snapshot.tracks.length === 0) return false;
      const latest = await latestArchive(rate);
      const meta = { bpm: snapshot.bpm, bars: snapshotBars(snapshot) };
      return latest !== null && (await encodeRecovery({ snapshot, meta, base: exportBase(), latest })) === null;
    }).catch(() => false);
    if (intact) {
      unrestoredRates.delete(rate);
      return;
    }
  }
  await restoreAt(rate, loadSession);
}

/** Already on the save queue. A clear can retry after a storage failure; opening audio still proceeds. */
async function clearBeforeOpen(): Promise<void> {
  if (!jam().clearToken()) return;
  try {
    await forgetJam();
  } catch (error) {
    reportFailure('Jam recovery clear failed before device open', 'Could not clear the saved loops before opening the audio device.', error);
  }
}

/** A native ASIO switch can reopen the device before the UI's own open. */
async function flushPendingClear(): Promise<void> {
  if (started && jam().clearToken()) await serialized(clearBeforeOpen);
}

/**
 * Keep a device open and any restore it needs on the save queue together. A close or autosave
 * during the open must not save the returning engine before its archive has been offered to it.
 * `open` publishes the device that runs before resolving. The native load checks its own lanes.
 */
function withDeviceOpen<T extends { sampleRate: number }>(
  open: () => Promise<T>,
  loadSession: SessionSource['loadSession'],
  runningAfterFailure?: () => Promise<T | null>,
): Promise<T> {
  return serialized(async () => {
    if (!started) return open(); // Boot starts recovery after the first successful open.
    await clearBeforeOpen();
    const previousRate = jam().sampleRate();
    let device: T;
    try {
      device = await open();
    } catch (error) {
      if (runningAfterFailure) {
        // A forced open can build the new engine before the driver fails. Its owner may already
        // have reopened the original rate in an empty engine, or there may be no device yet.
        unrestoredRates.add(previousRate);
        const running = await runningAfterFailure().catch((statusError: unknown) => {
          console.error('[autosave] could not read the device after a failed rate switch', statusError);
          return null;
        });
        if (running) await restoreOnOpen(running.sampleRate, previousRate, loadSession);
      }
      throw error;
    }
    if (runningAfterFailure && device.sampleRate !== previousRate) unrestoredRates.add(previousRate);
    await restoreOnOpen(device.sampleRate, previousRate, loadSession);
    return device;
  });
}

function reportFailure(log: string, toast: string, error: unknown): void {
  console.error(`[autosave] ${log}`, error);
  notifyError(toast, error);
}

/** Whether a save failed for want of room: an export to the same disk would fail too. */
function outOfSpace(error: unknown): boolean {
  if (!(error instanceof Error || error instanceof DOMException)) return false;
  return error.name === 'QuotaExceededError' || /quota|(disk|database).*full|no space|not enough space/i.test(error.message);
}

const kHz = (rate: number) => `${rate / 1000} kHz`;

/** The latest jam is at another rate than the device's: it stays, and the player hears why. */
function reportKept(rate: number): void {
  const running = jam().sampleRate();
  console.info(`[autosave] the recovery holds loops recorded at ${rate} Hz and the device runs at ${running} Hz: kept`);
  notifyNote(
    'Loops kept in recovery',
    `This device runs at ${kHz(running)}. To restore your loops, ` +
      `select a ${kHz(rate)} device in Audio Settings or restart at that rate.`,
  );
}

/** Start recovery for `from`: restore the saved jam, then save on each quiet change. Returns the stop. */
function start(from: SessionSource): () => void {
  if (stopActive) return stopActive;
  source = from;
  started = true;
  let stopped = false;
  let timer: ReturnType<typeof setInterval> | null = null;
  let observed = '';
  let saved = '';
  let quietSince = performance.now();
  let saving = false;
  /** `saveUnsaved` was asked for during a save, which may not hold the newest loop: look again after it. */
  let saveAgain = false;
  let retryDelay = 0;
  let retryAt = 0;
  let saveInitial = false;
  let audio = '';
  /** Unsaved committed audio skips the quiet window, including on retries. */
  let urgent = false;
  /** The committed audio that needs no word about a failed save: a save holds it, or its failure was told. */
  let settledAudio = '';
  /** A failed save was told, and none has worked since. */
  let toldFailure = false;

  readyPromise = serialized(() => restoreLatestImpl(undefined, true))
    .then(({ restored, keptAt }) => {
      // If a user-created/imported jam beat restore to the all-empty precondition, make that live
      // state the next autosave candidate instead of assuming the older IndexedDB record matches it.
      // So too after a restore: a take can commit while its load waits, and the feed can show the loops
      // after it answered, so what inspects now is not known to be the archive (the first save compares it
      // with the archive in the session worker, `latestArchive`).
      saveInitial = restored || !inspectJam().blank;
      if (keptAt !== null) reportKept(keptAt);
    })
    .catch((error) => {
      // A user gesture can legitimately beat startup restore to the all-empty precondition. In that
      // case their live work becomes the latest recovery at the next stable commit.
      saveInitial = !inspectJam().blank;
      if (!saveInitial) reportFailure('Jam recovery could not be restored', 'Could not restore the last jam. Restart BleepLoop before recording to try again.', error);
    })
    .then(() => {
      if (stopped) return;
      const initial = inspectJam();
      observed = initial.value;
      audio = committedAudio(initial.parts);
      saved = saveInitial ? '' : initial.value;
      quietSince = performance.now();

      const save = (current: JamFingerprint): void => {
        saving = true;
        const currentAudio = committedAudio(current.parts);
        void serialized(() => persistCurrent(current))
          .then((persisted) => {
            saved = persisted;
            urgent = false;
            retryDelay = 0;
            retryAt = 0;
            settledAudio = currentAudio;
            // Not after a clear, whose "save" is a deletion: the next loop's save tells it then.
            if (toldFailure && current.committed && inspectJam().committed) {
              toldFailure = false;
              notifyNote('The loops are saved again.');
            }
          })
          .catch((error) => {
            // Retry a fresh snapshot after backoff. A take or layer that fails is told once, a clear
            // once a streak; a mix change reaches the log alone.
            if (current.committed && currentAudio !== settledAudio) {
              settledAudio = currentAudio;
              toldFailure = true;
              reportFailure(
                'Jam autosave failed',
                outOfSpace(error)
                  ? 'Could not save the loops for recovery. Free some space on the disk to keep them.'
                  : 'Could not save the loops for recovery. Export them to keep them.',
                error,
              );
            } else if (retryDelay === 0 && !current.committed) {
              reportFailure('Jam recovery clear failed', 'Could not clear the saved loops. Trying again.', error);
            } else if (retryDelay === 0) {
              console.error('[autosave] Jam autosave failed', error);
            }
            retryDelay = retryDelay === 0 ? RETRY_MS : Math.min(retryDelay * 2, MAX_RETRY_MS);
            retryAt = performance.now() + retryDelay;
          })
          .finally(() => {
            saving = false;
            if (!saveAgain) return;
            saveAgain = false;
            saveDirty?.();
          });
      };

      saveDirty = () => {
        if (saving) {
          saveAgain = true;
          return;
        }
        const current = inspectJam();
        if (current.committed && current.value !== saved) save(current);
      };

      timer = setInterval(() => {
        const current = inspectJam();
        // The undo copy lasts while the looper stays blank. A UI-thread timer, not an audio path, so this
        // signal write keeps invariant 6.
        if (undoCopy && !current.blank) holdUndo(null);
        if (saving) return;
        const now = performance.now();
        const nextAudio = committedAudio(current.parts);
        if (nextAudio !== audio) {
          // Only a new audio commit can jump an outstanding retry deadline.
          retryAt = 0;
          audio = nextAudio;
          urgent = true;
        }
        if (current.value !== observed) {
          observed = current.value;
          quietSince = now;
        }
        if (current.value === saved) {
          retryDelay = 0;
          retryAt = 0;
          urgent = false;
          return;
        }
        if (now < retryAt || (!urgent && now - quietSince < QUIET_MS)) return;
        save(current);
      }, POLL_MS);
    });

  stopActive = () => {
    stopped = true;
    if (timer !== null) clearInterval(timer);
    timer = null;
    saveDirty = null;
    stopActive = null;
  };
  return stopActive;
}

/** Load the jam the last clear deleted back into the blank looper at its own rate; it then saves as any
 * live jam does. A failed load keeps the copy for another try. */
async function undoClearImpl(): Promise<void> {
  const copy = undoCopy;
  if (!copy || copy.rate !== jam().sampleRate() || !inspectJam().blank) return;
  try {
    const takes = jam().takes();
    // The import takes the buffer it is handed: give it a copy, so a failed load keeps the undo.
    await importSession(copy.bytes.slice(0), jam());
    savedLoops = null;
    takesAtLoad = takes;
    if (undoCopy === copy) holdUndo(null);
    broughtBack = copy;
    if (copy.partial) notifyNote('Brought back the last saved loops. The newest loop is missing: it was not saved in time.');
  } catch (error) {
    reportFailure('Bringing back the cleared jam failed', 'Could not bring back the cleared loops.', error);
  }
}

/** Force the latest coherent committed state to disk, including deletion after a player's CLEAR ALL. A
 * no-op before `start`: an empty looper that never tried the restore must not delete the saved jam (engine
 * mode starts recovery only once its device runs). */
async function flush(): Promise<void> {
  if (!started) return;
  await readyPromise;
  await serialized(async () => void (await persistCurrent()));
}

/**
 * Before quitting or switching devices, trust the engine snapshot even if the feed still shows
 * RECORDING for a committed take. Snapshot failures leave recovery untouched and reach the caller.
 * Only a quit applies a pending clear here. An empty device must never erase the jam it left behind.
 */
async function saveBefore(reason: 'quit' | 'deviceSwitch'): Promise<void> {
  if (!started) return;
  await readyPromise;
  await serialized(async () => {
    const token = jam().clearToken();
    const committed = await jam().exportSnapshot();
    if (committed.tracks.length === 0) {
      if (reason === 'quit') await forgetJam();
      return;
    }
    await saveSnapshot(committed);
    // A clear from before this loop can no longer delete it. A newer clear still stands.
    if (token) spendClear(token);
  });
}

export const autosave = {
  start,
  /** Resolves when the one startup restore attempt has completed. */
  ready: () => readyPromise,
  flush,
  /** A clear's first press, by any hand: save now, in the background, what the poll would save later. Does
   * nothing for a jam already saved. */
  saveUnsaved: () => saveDirty?.(),
  quitSave: () => saveBefore('quit'),
  saveNow: () => saveBefore('deviceSwitch'),
  withDeviceOpen,
  loopsDropped,
  flushPendingClear,
  restoreLatest: () => serialized(async () => (await restoreLatestImpl()).restored),
  /** Delete every saved jam, the kept ones too. */
  clearSaved: () => serialized(async () => {
    await write((store) => {
      store.clear();
    });
    latestRate = null;
    startupScanPending = false;
    unrestoredRates.clear();
    failedRestoreFingerprint = '';
  }),
  /** Bring back the jam the last clear deleted (`undoRate`). */
  undoClear: () => serialized(undoClearImpl),
  /** The rate of the jam held for `undoClear`, reactive; null when there is none. */
  undoRate,
  /** Drop the undo copy: a lane left EMPTY (a take or its count-in, an import), seen on the feed at once
   * rather than at the next poll. */
  dropUndo: () => holdUndo(null),
  /** A latest jam is saved (whatever its rate). */
  hasSaved: async () => (await readRecord(LATEST)) !== null,
} as const;
