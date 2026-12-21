// One bin per record meter reading (~70 s at 60 Hz). Its peak covers the interval
// since the previous reading. Keep the tap's frame stamps even across UI stalls.
const capacity = 4200;
const frames = new Float64Array(capacity);
const peaks = new Float32Array(capacity);
let head = -1;
let count = 0;
let first = 0;
let from = 0;
let to = 0;
let barCount = 0;
export const previews = new Set<() => void>();

// Plain data, read on demand by the canvas without Solid subscriptions.
export { head, count, first, from, to, barCount, frames, peaks, capacity };

function invalidate(schedule: () => void) {
  schedule();
}

export function resetKeep(): void {
  head = -1;
  count = barCount = 0;
  previews.forEach(invalidate);
}

export function acceptKeep(now: number, oldest: number, start: number, end: number, bars: number, level: number): void {
  if (head >= 0 && now < frames[head]) resetKeep();
  if (head < 0 || frames[head] !== now) {
    head = (head + 1) % capacity;
    count = Math.min(count + 1, capacity);
    frames[head] = now;
    peaks[head] = 0;
  }
  peaks[head] = Math.max(peaks[head], level);
  first = oldest;
  from = start;
  to = end;
  const previous = barCount;
  barCount = end > start ? bars : 0;
  if (barCount || previous) previews.forEach(invalidate);
}
