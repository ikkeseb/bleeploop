// The session worker: every heavy pure step of a session file (WAV encode and decode, the zip's build and
// parse, its CRCs) runs here, off the UI thread, for the export, the import and recovery. The client side
// is `recovery-encode.ts`; the steps themselves stay pure modules the Node guards import.
import type { TimeSignature } from '../platform';
import { readSessionArchive } from './archive-read.ts';
import { prepareStemArchive, snapshotBars, type StemSnapshot } from './stem-archive';
import { parseZip } from './unzip.ts';
import { encodeWav } from './wav.ts';
import { makeZip, type ZipEntry } from './zip';

export interface RecoveryEncodeRequest {
  snapshot: StemSnapshot;
  meta: { bpm: number; bars: number };
  base: string;
  /** The saved recovery archive: the answer is `{ holds: true }`, nothing encoded, when it already holds
   * `snapshot` (`latestHolds`). */
  latest?: ArrayBuffer;
}

/** A zip entry still to be encoded as a WAV. */
export interface WavEntry {
  name: string;
  wav: { channels: Float32Array[]; sampleRate: number; format: 'pcm16' | 'float32' };
}

export type SessionWorkerRequest =
  | ({ job: 'recovery' } & RecoveryEncodeRequest)
  | { job: 'zip'; entries: (ZipEntry | WavEntry)[] }
  | { job: 'read'; bytes: ArrayBuffer; rate: number; meters: readonly TimeSignature[] };

export type RecoveryEncodeResult =
  | { bytes: Uint8Array<ArrayBuffer> }
  | { holds: true }
  | { read: ReturnType<typeof readSessionArchive> }
  | { error: string };

function sameBytes(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

/** `latest` holds `snapshot`: the stems to the byte, and the session but for when it was written, every
 * number as an f32 holds it (autosave's `mixPart`). Anything unreadable answers no: a needless save costs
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
      return entry !== undefined && sameBytes(entry.data, stem.data);
    });
  } catch {
    return false;
  }
}

function run(data: SessionWorkerRequest): { result: RecoveryEncodeResult; transfer: ArrayBuffer[] } {
  if (data.job === 'read') {
    const read = readSessionArchive(data.bytes, data.rate, data.meters);
    // The tones are views of the archive: copied out, so the answer does not carry the whole archive back.
    for (const tone of [...read.tones, ...read.unitTones]) tone.bytes = tone.bytes.slice();
    const pcm = read.payload.tracks.flatMap((t) => t.pcm.map((c) => c.buffer as ArrayBuffer));
    return { result: { read }, transfer: pcm };
  }
  if (data.job === 'zip') {
    const entries = data.entries.map((e): ZipEntry =>
      'wav' in e ? { name: e.name, data: encodeWav(e.wav.channels, e.wav.sampleRate, e.wav.format) } : e,
    );
    const bytes = makeZip(entries);
    return { result: { bytes }, transfer: [bytes.buffer] };
  }
  if (data.latest && latestHolds(data.snapshot, data.latest)) return { result: { holds: true }, transfer: [] };
  const { entries, session } = prepareStemArchive(data.snapshot, data.meta, data.base);
  entries.push({
    name: `${data.base}-session.json`,
    data: new TextEncoder().encode(JSON.stringify(session, null, 2)),
  });
  const bytes = makeZip(entries);
  return { result: { bytes }, transfer: [bytes.buffer] };
}

const worker = self as unknown as DedicatedWorkerGlobalScope;
worker.onmessage = ({ data }: MessageEvent<SessionWorkerRequest>) => {
  try {
    const { result, transfer } = run(data);
    worker.postMessage(result, transfer);
  } catch (error) {
    worker.postMessage({
      error: error instanceof Error ? error.message : String(error),
    } satisfies RecoveryEncodeResult);
  }
};
