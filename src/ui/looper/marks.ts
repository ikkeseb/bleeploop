/**
 * What the looper's canvases and STRATA's (`src/ui/stage/strata.ts`) both print: the bar ruler's numbers and
 * the level meters' dBFS scale. Plain arithmetic and canvas calls, no signal (invariant 6).
 */

/** The meters' scale runs from here to 0 dBFS. */
export const METER_FLOOR_DB = -60;

/** Linear amplitude → 0..1 across the meter's span (−60..0 dBFS); 0 and below → 0. */
export function meterFrac(linear: number): number {
  if (!(linear > 0)) return 0;
  const frac = (20 * Math.log10(linear) - METER_FLOOR_DB) / -METER_FLOOR_DB;
  return frac < 0 ? 0 : frac > 1 ? 1 : frac;
}

/** One string each, so a numeral draws without allocating. */
const DIGITS = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9'];

/** The widest digit's advance in `c`'s font, which every digit takes: tabular figures, which a canvas cannot
 * ask the face for. */
export function digitAdvance(c: CanvasRenderingContext2D): number {
  let w = 0;
  for (const d of DIGITS) w = Math.max(w, c.measureText(d).width);
  return w;
}

/**
 * The bar numbers of a loop of `bars` over `width` px, in `c`'s font and colour (text centred on each digit),
 * `pad` px right of the bar line each names, on `y`, `adv` px a digit. A long loop's bars grow narrower than
 * their numbers: the ruler then names every 2nd, 4th, 8th … bar (1, 3, 5 … or 1, 5, 9 …), the fewest
 * skipped for the widest number and a digit's air to fit in the stride. A number that would pass `end` is left
 * out whole.
 */
export function barNumbers(c: CanvasRenderingContext2D, bars: number, width: number, adv: number, pad: number, y: number, end = Infinity): void {
  const need = (String(bars).length + 1) * adv + pad;
  let every = 1;
  while (every < bars && (every * width) / bars < need) every *= 2;
  for (let b = 0; b < bars; b += every) {
    let n = b + 1;
    let digits = 1;
    for (let m = n; m >= 10; m = (m / 10) | 0) digits++;
    const x = Math.round((b / bars) * width) + pad;
    if (x + digits * adv > end) continue;
    for (let i = digits - 1; i >= 0; i--) {
      c.fillText(DIGITS[n % 10], x + (i + 0.5) * adv, y);
      n = (n / 10) | 0;
    }
  }
}
