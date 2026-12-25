// The session worker: every heavy step of a session file runs here, off the UI thread. The pure ones (WAV
// encode and decode, the zip's build and parse, its CRCs) serve the export, the import and recovery, and stay
// modules the Node guards import; recovery's saves are also written here, and its
// latest jam read at boot (`recovery-store.ts`). The client
// side is `recovery-encode.ts`.
import type { TimeSignature } from '../platform';
import { readSessionArchive } from './archive-read.ts';
import { LATEST, openDatabase, readRecord, saveLatest, type SavePlan } from './recovery-store';
import { prepareStemArchive, snapshotBars, type StemSnapshot } from './stem-archive';
import { parseZip } from './unzip.ts';
import { encodeWav } from './wav.ts';
import { makeZip, type ZipInput } from './zip';

export interface RecoveryEncodeRequest {
  snapshot: StemSnapshot;
  meta: { bpm: number; bars: number };
  base: string;
  /** The saved recovery archive: the answer is `{ holds: true }`, nothing encoded, when it already holds
   * `snapshot` (`latestHolds`). */
  latest?: ArrayBuffer;
  /** Write the archive as the latest jam and answer `{ saved: true }`: its bytes never leave the worker. */
  save?: SavePlan;
}

export type SessionWorkerRequest =
  | ({ job: 'recovery' } & RecoveryEncodeRequest)
  | { job: 'zip'; entries: ZipInput[] }
  | { job: 'read'; bytes: ArrayBuffer; rate: number; meters: readonly TimeSignature[] }
  /** The latest saved jam, read from the store here and decoded at its own rate: its archive never meets the
   * page. An error when there is none or its record names no rate. */
  | { job: 'read'; latest: true; meters: readonly TimeSignature[] };

export type RecoveryEncodeResult =
  | { bytes: Uint8Array<ArrayBuffer> }
  | { holds: true }
  | { read: ReturnType<typeof readSessionArchive>; saved?: { rate: number; savedAt: number } }
  /** The latest jam's record is asked for; the answer proper follows. */
  | { asked: true }
  /** The archive to save is ready, and written once the client answers. */
  | { packed: true }
  | { saved: true }
  | { error: string; name: string };

function sameBytes(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

/** `latest` holds `snapshot`: the stems to the byte, and the session but for when it was written, every
 * number as an f32 holds it (a snapshot carries an FX param as it was sent, or as the engine's f32 prints).
 * Anything unreadable answers no: a needless save costs
 * less than a lost take. */
function latestHolds(snapshot: StemSnapshot, latest: ArrayBuffer): boolean {
  try {
    const entries = parseZip(new Uint8Array(latest));
    const json = entries.find((e) => e.name.endsWith('-session.json'));
    if (!json) return false;
    const base = json.name.slice(0, -'-session.json'.length);
    const meta = { bpm: snapshot.bpm, bars: snapshotBars(snapshot) };
    const { entries: stems, session } = prepareStemArchive(snapshot, meta, base);
    const shape = (value: unknown) =>
      JSON.stringify(value, (key, v: unknown) => (key === 'exported' ? '' : typeof v === 'number' ? Math.fround(v) : v));
    if (entries.length !== stems.length + 1) return false;
    if (shape(JSON.parse(new TextDecoder().decode(json.data))) !== shape(session)) return false;
    return stems.every((stem) => {
      const entry = entries.find((e) => e.name === stem.name);
      const { channels, sampleRate, format } = stem.wav;
      return entry !== undefined && sameBytes(entry.data, encodeWav(channels, sampleRate, format));
    });
  } catch {
    return false;
  }
}

function run(data: Exclude<SessionWorkerRequest, { latest: true }>): { result: RecoveryEncodeResult; transfer: ArrayBuffer[] } {
  if (data.job === 'read') {
    const read = readSessionArchive(data.bytes, data.rate, data.meters);
    const transfer = read.payload.tracks.flatMap((t) => t.pcm.map((c) => c.buffer as ArrayBuffer));
    // Copy each ZIP entry once. A slot and its matching rig unit share the entry's view
    // (archive-read.ts), and neither should keep the archive's WAVs alive.
    const copies = new Map<Uint8Array, Uint8Array<ArrayBuffer>>();
    for (const tone of [...read.tones, ...read.unitTones]) {
      let bytes = copies.get(tone.bytes);
      if (!bytes) {
        bytes = tone.bytes.slice();
        copies.set(tone.bytes, bytes);
        transfer.push(bytes.buffer);
      }
      tone.bytes = bytes;
    }
    return { result: { read }, transfer };
  }
  let entries: ZipInput[];
  if (data.job === 'zip') {
    entries = data.entries;
  } else {
    if (data.latest && latestHolds(data.snapshot, data.latest)) return { result: { holds: true }, transfer: [] };
    const archive = prepareStemArchive(data.snapshot, data.meta, data.base);
    entries = archive.entries;
    entries.push({
      name: `${data.base}-session.json`,
      data: new TextEncoder().encode(JSON.stringify(archive.session, null, 2)),
    });
  }
  const bytes = makeZip(entries);
  return { result: { bytes }, transfer: [bytes.buffer] };
}

const worker = self as unknown as DedicatedWorkerGlobalScope;
worker.onmessage = async ({ data }: MessageEvent<SessionWorkerRequest>) => {
  try {
    if (data.job === 'read' && 'latest' in data) {
      const reading = readRecord(LATEST);
      // `readRecord` waits for this same open, and first: its request has gone out when this comes back.
      void openDatabase().then(() => worker.postMessage({ asked: true } satisfies RecoveryEncodeResult), () => {});
      const record = await reading;
      if (record?.rate === undefined) throw new Error('No saved jam at a known rate');
      const { rate, savedAt, bytes } = record;
      const { result, transfer } = run({ job: 'read', bytes, rate, meters: data.meters });
      worker.postMessage({ ...result, saved: { rate, savedAt } }, transfer);
      return;
    }
    const { result, transfer } = run(data);
    if (data.job !== 'recovery' || !data.save || !('bytes' in result)) {
      worker.postMessage(result, transfer);
      return;
    }
    // The client ends a worker that packs for too long. Nothing is written before it has stopped that clock:
    // a write cut short could land unseen, and the retry would then move the new jam over a kept one.
    worker.postMessage({ packed: true } satisfies RecoveryEncodeResult);
    await new Promise((go) => { worker.onmessage = go; });
    await saveLatest(result.bytes, data.snapshot.sampleRate, data.save);
    worker.postMessage({ saved: true } satisfies RecoveryEncodeResult);
  } catch (error) {
    // The name too: it tells a full disk from other failures (autosave's `outOfSpace`).
    const { message, name } = error instanceof Error || error instanceof DOMException ? error : new Error(String(error));
    worker.postMessage({ error: message, name } satisfies RecoveryEncodeResult);
  }
};
