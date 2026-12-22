// A separate database, never a recovery schema upgrade. Older builds can keep writing
// their own rig, tones and sessions without touching these immutable snapshots.
import type { FixedSound } from './sound-fixed';
import type { ChainSound } from './sound-chain';

export type Sound = FixedSound | ChainSound;
export type SoundRow = { id: string; name: string; detail: string; used: number };

async function access<T>(write: boolean, run: (tx: IDBTransaction) => IDBRequest<T>): Promise<T> {
  const db = await new Promise<IDBDatabase>((resolve, reject) => {
    const open = indexedDB.open('bleeploop-sounds', 1);
    open.onupgradeneeded = () => {
      open.result.createObjectStore('names', { keyPath: 'id' });
      open.result.createObjectStore('sounds');
    };
    open.onerror = () => reject(open.error);
    open.onsuccess = () => resolve(open.result);
  });
  try {
    return await new Promise<T>((resolve, reject) => {
      const tx = db.transaction(['names', 'sounds'], write ? 'readwrite' : 'readonly');
      tx.onabort = () => reject(tx.error ?? new Error('Storage unavailable.'));
      try {
        const request = run(tx);
        tx.oncomplete = () => resolve(request.result);
      } catch (e) {
        tx.abort();
        reject(e);
      }
    });
  } finally {
    db.close();
  }
}

// Only read the names on open. A single plugin's settings can be many megabytes.
export const readNames = (): Promise<SoundRow[]> => access(false, (tx) => tx.objectStore('names').getAll());
export const readSound = (id: string): Promise<Sound | undefined> => access(false, (tx) => tx.objectStore('sounds').get(id));
export const storeSound = (row: SoundRow, sound: Sound) => access(true, (tx) => {
  tx.objectStore('sounds').add(sound, row.id);
  return tx.objectStore('names').add(row);
});
export const markUsed = (row: SoundRow) => access(true, (tx) => tx.objectStore('names').put(row));
