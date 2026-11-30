/**
 * OWNS: local recovery of committed loops (IndexedDB): when to save, restore or delete a jam.
 *
 * - A save holds the committed loops only, and lands while the player keeps capturing: a take in flight
 *   has no loop yet, and a lane mid-overdub is saved as its loop before the layer (the source's
 *   snapshot). It waits for `QUIET_MS` without a committed change, so a long dub costs one save.
 *   A failure retries a still-dirty jam with capped backoff.
 * - Only the player's clear that emptied the looper empties the recovery (`SessionSource.clearToken`,
 *   spent by the deletion). A looper that went empty because it was replaced (another sample rate, a
 *   fault) keeps its last jam in recovery.
 * - One jam is kept per sample rate. The engine cannot play loops at another rate (no resampling), so a
 *   jam waits for a device at its own rate. `LATEST` holds the most recent jam, and each other rate's waits
 *   under its own key (`keptKey`). A save supersedes the jam kept at its rate and moves a latest at
 *   another rate to that rate's key; a player's clear deletes its engine's rate's jam from both places;
 *   starting or switching to that rate restores its jam from either, and it becomes the latest.
 */
import { notifyError, notifyNote } from '../notify';
import { encodeRecovery } from './recovery-encode';
import { exportBase, prepareStemArchive, snapshotBars, type StemSnapshot } from './stem-archive';
import { importSession } from './import';
import type { SessionSource } from './session-source';
import type { FxState } from '../ui/state/fx-metadata';
import type { TrackState } from '../ui/state/looper-types';
import { parseZip } from './unzip';

const DB_NAME = 'bleeploop';
const DB_VERSION = 1;
const STORE = 'recovery';
/** The most recent jam, whatever its rate. */
const LATEST = 'latest';
/** The key of the jam kept at `rate` while `LATEST` holds one at another rate. */
const keptKey = (rate: number) => `kept-${rate}`;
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
/** `LATEST` is the jam a restore loaded, and no save has yet compared it with what the engine holds. */
let restoredUnchecked = false;
/** A rate switch whose restore failed must not let a later take or close replace the unseen archive. */
const unrestoredRates = new Set<number>();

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
    tx.onerror = () => reject(tx.error ?? new Error('IndexedDB transaction failed'));
    tx.onabort = () => reject(tx.error ?? new Error('IndexedDB transaction aborted'));
  });
}

function requestResult<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error('IndexedDB request failed'));
  });
}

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
    throw new Error('Saved recovery data has an invalid shape');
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

async function latestRateNow(): Promise<number | null | undefined> {
  if (latestRate === undefined) {
    const latest = await readRecord(LATEST);
    latestRate = latest ? recordRate(latest) : null;
  }
  return latestRate;
}

/** Save a jam at `rate` as the latest. It supersedes the jam kept at its rate, and a latest at another
 * rate moves to that rate's key (the transaction reads it back, the only save that copies the old
 * archive). */
