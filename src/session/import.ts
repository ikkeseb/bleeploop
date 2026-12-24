// src/session/import.ts
// SESSION-IMPORT coordinator: the read-back mate of export.ts. Takes the bytes of an exported
// BleepLoop .zip, reads and checks it (`archive-read.ts`, in the session worker: session.json, each stem WAV, the tones) and
// hands the assembled payload to the source's loadSession (the engine, which re-validates its own
// preconditions and establishes the master grid). The tones the session carries (the `plugins` list's one
// per slot, the v3 rig's one per plugin unit) come back for the caller to store once the loops are in
// (`restoreSessionTones`, `src/ui/state/slot-tones.ts`, which picks the path). Like export.ts this
// coordinator THROWS and never toasts — the UI catches + notifies. Unlike export.ts, the
// one-download-per-gesture constraint does NOT apply here: import consumes bytes the UI hands in (file
// input / drag-drop), no downloads.
import { TIME_SIGNATURES } from '../platform';
import type { SessionTones } from '../ui/state/slot-tones';
import { readArchiveInWorker } from './recovery-encode';
import type { SessionSource } from './session-source';

/**
 * Import a BleepLoop export archive into an all-EMPTY looper: read it (`readSessionArchive`, at the
 * source's rate) and hand the payload to looper.loadSession — which restores PLAYING tracks on one
 * shared grid anchor while preserving STOPPED tracks without starting sources. Throws a descriptive
 * Error on any problem (the UI catches + notifies; nothing is mutated unless every stem validated).
 * `source` is the looper to load into (`session-source.ts`). A rig unit of a kind this build does not
 * know is skipped with a log line (`docs/unit-contract.md` §8). Resolves with the tones the session
 * carries (none for an older export or a recovery), checked against session.json but not yet stored
 * anywhere: the caller hands them to `restoreSessionTones`.
 * The archive is read in the session worker (`readArchiveInWorker`), so the UI stays live while it parses
 * and decodes: an ArrayBuffer is handed to it and detached here (the file's bytes, the saved recovery's),
 * a Uint8Array is copied first and stays the caller's.
 */
export async function importSession(bytes: Uint8Array | ArrayBuffer, source: SessionSource): Promise<SessionTones> {
  const owned = bytes instanceof ArrayBuffer ? bytes : bytes.slice().buffer;
  return loadRead(await readArchiveInWorker(owned, source.sampleRate(), TIME_SIGNATURES), source);
}

/** `importSession`'s second half: load an archive the worker has read, at `source`'s rate. */
export async function loadRead({ payload, tones, unitTones, skippedKinds }: Awaited<ReturnType<typeof readArchiveInWorker>>, source: SessionSource): Promise<SessionTones> {
  // The meter is one of the offered list, as the reader returned it: by identity again past the worker's
  // copy (a 4/4 load names no meter, `engine-store.ts` `loadSession`).
  const { meter } = payload;
  if (meter) payload.meter = TIME_SIGNATURES.find((m) => m.num === meter.num && m.den === meter.den && m.beats === meter.beats) ?? meter;
  if (skippedKinds.length > 0) {
    console.warn(`[import] the session's rig holds units of a kind this build does not know (${skippedKinds.join(', ')}); skipped`);
  }
  await source.loadSession(payload);
  return { slots: tones, units: unitTones };
}
