import type { FxState } from './fx-metadata';
import type { TimeSignature } from '../../platform';
import { framesPerBar } from './quantize.ts'; // explicit .ts: Node guards import this file

/**
 * OWNS: the looper's shapes the engine store, the UI and the session code share — the lane count and
 * the record cap, a lane's state, the waveform peak view and its bin size, the export snapshot and the
 * session-load payload — plus the first take's drawn span. The engine owns the looper itself; these are
 * what the feed and a session are read into.
 */

export const TRACK_COUNT = 5;
export const MAX_LOOP_SECONDS = 60;
/**
 * Waveform peak resolution: one min/max pair per this many frames (~21ms @48kHz). The engine feed's
 * bins are these 1024 frames (`PeakUpdate` in `src/platform/engine-wire.ts`) but carry no size, so this
 * one constant sizes them; the 60fps draw loop only down-samples this coarse array to the canvas width.
 */
export const PEAK_FRAMES = 1024;

export type TrackState = 'EMPTY' | 'RECORDING' | 'OVERDUBBING' | 'PLAYING' | 'STOPPED';

/**
 * A non-reactive view of a track's waveform peaks, filled into a caller-owned object by
 * `peaksInto()` so the rAF draw loop can read peaks with zero allocation and no Solid
 * subscription. `min`/`max` are refs into the store's pre-allocated arrays; valid indices are
 * `[0, count)`. `version` bumps whenever the peaks change (the renderer's dirty flag).
 */
export interface PeakView {
  min: Float32Array | null;
  max: Float32Array | null;
  count: number;
  version: number;
}

/** A lane remembers the label and local identity only, never the saved sound's settings. */
export type SoundTag = { id: string; name: string; slot: 0 | 1; edited?: boolean };

/** Allow only label fields through in either direction. Bad labels never block playable stems. */
export function trackSounds(raw: unknown): { sounds?: SoundTag[] } {
  const sounds: SoundTag[] = [];
  if (Array.isArray(raw)) {
    for (const item of raw) {
      if (!item || typeof item !== 'object') continue;
      const { id, name, slot, edited } = item as Record<string, unknown>;
      if (slot !== 0 && slot !== 1) continue;
      if (sounds.some((tag) => tag.slot === slot)) continue;
      if (typeof id !== 'string' || !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(id)) continue;
      if (typeof name !== 'string' || /\p{Cc}/u.test(name)) continue;
      const label = name.trim();
      if (!label || label.length > 24) continue;
      sounds.push({ id, name: label, slot, ...(edited === true && { edited: true }) });
      if (sounds.length === 2) break;
    }
  }
  return sounds.length ? { sounds } : {};
}

/** One committed lane as export and recovery read it (`SessionSource.exportSnapshot`). */
export interface ExportTrack {
  /** 0-based engine track index. */
  index: number;
  /** Copy of the committed loop region [0, lengthFrames): its two sides, `[left, right]`. */
  pcm: [Float32Array, Float32Array];
  volume: number;
  muted: boolean;
  reversed: boolean;
  /** Deep copy of the five per-track FX states (chain order) — drives the v1 offline master render
   *  and lands in session.json. Plain JSON-serializable data. */
  fx: FxState[];
  /** Pan, -1 (hard left) to 1 (hard right); missing reads as 0, the centre. */
  pan?: number;
  sounds?: SoundTag[];
}
export interface ExportSnapshot {
  sampleRate: number;
  masterLengthFrames: number;
  /** The tempo the engine held as it read the snapshot: the loops' grid, with the rate and the length. */
  bpm: number;
  /** The loops' meter (the engine's snapshot header): its bars are `framesPerBar(bpm, rate, meter.beats)`. */
  meter: TimeSignature;
  tracks: ExportTrack[];
}

/**
 * The span a first take (no loop yet) is drawn across: 4 bars of the meter (`beats` a bar) at the tempo
 * when it starts, or 8 s with no tempo. Taken once per take, never per drawn frame (invariant 6).
 */
export function openingSpan(bpm: number, sampleRate: number, beats: number): number {
  const frames = bpm > 0 && Number.isFinite(bpm) ? 4 * framesPerBar(bpm, sampleRate, beats) : 8 * sampleRate;
  return Math.max(1, frames);
}

/**
 * A first take's span `elapsed` frames in: the opening span, doubled each time the take reaches it. Its
 * peaks are placed by frame over this span, so they move only when it doubles, never as bins arrive.
 */
export function firstTakeSpan(opening: number, elapsed: number): number {
  let span = opening;
  for (let k = 0; k < 32 && elapsed >= span; k++) span *= 2;
  return span;
}

/** One imported track (`SessionSource.loadSession`): 0-based engine index + EXACTLY masterLengthFrames
 * of PCM per channel. */
export interface LoadSessionTrack {
  index: number;
  /** Its channels: `[left, right]`, or one (a v1 or v2 session's mono stem), which plays on both sides. */
  pcm: readonly Float32Array[];
  volume: number;
  muted: boolean;
  reversed: boolean;
  /** Missing stays compatible with older direct fixtures and normalizes to PLAYING. */
  state?: 'PLAYING' | 'STOPPED';
  fx: FxState[];
  /** DUB FEEDBACK (0..1). Missing reads as 1. */
  dubFeedback?: number;
  /** Pan (-1..1). Missing reads as 0, the centre. */
  pan?: number;
  sounds?: SoundTag[];
}
export interface LoadSessionPayload {
  bpm: number;
  /** The meter `bars` count in; missing reads as 4/4. */
  meter?: TimeSignature;
  bars: number;
  masterLengthFrames: number;
  tracks: LoadSessionTrack[];
}
