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
