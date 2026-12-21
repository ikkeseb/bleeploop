import { framesPerBar } from '../ui/state/quantize.ts';

/** The tempo label and duration identify at most one bar count. Within the
 * 60-second limit an extra bar adds at least 2 BPM. As in lf-engine's
 * session_bars, validate the exact frames against the rounded label. */
export function sessionBars(master: number, bpm: number, rate: number, beats: number): number {
  const scale = 60 * rate * beats;
  const bars = Math.round((master * bpm) / scale);
  return Number.isSafeInteger(master) && master > 0 && bars > 0 && master % bars === 0 && Math.round(scale / (master / bars)) === bpm
    ? bars
    : 0;
}

/** The frames of one bar: the loop's own while it holds whole bars (a free KEEP's tempo need not be a
 * whole BPM), else the tempo's. */
export function barFrames(master: number, bpm: number, rate: number, beats: number): number {
  const bars = sessionBars(master, bpm, rate, beats);
  return bars > 0 ? master / bars : framesPerBar(bpm, rate, beats);
}
