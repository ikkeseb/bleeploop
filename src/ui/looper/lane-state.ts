import { createMemo, type Accessor } from 'solid-js';
import { clock, looper, type TrackState } from '../state/audio';
import { engineDevice, engineOpenFailure, engineSlotInputChannels } from '../state/engine-store';
import { activeSlot, startLineOwed } from '../state/instrument-slots';
import { slotLetter } from '../state/slot-tones';
import { inputReachesTake, reachesTake, slotToHear } from '../state/sounds';
import { samePick } from '../../platform';
import { laneCue, recDubGate, refusalText } from './gates';

/**
 * OWNS: what a lane shows — its display state, the word it reads as, its well message and its count-in
 * numeral — derived once from the looper's public track signals, so the looper lanes (`Looper.tsx`) and
 * the stage view (`src/ui/stage/StageView.tsx`) can never disagree about a lane. Each surface keeps its
 * own vocabulary for the word (`LaneWord` → text); the derivation is shared.
 *
 * Reactive: `createLaneView` builds memos, so call it during component setup, never from the 60 fps
 * draw loop (invariant 6).
 */

/**
 * Display states add 'ARMED' — a track that pressed REC but is still waiting for its downbeat before
 * its take begins: the end of a count-in (a first take's, or a later take's armed while the loops are
 * stopped), or the master loop boundary (a later take armed beside playing loops). The engine reports
 * this as RECORDING + `armed`; surfacing it as its own state stops the lane from reading "recording"
 * (red) for up to a full loop while nothing is actually being kept (UX: the single most-bitten gap on
 * every overdub), so it gets its own amber treatment (data-state="armed").
 * LISTENING is the AUTO REC sibling: first-track REC is waiting for input rather than a known grid edge.
 */
type DisplayState = TrackState | 'ARMED' | 'LISTENING';

/** A display state in the lanes' data-state vocab (drives --sc and the per-state treatment in CSS). */
export const DATA_STATE: Readonly<Record<DisplayState, string>> = {
  EMPTY: 'empty',
  RECORDING: 'rec',
  ARMED: 'armed',
  LISTENING: 'listening',
  OVERDUBBING: 'dub',
  PLAYING: 'play',
  STOPPED: 'stop',
};

/** The word a lane reads as: its display state, unless a fade (FADING), a pending loop-end
 * stop (ENDING), a mute over a take that is not capturing (MUTED) or a rolling RETAKE (TAKE, with
 * `retakePass`) outranks it. */
export type LaneWord = DisplayState | 'FADING' | 'ENDING' | 'MUTED' | 'TAKE';

/** What the next REC/DUB press on a lane does, as its big key shows it: a symbol and one word. 'ENDS': nothing more
 * to give, PLAY/STOP has closed the take and it lands STOPPED at its bar line. */
export type NextPress = 'ENDS' | 'REC' | 'LISTEN' | 'CANCEL' | 'LOOP' | 'LAYER' | 'KEEP';

interface LaneView {
  displayState: Accessor<DisplayState>;
  word: Accessor<LaneWord>;
  /** A stop is pending: at the loop end, or where a fade ends. */
  stopping: Accessor<boolean>;
  /** The lane fades out (FADE) and stops where the fade ends. */
  fading: Accessor<boolean>;
  muted: Accessor<boolean>;
  /** CLEAR is armed on this lane (the engine's `LaneInfo.clearArmed`): its next CLEAR press clears it. */
  clearArmed: Accessor<boolean>;
  /** A refused press's reason on this lane (gates.ts `refuseOnLane`), while the cue lasts, or CLEAR's arm
   * on it (`clearArmed`); else ''. */
  cue: Accessor<string>;
  /** No device runs (on the selected lane), or why the lane's take hears nothing (`takeSilence`); else ''. */
  silence: Accessor<string>;
  /** The well's message: the cue, else the pending stop, the take's silence, the armed wait, the AUTO REC
   * listen or the take chain's word; else ''. */
  wellMsg: Accessor<string>;
  /** What this EMPTY lane waits for. 'NEXT' when an approved RETAKE hands it the recording (the engine's
   * `LaneInfo.next`); else the take chain on it while FIXED is on (the engine's `configure_end`): 'RETAKE'
   * while RETAKE is on and 'NOFIT' while FIXED's bars do not fit the loop (a take would not hand off), else
   * 'NEXT' while a chain take records and this lane records after it, else 'CHAIN'; null when the lane is
   * not chained, not EMPTY, or FIXED is off. */
  chain: Accessor<'CHAIN' | 'NEXT' | 'RETAKE' | 'NOFIT' | null>;
  /** The count-in numeral (4-3-2-1) of an armed take that is counted in; 0 otherwise. */
  wellCount: Accessor<number>;
  /** What the next press of the big key does here (gates apart: a refused key says why in its title). */
  next: Accessor<NextPress>;
  /** The count-in drawn on the lane, in beats: before the press that starts one (the selected EMPTY lane), and
   * while it runs (`wellCount` is the beat lit); 0 where no count comes. */
  countRow: Accessor<number>;
  /** The empty looper's start line (the looper lanes' only; the stage view has no keys to name). */
  startLine: Accessor<boolean>;
}

