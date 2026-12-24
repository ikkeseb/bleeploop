import type { FxState } from '../ui/state/fx-metadata';
import type { LoadSessionPayload, TrackState } from '../ui/state/looper-types';
import type { StemSnapshot } from './stem-archive';

/**
 * OWNS: what export, recovery and import read and write — the committed loops, their mix, the tempo, the
 * rate and the master level — as one interface the coordinators (`export.ts`, `import.ts`,
 * `autosave.ts`) take. The engine store implements it (`engineSession`, `src/ui/state/engine-store.ts`);
 * the UI hands it in as `session` (`src/ui/state/audio.ts`).
 */
export interface SessionSource {
  readonly trackCount: number;
  stateOf(i: number): TrackState;
  trackInfo(i: number): { readonly lengthFrames: number };
  /** Changes whenever lane `i`'s committed loop may have changed: recovery's dirty check, which waits
   * for it to hold still. While the lane overdubs it moves only when a layer commits (the snapshot holds
   * the loop without the layer in flight), so saves land during a dub; it holds still while a take
   * records too. */
  revision(i: number): number;
  /** How many takes, layers and copies the player has made on this page. A load makes none, though it moves every
   * `revision`: it tells what was loaded from what was played since. */
  takes(): number;
  /**
   * The player's clear that emptied the looper (CLEAR ALL, or the CLEAR of the last loop), while it still
   * stands: only it lets an empty looper delete the recovery (`autosave.ts`), once (`spendClear`).
   * Null after a partial clear, after any commit since, and once the looper was replaced (another sample
   * rate, a fault, a WebView reload), whose empty lanes keep the jam.
   */
  clearToken(): ClearToken | null;
  /** The recovery deleted the jam `token` let it delete. */
  spendClear(token: ClearToken): void;
  /** Lane `i`'s mix as the engine applied it (the feed's), never a control's pending gesture: its volume,
   * mute, DUB FEEDBACK (0..1), pan (-1..1) and effects. */
  trackVolume(i: number): number;
  trackMuted(i: number): boolean;
  trackDubFeedback(i: number): number;
  trackPan(i: number): number;
  fxState(i: number): readonly FxState[];
  masterFramesValue(): number;
  /** The engine the lanes show. A snapshot can come from a newer one: an engine that faulted is replaced
   * before the feed says so, and a pedal may have recorded in it by then. */
  engine(): number;
  /** Copies of the committed lanes' PCM with their mix as the engine applied it where the snapshot
   * pinned them, each with the state it had as it was read, and the grid they were read on; with
   * `master` (an export's, never a recovery's), the engine's wet master of them with that mix too, or its
   * error. */
  exportSnapshot(options?: { master?: boolean }): Promise<StemSnapshot>;
  /** Load a session into an all-empty looper; throws, changing nothing, otherwise. */
  loadSession(payload: LoadSessionPayload): Promise<void>;
  sampleRate(): number;
  /** The master gain as heard (0 while muted). */
  masterLevel(): number;
}

/** A player's clear that emptied the looper, as `SessionSource.clearToken` hands it out: compared by
 * identity. `rate`: the rate of the engine it emptied, whose jam it deletes. `loops`: the loops it took,
 * each lane with the `revision` it had, so the recovery can tell whether a save holds them all. */
export interface ClearToken {
  readonly rate: number;
  readonly loops: readonly { readonly lane: number; readonly revision: number }[];
}
