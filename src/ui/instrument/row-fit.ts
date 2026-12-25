import { createRoot, createSignal, onCleanup } from 'solid-js';

/**
 * How the slot row fits its window, measured, not guessed: each slot's whole signal line while both fit; else one
 * slot's line shows whole and the other folds to one plate at the row's end, a press on it swapping the two
 * (`shownSlot`, the row's own state: it never picks the MIDI slot); else the chain's plates go compact too
 * (`chainCompact`: no marks, shorter names); else a chain still too long scrolls along its own line
 * (`chainScroll`). What fits depends on what the slots hold (a long plugin name, a refusal beside a plate), so
 * `fitRow` tries the arrangements widest first on every resize of the row and every change of what it holds, and
 * keeps the first whose lines fit. Each try is a synchronous signal write and a layout read, so no try is ever
 * painted.
 */
const fit = createRoot(() => {
  const [slots, setSlots] = createSignal(false);
  const [shown, setShown] = createSignal<0 | 1>(0);
  const [compact, setCompact] = createSignal(false);
  const [scroll, setScroll] = createSignal(false);
  return { slots, setSlots, shown, setShown, compact, setCompact, scroll, setScroll };
});

/** Whether one slot's line folds to a plate (the row is too narrow for both). */
export const slotsFolded = fit.slots;
/** The slot whose line shows whole while `slotsFolded`. */
export const shownSlot = fit.shown;
export const setShownSlot = fit.setShown;
/** Whether the chain's plates show compact. */
export const chainCompact = fit.compact;
/** Whether a chain too long for its slot's share scrolls along its own line (the very last arrangement). */
export const chainScroll = fit.scroll;

const ARRANGEMENTS: readonly (readonly [slots: boolean, compact: boolean, scroll: boolean])[] = [
  [false, false, false],
  [true, false, false],
  [true, true, false],
  [true, true, true],
];

/** Fit the slot row `el` (its ref in app.tsx) for as long as it is mounted. */
export function fitRow(el: HTMLElement): void {
  if (typeof ResizeObserver === 'undefined') return;
  let fitting = false;
  const refit = (): void => {
    if (fitting) return;
    fitting = true;
    for (const [slots, compact, scroll] of ARRANGEMENTS) {
      fit.setSlots(slots);
      fit.setCompact(compact);
      fit.setScroll(scroll);
      if (el.scrollWidth <= el.clientWidth + 1) break;
    }
    // the tries' own DOM changes are no change of what the row holds
    mo.takeRecords();
    fitting = false;
  };
  const ro = new ResizeObserver(refit);
  // A plate or a control can change the line's width. Ignore other changes, including the empty marker a
  // popover's portal leaves when it opens: refitting then can remount the plate under the open popover. A native
  // select's options live in its popup.
  const element = (n: Node): boolean => n.nodeType === Node.ELEMENT_NODE;
  const changesLine = ({ target, addedNodes, removedNodes }: MutationRecord): boolean =>
    !(target as Element).closest('select') && ([...addedNodes].some(element) || [...removedNodes].some(element));
  const mo = new MutationObserver((records) => {
    if (records.some(changesLine)) refit();
  });
  ro.observe(el);
  mo.observe(el, { childList: true, subtree: true });
  queueMicrotask(refit);
  onCleanup(() => {
    ro.disconnect();
    mo.disconnect();
  });
}