/** The channel slot `slot` reads, as its own control names it (`SlotControls.tsx` `InputPick`): what the device
 * reads for the pick, or the pick itself while no device says. */
function inputName(slot: 0 | 1): string {
  const pick = engineSlotInputChannels()[slot];
  const d = engineDevice();
  const asked = d?.inputRequests?.[slot];
  const read = d?.inputOpen && asked !== undefined && samePick(asked, pick) ? d.inputChannels?.[slot] : undefined;
  const p = read ?? pick;
  return p === null ? 'THE INPUT' : `IN ${Array.isArray(p) ? `${p[0] + 1}+${p[1] + 1}` : p + 1}`;
}

/**
 * Why lane `i`'s take hears nothing, with where to look; '' while it hears, or while the lane does not
 * capture. Certain from the REC press on while neither slot can reach a take, and measured once a take has
 * had a silent bar (`takeUnheard`). AUTO REC's listen and a pending stop keep their own words. Reactive.
 */
export function takeSilence(i: number): string {
  const t = looper.track(i)();
  if ((t.state !== 'RECORDING' && t.state !== 'OVERDUBBING') || t.autoArmed || t.stopAt !== null || t.fading) return '';
  if (!reachesTake(0) && !reachesTake(1)) return `NOTHING LIVE · PRESS LIVE ON ${slotLetter(slotToHear())}`;
  if (!looper.takeUnheard(i)) return '';
  const active = activeSlot();
  const heard = inputReachesTake(active);
  // The active slot plays notes: a silent bar is a synth nobody has played yet, live input beside it or not.
  if (!heard && reachesTake(active)) return '';
  const slot = heard ? active : active === 0 ? 1 : 0;
  return inputReachesTake(slot) ? `NOTHING HEARD · CHECK ${inputName(slot)} ON ${slotLetter(slot)}` : '';
}

