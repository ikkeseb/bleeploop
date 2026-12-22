import { createSignal } from 'solid-js';
import { TRACK_COUNT, type SoundTag } from './looper-types';

// Metadata follows the take, not the selected track or the REC button. There is no plugin
// snapshot here: the archive only carries a name and a link to the player's own library.
const lanes = Array.from({ length: TRACK_COUNT }, () => createSignal<SoundTag[]>([]));
const cleared = new Map<number, SoundTag[]>();
export const trackTags = (lane: number): SoundTag[] => lanes[lane][0]();
export const soundTracks = (id: string): number[] =>
  lanes.flatMap(([tags], i) => tags().some((t) => t.id === id) ? [i + 1] : []);

let playing = (): SoundTag[] => [];
export function readPlayingSounds(read: () => SoundTag[]): void {
  playing = read;
}

export function takeStarted(lane: number): void {
  cleared.clear();
  lanes[lane][1](playing());
}

export function copyTags(from: number, to: number): void {
  cleared.delete(to);
  lanes[to][1](trackTags(from));
}

export function clearTags(lane: number): void {
  const tags = trackTags(lane);
  if (tags.length) cleared.set(lane, tags);
}

export function emptyTags(lane: number): void {
  if (trackTags(lane).length) lanes[lane][1]([]);
}

export function restoreClearedTags(lane: number): void {
  const tags = cleared.get(lane);
  if (tags) lanes[lane][1](tags);
  cleared.delete(lane);
}

export function loadTags(tracks: readonly { index: number; sounds?: SoundTag[] }[]): void {
  cleared.clear();
  for (const [i, [, set]] of lanes.entries()) set(tracks.find((t) => t.index === i)?.sounds ?? []);
}
