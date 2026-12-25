/**
 * Best-effort localStorage number persistence — ONE home for the read-validate-default /
 * write-and-swallow pattern the master and click levels, the slots' gains and the stage view's look
 * rely on. localStorage can throw (private mode / disabled storage), so both directions swallow and
 * fall back; a stored value outside [min, max] (or non-numeric garbage) falls back to the default
 * rather than poisoning the audio path with an out-of-range gain.
 */

/** Whether a read of storage threw on this page: a value read since may be a default the player never chose, so
 * the rig record's one import waits for another launch (`rig-recall.ts` `importRig`). One flag for every key:
 * storage fails as a whole. A malformed value is none stored, not a failed read. */
let readFailed = false;
export const storageReadFailed = (): boolean => readFailed;
export function noteFailedRead(): void {
  readFailed = true;
}

export function readStoredNumber(key: string, def: number, min: number, max: number): number {
  try {
    const raw = localStorage.getItem(key);
    if (raw === null) return def;
    const v = Number(raw);
    return Number.isFinite(v) && v >= min && v <= max ? v : def;
  } catch {
    noteFailedRead();
    return def;
  }
}

export function writeStoredNumber(key: string, v: number): void {
  try {
    localStorage.setItem(key, String(v));
  } catch {
    /* persistence is best-effort */
  }
}
