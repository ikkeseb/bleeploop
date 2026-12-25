// The session worker's client (`recovery-worker.ts`): one worker per job, ended with it, so its memory goes
// when the job does. The PCM, tone and archive buffers a job is handed are transferred, never copied: the
// caller's copies are detached.
import type { TimeSignature } from '../platform';
import type { readSessionArchive } from './archive-read.ts';
import RecoveryWorker from './recovery-worker?worker';
import type { SavePlan } from './recovery-store';
import type { RecoveryEncodeRequest, RecoveryEncodeResult, SessionWorkerRequest } from './recovery-worker';
import type { ZipInput } from './zip';

/** For the packing alone: a save's write has no limit, however slow the disk. */
const ENCODE_TIMEOUT_MS = 30_000;

/** Run one job; `accept` reads its answer (undefined: not this job's answer), `asked` hears that a read of the
 * latest jam has gone out to the store. */
function runJob<T>(request: SessionWorkerRequest, transfer: ArrayBuffer[], accept: (data: RecoveryEncodeResult) => T | undefined, asked?: () => void): Promise<T> {
  return new Promise((resolve, reject) => {
    const worker = new RecoveryWorker();
    let settled = false;
    const finish = (error?: Error, value?: T) => {
      if (settled) return;
      settled = true;
      clearTimeout(timeout);
      worker.terminate();
      if (error) reject(error);
      else resolve(value as T);
    };
    const timeout = setTimeout(() => finish(new Error('The session worker timed out')), ENCODE_TIMEOUT_MS);
    worker.onmessage = ({ data }: MessageEvent<RecoveryEncodeResult>) => {
      if (!data || typeof data !== 'object') return finish(new Error('The session worker returned invalid data'));
      if ('error' in data) return finish(Object.assign(new Error(String(data.error)), { name: data.name }));
      if ('asked' in data) return asked?.();
      if ('packed' in data) {
        clearTimeout(timeout);
        worker.postMessage(null); // Go ahead and write.
        return;
      }
      const value = accept(data);
      if (value === undefined) finish(new Error('The session worker returned invalid data'));
      else finish(undefined, value);
    };
    worker.onerror = (event) => {
      event.preventDefault();
      finish(new Error(event.message || 'The session worker failed'));
    };
    worker.onmessageerror = () => finish(new Error('The session worker answer could not be read'));
    try {
      // Each buffer once (a list that names one twice cannot be transferred).
      worker.postMessage(request, [...new Set(transfer)]);
    } catch (error) {
      finish(error instanceof Error ? error : new Error(String(error)));
    }
  });
}

const archiveBytes = (data: RecoveryEncodeResult) =>
  'bytes' in data && data.bytes instanceof Uint8Array && data.bytes.buffer instanceof ArrayBuffer ? data.bytes : undefined;

/** A recovery job. Owns the snapshot's PCM and `latest`: success and failure both release the worker and
 * its memory. */
function runRecovery<T>(request: RecoveryEncodeRequest, accept: (data: RecoveryEncodeResult) => T | undefined): Promise<T> {
  // exportSnapshot() already copied committed PCM. Transfer those copies only; live track buffers stay
  // attached, and later edits cannot change this archive mid-encode.
  const pcm = request.snapshot.tracks.flatMap((t) => t.pcm.map((c) => c.buffer as ArrayBuffer));
  return runJob({ job: 'recovery', ...request }, request.latest ? [...pcm, request.latest] : pcm, accept);
}

/** The recovery archive of `request`'s snapshot; null when `request.latest` already holds it. */
export const encodeRecovery = (request: RecoveryEncodeRequest): Promise<Uint8Array<ArrayBuffer> | null> =>
  runRecovery(request, (data) => ('holds' in data ? null : archiveBytes(data)));

/** Save `request`'s snapshot as the latest jam, encoded and written in the worker; resolves once it is on
 * disk. False when `request.latest` already holds it, and nothing is written. */
export const saveRecovery = (request: RecoveryEncodeRequest, save: SavePlan): Promise<boolean> =>
  runRecovery({ ...request, save }, (data) => ('saved' in data ? true : 'holds' in data ? false : undefined));

/** Build a store-only ZIP, taking ownership of the snapshot PCM, fresh plugin tones and JSON. */
export function zipInWorker(entries: ZipInput[]): Promise<Uint8Array<ArrayBuffer>> {
  const buffers = entries.flatMap((e) => 'wav' in e ? e.wav.channels.map((c) => c.buffer) : [e.data.buffer]);
  return runJob({ job: 'zip', entries }, buffers.filter((b) => b instanceof ArrayBuffer), archiveBytes);
}

/** `readSessionArchive` of `bytes`, in the worker; owns `bytes` (detached once handed over). */
export function readArchiveInWorker(bytes: ArrayBuffer, rate: number, meters: readonly TimeSignature[]): Promise<ReturnType<typeof readSessionArchive>> {
  return runJob({ job: 'read', bytes, rate, meters }, [bytes], (data) => ('read' in data ? data.read : undefined));
}

/** The latest saved jam, read from the store and decoded in the worker, with the rate it was decoded at. */
export function readLatestInWorker(meters: readonly TimeSignature[], asked?: () => void) {
  return runJob({ job: 'read', latest: true, meters }, [], (data) =>
    'read' in data && data.saved ? { read: data.read, ...data.saved } : undefined, asked);
}
