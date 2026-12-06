// Pure archive assembly shared by downloads and recovery, both encoded in the session worker
// (`recovery-worker.ts`). No live audio imports; explicit .ts: Node guards import this file.
import type { ExportSnapshot, TrackState } from '../ui/state/looper-types';
import { framesPerBar } from '../ui/state/quantize.ts';
import { encodeWav } from './wav.ts';
import type { ZipEntry } from './zip';

export interface StemSnapshot extends Omit<ExportSnapshot, 'tracks'> {
  /** `dubFeedback`: the lane's DUB FEEDBACK (0..1); saved as 1 when absent. */
  tracks: (ExportSnapshot['tracks'][number] & { state: TrackState; dubFeedback?: number })[];
  /** The engine's wet master of these tracks, frame 0 at loop position 0 (an export's snapshot). */
  master?: { left: Float32Array; right: Float32Array };
  /** Why a snapshot asked with the master carries none: the engine's render error. */
  masterError?: string;
}

/** The bars `snap`'s loop spans in its meter (not rounded: a recovery refuses a loop of part bars, an
 * export rounds it). */
export function snapshotBars(snap: Pick<ExportSnapshot, 'bpm' | 'meter' | 'sampleRate' | 'masterLengthFrames'>): number {
  return snap.masterLengthFrames / framesPerBar(snap.bpm, snap.sampleRate, snap.meter.beats);
}

/** Local timestamp yyyy-MM-dd-HHmm for the archive and its entries. */
export function exportBase(d = new Date()): string {
  const p = (n: number) => String(n).padStart(2, '0');
  return `bleeploop-${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}`;
}

/** The stems and session.json of `snap`: every stem a two-channel Float32 WAV, always (format v3 says
 * so; only the export's master is PCM16). */
export function prepareStemArchive(snap: StemSnapshot, meta: { bpm: number; bars: number }, base: string) {
  const { stems, session } = planStemArchive(snap, meta, base);
  const entries: ZipEntry[] = stems.map((s) => ({ name: s.name, data: encodeWav(s.pcm, snap.sampleRate, 'float32') }));
  return { entries, session };
}

/** `prepareStemArchive` before its encode: each stem's entry name and PCM, and session.json. The
 * export plans on the main thread and encodes in the session worker (`export.ts`). */
export function planStemArchive(snap: StemSnapshot, meta: { bpm: number; bars: number }, base: string) {
  const stems: { name: string; pcm: Float32Array[] }[] = [];
  const tracks = snap.tracks.map((t) => {
    const track = t.index + 1;
    const file = `${base}-track${track}.wav`;
    // Both sides, as the engine holds them: a stereo stem (never their mean, which saves `[x, -x]` as
    // silence).
    stems.push({ name: file, pcm: t.pcm });
    return {
      track, file, channels: 2, volume: t.volume, muted: t.muted, reversed: t.reversed,
      frames: t.pcm[0].length, state: t.state, fx: t.fx, dubFeedback: t.dubFeedback ?? 1, pan: t.pan ?? 0,
    };
  });
  const { num, den, beats } = snap.meter;
  return {
    stems,
    session: {
      app: 'BleepLoop',
      // Missing versions remain legacy v1; increment only for incompatible schema changes. Format 3
      // (`docs/unit-contract.md` §8) holds stereo stems and names its meter, whatever it is, so an older
      // build never reads two channels as one: it refuses the file as newer, or, past its archive limit
      // (103,854,080 bytes at 48 kHz in the build before v3, checked before the version: five full stereo
      // stems and the master are 126,720,000), as too large.
      formatVersion: 3,
      exported: new Date().toISOString(),
      bpm: meta.bpm,
      meter: { num, den, beats },
      bars: meta.bars,
      masterLengthFrames: snap.masterLengthFrames,
      sampleRate: snap.sampleRate,
      tracks,
      // An export with the chain drawn adds `rig` (`rig-archive.ts`); a recovery leaves it out (§8).
    },
  };
}
