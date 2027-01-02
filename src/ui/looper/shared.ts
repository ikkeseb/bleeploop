import { createEffect, createSignal, onCleanup, onMount } from 'solid-js';
import { looper, type TrackState } from '../state/audio';
import { framesPerBar } from '../state/quantize';

/**
 * OWNS: the looper-UI helpers that the lanes (`Looper.tsx`, `Edit.tsx`), the waveform renderer
 * (`waveform.ts`), the command bar (`Transport.tsx`, `SessionTools.tsx`), the slot row
 * (`RowPopover.tsx`, `SlotControls.tsx`) and the stage view (`src/ui/stage/StageView.tsx`) share. They live apart from the components so the renderer never imports a component that imports
 * the renderer.
 */

/**
 * Bar count of a committed master loop from its length in frames. This is the shared bar-math: the
 * spoken loop length (`Looper.tsx`), the command bar's loop readout and the waveform bar grid
 * (`waveform.ts`) all derive their bar count from this ONE function, so the spoken length and the drawn
 * grid can never disagree. Returns 0 when no master is defined yet (loop length still unknown → no
 * grid). BPM and the meter (`beats`, its counted beats a bar) lock once a master commits, so the caller
 * can safely pass a snapshot of `clock.bpm()` and `clock.meter().beats`.
 */
export function masterBars(masterFrames: number, bpm: number, sampleRate: number, beats: number): number {
  if (masterFrames <= 0) return 0;
  return Math.max(1, Math.round(masterFrames / framesPerBar(bpm, sampleRate, beats)));
}

/** The beat dots of a bar of `beats` counted beats: their indices, 0 first (the command bar's and the
 * stage HUD's). */
export function beatIndices(beats: number): number[] {
  return Array.from({ length: beats }, (_, b) => b);
}

/**
 * True when any track is currently in one of the given states — the shared "scan all lanes" idiom
 * behind the command bar's ▶/■ ALL (`live` = play/overdub/record) and the controls a live capture
 * locks (`capturing` = record/overdub).
 */
export function anyTrackIn(...states: TrackState[]): boolean {
  return Array.from({ length: looper.trackCount }, (_, i) => looper.track(i)().state).some((s) =>
    states.includes(s),
  );
}

/** A lane volume (0..1.5, unity 1.0) as its dB read-out: `+0.0 dB`, `−6.0 dB`, `−∞` at silence. Shared by
 * the lane fader (`Looper.tsx`) and the slot's level (`SlotControls.tsx`). */
export function volumeDb(v: number): string {
  if (v <= 0.0001) return '−∞';
  const db = 20 * Math.log10(v);
  return (db >= 0 ? '+' : '−') + Math.abs(db).toFixed(1) + ' dB';
}

/** How long ✕ ALL's "press twice to destroy every take" confirm stays armed: lf-engine's `CONFIRM_WINDOW_MS`,
 * the lane CLEAR's (which the engine arms and the feed shows: `LaneInfo.clearArmed`). */
export const CONFIRM_WINDOW_MS = 2500;

/** The `onKeyDown` of a key whose second press means something else (CLR and ✕ ALL confirm, a stopping
 * lane's STOP stops at once, UNDO redoes, a latch goes back): a held Enter's key repeats would each click
 * it, and a repeat is not a second press. Enter only: a held Tab must still move focus on past the button. */
export function noEnterRepeat(e: KeyboardEvent): void {
  if (e.key === 'Enter' && e.repeat) e.preventDefault();
}

/**
 * Two-step confirm latch, the command bar's ✕ ALL. The first `trigger()` only ARMS (opens a `windowMs`
 * window and returns); a second within it runs `action` and disarms. The window auto-closes, and when
 * `active` is supplied, dropping to false disarms immediately (so emptying the looper never leaves an arm
 * sitting on `↶ UNDO` or on a restored jam). No blocking confirm. A lane's CLR is the engine's CLEAR
 * instead (`LaneInfo.clearArmed`). Its button takes `onKeyDown` too (`noEnterRepeat`). Registers its own
 * `onCleanup`, so call it during component setup.
 */
export function createTwoStepConfirm(action: () => void, windowMs = CONFIRM_WINDOW_MS, active?: () => boolean) {
  const [armed, setArmed] = createSignal(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const disarm = () => {
    clearTimeout(timer);
    timer = undefined;
    setArmed(false);
  };
  if (active) {
    createEffect(() => {
      if (!active()) disarm();
    });
  }
  const trigger = () => {
    if (active && !active()) return disarm();
    if (armed()) {
      disarm();
      action();
    } else {
      setArmed(true);
      timer = setTimeout(disarm, windowMs);
    }
  };
  onCleanup(disarm);
  return { armed, trigger, disarm, onKeyDown: noEnterRepeat };
}

/** Mounted while a popover is open (a slot row plate's menu, a lane's EDIT and TRIM): Escape closes it wherever focus is (a pointer
 * press blurs the control it activated: `transport-keys.ts`). */
export function EscapeCloses(props: { close: () => void }) {
  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape') props.close();
  };
  onMount(() => window.addEventListener('keydown', onKey));
  onCleanup(() => window.removeEventListener('keydown', onKey));
  return null;
}

/** The width under which the mix folds: REV and UNDO move into EDIT's menu and the pan knob into the value
 * window's pan field (the mix column keeps the five keys from 1200 px up). looper.css's `@media
 * (max-width: 1199.98px)` blocks hold the same number: change them together. */
const NARROW_QUERY = '(max-width: 1199.98px)';
const narrowMedia = typeof matchMedia === 'function' ? matchMedia(NARROW_QUERY) : null;
const [narrowSignal, setNarrow] = createSignal(narrowMedia?.matches ?? false);
narrowMedia?.addEventListener('change', (e) => setNarrow(e.matches));
/** Whether the mix is folded (`NARROW_QUERY`): the EDIT menu then carries REV and UNDO. */
export const narrow = narrowSignal;