/** The shared view of lane `i`. */
export function createLaneView(i: number): LaneView {
  const track = looper.track(i);
  const stopping = () => track().stopAt !== null;
  const fading = () => track().fading === true;
  const muted = () => looper.trackMuted(i);
  // RECORDING-but-armed becomes its own 'ARMED' (waiting-for-downbeat) state. Memoized so unrelated
  // public-track changes cannot re-run what hangs off it (the lane core's glyph is fresh JSX per call).
  const displayState = createMemo((): DisplayState => {
    const t = track();
    if (t.state !== 'RECORDING') return t.state;
    if (t.autoArmed) return 'LISTENING';
    return t.armed ? 'ARMED' : 'RECORDING';
  });
  // The word says what the lane SOUNDS like: a muted take that is playing or stopped reads MUTED (the
  // loop still runs — the playhead keeps moving); a live capture keeps its own word so REC/OVERDUB is
  // never hidden behind a mute. FADING, and ENDING (stop at loop end), outrank both.
  const word = createMemo((): LaneWord => {
    const d = displayState();
    if (fading()) return 'FADING';
    if (stopping()) return 'ENDING';
    if (muted() && (d === 'PLAYING' || d === 'STOPPED')) return 'MUTED';
    if (track().retakePass > 0) return 'TAKE'; // a rolling RETAKE counts its passes
    return d;
  });
  // CLEAR armed on the lane, as the engine holds it: one arm for every hand, which the engine drops on
  // its window's end, any other looper press and a device stop.
  const clearArmed = () => track().clearArmed;
  // A refused press's reason, or CLEAR's arm.
  const cue = createMemo(() => {
    const c = laneCue();
    if (c !== null && c.track === i) return c.text;
    return clearArmed() ? refusalText('ConfirmClear') : '';
  });
  // Only ARMED/LISTENING, a pending stop and the take chain carry a well message; an EMPTY lane's says
  // nothing else (its record core already says "press to record"), and the empty looper's start line is
  // apart from it (`startLine`). A refusal cue outranks every message while it lasts.
  // A take behind the forced count-in → the well counts it down big (4-3-2-1, the numeral is
  // clock.countLeft); a take waiting for the loop boundary → plain text. Which one is the engine's to
  // say: a FIRST take (no master yet) is always counted in, and a LATER take is counted in when the
  // engine counts (armed while every loop is stopped), which the engine store's reducer notes per lane
  // as the count's beats arrive (`looper.trackCounted`) and holds until the lane leaves its wait (the
  // numeral reads 0 before the first count beat is heard, and between the last one and the take). Never
  // guessed from which lanes play.
  const countedIn = () => displayState() === 'ARMED' && (looper.masterLengthFrames() === 0 || looper.trackCounted(i));
  // The take chain. A chain runs while a chained lane's take records (not armed: the count-in is not the
  // chain yet), and the lane after it is the next chained EMPTY one in lane order from it, wrapping, as
  // the engine hands off (`Looper::finish_capture`). It hands off only where the chain can run, the
  // engine's `configure_end`: FIXED on, RETAKE off (with FIXED on, RETAKE always rolls, and a rolling take
  // never chains), and FIXED's take fitting the loop; a mark that cannot run says why instead of NEXT. A
  // stop press on the chain's take clears that lane's mark (`stop_capture`), so NEXT goes with it.
  const chain = createMemo((): ReturnType<LaneView['chain']> => {
    const t = track();
    if (t.state === 'EMPTY' && t.next) return 'NEXT';
    if (t.state !== 'EMPTY' || !t.chained || !looper.fixedLengthEnabled()) return null;
    if (looper.retakeEnabled()) return 'RETAKE';
    if (!looper.chainFits()) return 'NOFIT';
    const n = looper.trackCount;
    const rec = Array.from({ length: n }, (_, j) => looper.track(j)()).findIndex(
      (r) => r.state === 'RECORDING' && r.chained && !r.armed && !r.autoArmed,
    );
    if (rec < 0) return 'CHAIN';
    for (let k = 1; k < n; k++) {
      const j = (rec + k) % n;
      const l = looper.track(j)();
      if (l.chained && l.state === 'EMPTY') return j === i ? 'NEXT' : 'CHAIN';
    }
    return 'CHAIN';
  });
  // Without a device no key here does anything: the selected lane says so for as long as it lasts.
  const noDevice = () => !engineDevice() && engineOpenFailure() !== null && looper.selectedTrack() === i;
  const silence = createMemo(() => (noDevice() ? 'NO AUDIO DEVICE' : takeSilence(i)));
  const wellMsg = () => {
    if (cue()) return cue();
    if (noDevice()) return silence(); // a fade or a stop waits too
    if (fading()) return 'FADING OUT';
    if (stopping()) return 'STOPPING AT LOOP END';
    // Over the wait's words but beside the numeral (`wellCount`): the count still has to be read.
    if (silence()) return silence();
    if (displayState() === 'ARMED') return countedIn() ? 'COUNT-IN' : 'WAITING FOR DOWNBEAT';
    if (displayState() === 'LISTENING') return 'WAITING FOR INPUT';
    const c = chain();
    if (c === 'NEXT') return 'NEXT';
    if (c === 'RETAKE') return 'CHAIN · OFF WHILE RETAKE IS ON';
    if (c === null) return '';
    const bars = looper.fixedTakeBars();
    const word = `${bars} ${bars === 1 ? 'BAR' : 'BARS'}`;
    // FIXED's bars that neither repeat across the loop nor make whole loops record an ordinary take.
    return c === 'CHAIN' ? `CHAIN · ${word}` : `CHAIN · ${word} DO NOT FIT THE LOOP`;
  };
  const wellCount = () => (!cue() && countedIn() ? clock.countLeft() : 0);
  // On a guitar-first install that has never held a loop (`startLineOwed`), while all five lanes are
  // EMPTY (so nothing is armed either), the selected lane's well says how to start: the key and the
  // pedal that record onto it. Any well message outranks it (AUTO REC's listen, a refusal); an arm
  // takes it away and a cancelled one brings it back, but the first loop any lane holds ends it for
  // good on this install (`engine-store.ts` `applyLane`), so CLEAR ALL never brings it back.
  const startLine = createMemo(
    () =>
      startLineOwed() &&
      looper.selectedTrack() === i &&
      wellMsg() === '' &&
      Array.from({ length: looper.trackCount }, (_, j) => looper.track(j)().state === 'EMPTY').every(Boolean),
  );
  const next = (): NextPress => {
    switch (displayState()) {
      case 'EMPTY':
        // Beside a rolling RETAKE the press approves that take and records after it: nothing listens.
        return looper.masterLengthFrames() === 0 &&
          looper.autoRecordEnabled() &&
          Array.from({ length: looper.trackCount }, (_, j) => looper.track(j)().state).every((s) => s === 'EMPTY')
          ? 'LISTEN'
          : 'REC';
      case 'ARMED':
      case 'LISTENING':
        return 'CANCEL';
      case 'RECORDING':
        return track().endsStopped ? 'ENDS' : 'LOOP';
      case 'OVERDUBBING':
        return 'KEEP';
      default:
        return 'LAYER';
    }
  };
  // The engine counts a take in while nothing runs (`Looper::rec_dub`, `idle`): a first take unless AUTO REC
  // listens instead, and a later one over stopped loops.
  const countRow = createMemo(() => {
    if (cue() || noDevice()) return 0;
    if (countedIn()) return clock.meter().beats;
    if (displayState() !== 'EMPTY' || looper.selectedTrack() !== i || chain() !== null || next() === 'LISTEN' || !recDubGate(i).ok) return 0;
    const idle = Array.from({ length: looper.trackCount }, (_, j) => looper.track(j)().state).every((s) => s === 'EMPTY' || s === 'STOPPED');
    return idle ? clock.meter().beats : 0;
  });
  return { next, countRow, displayState, word, stopping, fading, muted, clearArmed, cue, chain, silence, wellMsg, wellCount, startLine };
}
