// Recovery's store (IndexedDB) as both of its threads use it: the page (`autosave.ts`), which decides what is
// saved and when, and does every delete, promotion and read but one; and the session worker (`recovery-worker.ts`),
// which reads the latest jam ahead at boot and writes each save, since cloning a full jam's archive into the store would hold the page's thread for
// up to 0.4 s. A worker loads this file: no Solid, Tauri or notify import.

const DB_NAME = 'bleeploop';
const DB_VERSION = 1;
export const STORE = 'recovery';
/** The most recent jam, whatever its rate. */
export const LATEST = 'latest';
/** The key of the jam kept at `rate` while `LATEST` holds one at another rate. */
export const KEPT_PREFIX = 'kept-';
export const keptKey = (rate: number) => `${KEPT_PREFIX}${rate}`;

export interface RecoveryRecord {
  key: string;
  savedAt: number;
  /** The jam's sample rate, which every release stored; undefined reads as unknown (`latestRate`). */
  rate?: number;
  bytes: ArrayBuffer;
}

let database: Promise<IDBDatabase> | null = null;

export function openDatabase(): Promise<IDBDatabase> {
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

export function transactionDone(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    // A failed request aborts its transaction, and only then does `tx.error` name why (a full disk).
    tx.onabort = () => reject(tx.error ?? new Error('IndexedDB transaction aborted'));
  });
}

export function requestResult<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error('IndexedDB request failed'));
  });
}

/** What the store holds is no recovery record: no retry reads it. */
export class InvalidRecord extends Error {}

export async function readRecord(key: string): Promise<RecoveryRecord | null> {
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
export async function write(place: (store: IDBObjectStore) => void): Promise<void> {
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

/** A known rate that is not `rate`: that jam cannot play here, and waits for a launch at its own. */
export const elsewhere = (known: number | null | undefined, rate: number): known is number => typeof known === 'number' && known !== rate;

// Only a collision uses numeric array keys. The old jam stays behind the newer one until a clear,
// including across a restart. Another collision pushes one more jam without replacing either.
export const conflictsAt = (rate: number) => IDBKeyRange.bound([rate, 0], [rate, Infinity]);

function keepBeforeReplacing(store: IDBObjectStore, key: string, rate: number): void {
  const old = store.get(key);
  const last = store.openKeyCursor(conflictsAt(rate), 'prev');
  last.onsuccess = () => {
    if (!old.result) return;
    const sequence = last.result ? (last.result.key as number[])[1] + 1 : 1;
    store.add({ ...old.result, key: [rate, sequence] });
  };
}

/** What the page knows of the recovery a save goes into. */
export interface SavePlan {
  /** The rate of the jam in `LATEST`: null when there is none, undefined when it is unreadable. */
  from: number | null | undefined;
  /** The jam already saved at this rate was never played back: keep it behind the new one. */
  keepUnplayed: boolean;
}

/** Save a jam at `rate` as the latest. It supersedes the jam kept at its rate, and a latest at another
 * rate moves to that rate's key. A refused restore keeps the earlier jam in this same transaction. */
export async function saveLatest(bytes: Uint8Array<ArrayBuffer>, rate: number, { from, keepUnplayed }: SavePlan): Promise<void> {
  const record: RecoveryRecord = { key: LATEST, savedAt: Date.now(), rate, bytes: bytes.buffer };
  await write((store) => {
    if (keepUnplayed) {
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
}