async function saveLatest(bytes: Uint8Array<ArrayBuffer>, rate: number): Promise<void> {
  const from = await latestRateNow();
  const record: RecoveryRecord = { key: LATEST, savedAt: Date.now(), rate, bytes: bytes.buffer };
  await write((store) => {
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
}

/** A player's clear at `rate`: delete that rate's jam from both places. A latest at another rate is never
 * theirs to clear here. */
async function deleteJam(rate: number): Promise<void> {
  if (unrestoredRates.has(rate)) return; // A clear of the live take cannot delete the jam it never loaded.
  const mine = !elsewhere(await latestRateNow(), rate);
  await write((store) => {
    if (mine) store.delete(LATEST);
    store.delete(keptKey(rate));
  });
  if (mine) latestRate = null;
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

/** Nothing is committed. The player's clear that emptied the looper deletes the jam at the rate it emptied,
 * once (its device may have stopped since); a looper that was replaced keeps it. */
async function forgetJam(): Promise<void> {
  const token = jam().clearToken();
  if (token) {
    await deleteJam(token.rate);
    jam().spendClear(token);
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
  const held = restoredUnchecked && (await latestHolds(committed));
  restoredUnchecked = false;
  if (!held) await saveSnapshot(committed);
  return persistedFingerprint(snapshot, committed);
}

function sameBytes(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

/** `LATEST` holds `committed`: the stems to the byte, and the session but for when it was written, every
 * number as an f32 holds it (`mixPart`). Anything unreadable answers no: a needless save costs less than a
 * lost take. */
async function latestHolds(committed: StemSnapshot): Promise<boolean> {
  try {
    const latest = await readRecord(LATEST);
    if (!latest) return false;
    const entries = parseZip(new Uint8Array(latest.bytes));
    const json = entries.find((e) => e.name.endsWith('-session.json'));
    if (!json) return false;
    const base = json.name.slice(0, -'-session.json'.length);
    const meta = { bpm: committed.bpm, bars: snapshotBars(committed) };
    const { entries: stems, session } = prepareStemArchive(committed, meta, base);
    const shape = (value: unknown) =>
      JSON.stringify(value, (key, v: unknown) => (key === 'exported' ? '' : typeof v === 'number' ? Math.fround(v) : v));
    if (entries.length !== stems.length + 1) return false;
    if (shape(JSON.parse(new TextDecoder().decode(json.data))) !== shape(session)) return false;
    return stems.every((stem) => {
      const entry = entries.find((e) => e.name === stem.name);
      return entry !== undefined && sameBytes(entry.data, stem.data);
    });
  } catch {
    return false;
  }
}

/** Save `committed` (it holds a loop) as the latest jam at its rate. */
async function saveSnapshot(committed: StemSnapshot): Promise<void> {
  if (unrestoredRates.has(committed.sampleRate)) {
    throw new Error('The saved loops at this rate could not be restored. Export the current loops before closing.');
  }
  const bpm = committed.bpm;
  const masterFrames = committed.masterLengthFrames;
  const bars = snapshotBars(committed);
  if (!Number.isInteger(bars) || bars < 1) {
    const { num, den } = committed.meter;
    throw new Error(`Current loop grid is not whole bars (${masterFrames} frames at ${bpm} BPM in ${num}/${den})`);
  }
  // The snapshot holds copies of the PCM with each lane's state as it was read. The serialized save
  // queue keeps a slow encode/write from overtaking a newer save or CLEAR ALL.
  const bytes = await encodeRecovery({ snapshot: committed, meta: { bpm, bars }, base: exportBase() });
  await saveLatest(bytes, committed.sampleRate);
  failedRestoreFingerprint = '';
}

/** Restore the jam at the running rate into a blank looper: the latest one, or else the one kept at this
 * rate, which then becomes the latest. */
async function restoreLatestImpl(rebuilt?: SessionSource): Promise<Restore> {
  try {
    const from = rebuilt ?? jam();
    const rate = from.sampleRate();
    const latest = await readRecord(LATEST);
    latestRate = latest ? recordRate(latest) : null;
    const here = latest && !elsewhere(latestRate, rate) ? latest : null;
    const kept = here ? null : await readRecord(keptKey(rate));
    const saved = here ?? kept;
    // After a rate change the feed may still show the previous engine. The new engine checks its
    // own empty-lane precondition atomically when it takes the load.
    if (!saved || (!rebuilt && !inspectJam().blank)) {
      failedRestoreFingerprint = '';
      return { restored: false, keptAt: !saved && elsewhere(latestRate, rate) ? latestRate : null };
    }
    await importSession(saved.bytes, from);
    if (saved === kept) await promote(kept, rate, latest);
    restoredUnchecked = true;
    failedRestoreFingerprint = '';
    console.info(`[autosave] restored local recovery from ${new Date(saved.savedAt).toISOString()}`);
    return { restored: true, keptAt: null };
  } catch (error) {
    const current = inspectJam();
    // Protect the previous archive only while the failed restore left the looper blank. If live
    // user work won a startup race, that jam must replace the old recovery on the next save.
    failedRestoreFingerprint = current.blank ? current.value : '';
    throw error;
  }
}

/**
 * Keep a device open and any restore it needs on the save queue together. A close or autosave
 * during the open must not save the returning engine before its archive has been offered to it.
 * `open` publishes the device that runs before resolving. The native load checks its own lanes.
 */
function withDeviceOpen<T extends { sampleRate: number }>(
  open: () => Promise<T>,
  loadSession: SessionSource['loadSession'],
): Promise<T> {
  return serialized(async () => {
    if (!started) return open(); // Boot starts recovery after the first successful open.
    const from = jam();
    const previousRate = from.sampleRate();
    const device = await open();
    const rate = device.sampleRate;
    if (rate !== previousRate) {
      try {
        await restoreLatestImpl({ ...from, sampleRate: () => rate, loadSession });
        unrestoredRates.delete(rate);
      } catch (error) {
        unrestoredRates.add(rate);
        reportFailure('Jam recovery failed after a rate change', 'Could not restore the saved loops. Export any new loops before closing.', error);
      }
    }
    return device;
  });
}

function reportFailure(log: string, toast: string, error: unknown): void {
  console.error(`[autosave] ${log}`, error);
  notifyError(toast, error);
}

const kHz = (rate: number) => `${rate / 1000} kHz`;

/** The latest jam is at another rate than the device's: it stays, and the player hears why. */
function reportKept(rate: number): void {
  const running = jam().sampleRate();
  console.info(`[autosave] the recovery holds loops recorded at ${rate} Hz and the device runs at ${running} Hz: kept`);
  notifyNote(
    'Loops kept in recovery',
    `They were recorded at ${kHz(rate)}, and this audio device runs at ${kHz(running)}. ` +
      `Switch to a ${kHz(rate)} device or start BleepLoop on one to get them back.`,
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
  let retryDelay = 0;
  let retryAt = 0;
  let saveInitial = false;

  readyPromise = serialized(restoreLatestImpl)
    .then(({ restored, keptAt }) => {
      // If a user-created/imported jam beat restore to the all-empty precondition, make that live
      // state the next autosave candidate instead of assuming the older IndexedDB record matches it.
      // So too after a restore: a take can commit while its load waits, and the feed can show the loops
      // after it answered, so what inspects now is not known to be the archive (`latestHolds` decides).
      saveInitial = restored || !inspectJam().blank;
      if (keptAt !== null) reportKept(keptAt);
    })
    .catch((error) => {
      // A user gesture can legitimately beat startup restore to the all-empty precondition. In that
      // case their live work wins and the next stable commit replaces the old recovery.
      saveInitial = !inspectJam().blank;
      if (!saveInitial) reportFailure('Jam recovery could not be restored', 'Could not restore the last jam. Restart BleepLoop before recording to try again.', error);
    })
    .then(() => {
      if (stopped) return;
      const initial = inspectJam();
      observed = initial.value;
      saved = saveInitial ? '' : initial.value;
      quietSince = performance.now();

      timer = setInterval(() => {
        if (saving) return;
        const current = inspectJam();
        const now = performance.now();
        if (current.value !== observed) {
          observed = current.value;
          quietSince = now;
          // A new edit gets its usual quiet window. Returning to the saved jam ends the failure streak.
          retryAt = 0;
          if (observed === saved) retryDelay = 0;
          return;
        }
        if (current.value === saved || now < retryAt || now - quietSince < QUIET_MS) return;

        saving = true;
        void serialized(() => persistCurrent(current))
          .then((persisted) => {
            saved = persisted;
            retryDelay = 0;
            retryAt = 0;
          })
          .catch((error) => {
            // Retry a fresh snapshot after backoff. Report the first failure of the streak once.
            if (retryDelay === 0) {
              reportFailure('Jam autosave failed', 'Could not save the loops for recovery. Export them to keep them.', error);
            }
            retryDelay = retryDelay === 0 ? RETRY_MS : Math.min(retryDelay * 2, MAX_RETRY_MS);
            retryAt = performance.now() + retryDelay;
          })
          .finally(() => {
            saving = false;
          });
      }, POLL_MS);
    });

  stopActive = () => {
    stopped = true;
    if (timer !== null) clearInterval(timer);
    timer = null;
    stopActive = null;
  };
  return stopActive;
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
 * The save before the app quits (a close, an update's installer: `src/app/close-guard.ts`): what the
 * engine holds now, from its snapshot, whatever its lanes last showed here (the take the player just
 * committed may still read RECORDING on the feed). An engine holding a loop is saved, and a player's
 * clear from before that loop is spent, never deleting it; an engine holding none deletes the jam only
 * for the player's clear that emptied it, as `flush` does. A snapshot that fails rejects, whatever the
 * lanes here read (they may lag a committed take): the engine's state is unknown, so the recovery and the
 * clear stay as they are and the quit's caller decides (`quitWithSave`). A no-op before `start`, as
 * `flush`.
 */
async function quitSave(): Promise<void> {
  if (!started) return;
  await readyPromise;
  await serialized(async () => {
    const token = jam().clearToken();
    const committed = await jam().exportSnapshot();
    if (committed.tracks.length === 0) {
      await forgetJam();
      return;
    }
    await saveSnapshot(committed);
    if (token) jam().spendClear(token);
  });
}

/**
 * Save what the looper holds now, from its snapshot, whatever its lanes last showed here:
 * before a switch drops the loops. The device's stop may just have committed a take whose lane still
 * reads RECORDING (its feed frame not yet in). Saves a snapshot that holds a loop; never deletes. A no-op
 * before `start`, as `flush`.
 */
async function saveNow(): Promise<void> {
  if (!started) return;
  await readyPromise;
  await serialized(async () => {
    const token = jam().clearToken();
    const committed = await jam().exportSnapshot();
    if (committed.tracks.length === 0) return;
    await saveSnapshot(committed);
    // A loop exists again, whatever the lanes here still read: a clear from before it no longer empties
    // the looper, so a flush that sees no loop yet must not spend it on this save.
    if (token) jam().spendClear(token);
  });
}

export const autosave = {
  start,
  /** Resolves when the one startup restore attempt has completed. */
  ready: () => readyPromise,
  flush,
  quitSave,
  saveNow,
  withDeviceOpen,
  restoreLatest: () => serialized(async () => (await restoreLatestImpl()).restored),
  /** Delete every saved jam, the kept ones too. */
  clearSaved: () => serialized(async () => {
    await write((store) => {
      store.clear();
    });
    latestRate = null;
    unrestoredRates.clear();
    failedRestoreFingerprint = '';
  }),
  /** A latest jam is saved (whatever its rate). */
  hasSaved: async () => (await readRecord(LATEST)) !== null,
} as const;
