import { createSignal } from 'solid-js';
import { clock, looper, sampleRate } from '../state/audio';
import { replacingChain } from '../state/instrument-slots';
import { framesPerBar } from '../state/quantize';
import type { Refusal } from '../../platform';

/**
 * OWNS: the looper UI's refusal gates, its screen-reader announcement line and the sighted lane cue.
 * One predicate per control the UI disables and titles (the lane core, ▶/■, ↺ REV, ↶ UNDO and EDIT's
 * COPY, WIDE and TRIM; the command bar's TAP, FADE, FIXED, RETAKE and AUTO REC), returning WHY a press is refused, so the control's disabled
 * state and its title speak the vocabulary a refused key or pedal press speaks. The engine
 * keeps its own self-protection; these mirror it for the UI, they do not replace it. A hands-free press is
 * gated by the engine, which names its reason by the same vocabulary (`refusalText`, `lf_engine::Refusal::text`);
 * TAP, which the UI owns, is gated here (`src/app/actions.ts`).
 *
 * Reactive: the gates read the looper's public track signals, so call them from JSX, memos or an event
 * handler — never from the 60 fps draw loop (invariant 6).
 */
export type Gate = { ok: true } | { ok: false; reason: string };

/** `text` as a title or tooltip reads: its first letter capitalised. The vocabulary below stays lowercase,
 * since an announcement and a lane cue carry it after a track ("Track 1: nothing to play, record first"). */
export function sentence(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** A gate's refusal for a control's title, in sentence case, or undefined when it lets the press through. */
export function why(g: Gate): string | undefined {
  return g.ok ? undefined : sentence(g.reason);
}

/** Shared frozen results, one object per outcome, so a per-lane memo over a gate sees an unchanged
 * outcome as `===`-equal and settles instead of re-firing its disabled/title/aria subscribers. */
const OK: Gate = Object.freeze({ ok: true });
type Refused = Extract<Gate, { ok: false }>;
const refuse = (reason: string): Refused => Object.freeze({ ok: false, reason });

/** The refusal vocabulary: short phrases a title (through `why`), an announcement and a lane cue all carry.
 * A control's aria-label names its action and never a reason: the title, its description, says why.
 * An engine refusal's row carries the engine's name for it. */
const REFUSAL = {
  Stopping: refuse('stopping at loop end, wait or stop now'),
  PlayFirst: refuse('play first to overdub'),
  Reversed: refuse('overdub unavailable while reversed, switch to forward first'),
  OtherRecording: refuse('another track is recording, stop it first'),
  Empty: refuse('nothing to play, record first'),
  NoUndo: refuse('nothing to undo, overdub first'),
  NoClear: refuse('nothing to clear'),
  /** CLEAR's first press, by any hand: the engine clears on the second (the lane's `clearArmed`). */
  ConfirmClear: refuse('press again to clear'),
  NoMute: refuse('nothing to mute, record first'),
  NoReverse: refuse('nothing to reverse, record first'),
  NoCopy: refuse('nothing to copy, record first'),
  NoFreeLane: refuse('no empty track to copy to'),
  TempoLocked: refuse('tempo locked to the loop, clear all to retap'),
  FixedCapturing: refuse('a take is recording, FIXED changes after it'),
  FixedRetake: refuse('RETAKE is on, so FIXED is ignored'),
  RetakeCapturing: refuse('a take is recording, RETAKE changes after it'),
  AutoRecCapturing: refuse('a take is recording, AUTO REC changes after it'),
  AutoRecLocked: refuse('AUTO REC starts a first take, clear all to use it'),
  TunerCapturing: refuse('a take is recording, the tuner opens after it'),
  Capturing: refuse('this track is recording, stop it first'),
  NoTrim: refuse('nothing to trim, the loop needs two bars or more'),
  NoEdit: refuse('nothing to edit, record first'),
  Fading: refuse('fading out, wait or stop now'),
  NoFade: refuse('nothing is playing to fade'),
} satisfies Record<Refusal, Refused> & Record<string, Refused>;

/** The words for an engine refusal: the vocabulary above. */
export function refusalText(reason: Refusal): string {
  return REFUSAL[reason].reason;
}

/** A lane with a pending stop refuses what would outlive it: a fade's, or the loop end's. */
function stopping(t: { stopAt: number | null; fading?: boolean }): Gate | null {
  if (t.stopAt === null) return null;
  return t.fading ? REFUSAL.Fading : REFUSAL.Stopping;
}

/** Any lane capturing (RECORDING incl. armed/listening, or OVERDUBBING) other than `except`. */
function otherCapturing(except = -1): boolean {
  for (let j = 0; j < looper.trackCount; j++) {
    if (j === except) continue;
    const s = looper.track(j)().state;
    if (s === 'RECORDING' || s === 'OVERDUBBING') return true;
  }
  return false;
}

/** A rolling RETAKE opens the EMPTY lanes' REC as its approve-and-record-next gesture; while the approved
 * pass finishes, REC on another EMPTY lane takes the turn over from the one that is next. */
function retakeOpensEmpty(): boolean {
  for (let j = 0; j < looper.trackCount; j++) {
    const t = looper.track(j)();
    if (t.retakePass > 0 || t.next) return true;
  }
  return false;
}

// Both a lane button and a transport key can start a take during an asynchronous recall.
export function recallRefusal(i: number): string | undefined {
  if (!replacingChain()) return;
  const state = looper.track(i)().state;
  if (state !== 'RECORDING' && state !== 'OVERDUBBING') return 'Wait for the sound to finish loading.';
}

/** May the REC/DUB core of lane `i` act now? A live capture on the lane itself can always be ended. */
export function recDubGate(i: number): Gate {
  const reason = recallRefusal(i);
  if (reason) return { ok: false, reason };
  const t = looper.track(i)();
  if (t.state === 'RECORDING' || t.state === 'OVERDUBBING') return OK;
  const ending = stopping(t);
  if (ending) return ending;
  if (t.state === 'STOPPED') return REFUSAL.PlayFirst;
  if (t.state === 'PLAYING' && t.reversed) return REFUSAL.Reversed;
  if (otherCapturing(i) && !(t.state === 'EMPTY' && retakeOpensEmpty())) {
    return REFUSAL.OtherRecording;
  }
  return OK;
}

/** May the PLAY/STOP cap of lane `i` act now? Only an EMPTY lane has nothing to start or stop. */
export function playStopGate(i: number): Gate {
  return looper.track(i)().state === 'EMPTY' ? REFUSAL.Empty : OK;
}

/** The whole bars of the master loop, or 0 when there is none or it is no whole number of bars (a
 * foreign import): what TRIM can keep a part of. */
export function loopWholeBars(): number {
  const master = looper.masterLengthFrames();
  const fpb = framesPerBar(clock.bpm(), sampleRate(), clock.meter().beats);
  return master > 0 && master % fpb === 0 ? master / fpb : 0;
}

/** May TRIM (the lane's ✂ TRIM, the halve pedal) act on lane `i`? The engine's own check
 * (`Looper::trim`), in its order: not while the lane captures, only a committed loop of
 * two whole bars or more, and not while it stops (at the loop end, or where a fade ends). */
export function trimGate(i: number): Gate {
  const t = looper.track(i)();
  if (t.state === 'RECORDING' || t.state === 'OVERDUBBING') return REFUSAL.Capturing;
  if (t.state === 'EMPTY' || loopWholeBars() < 2) return REFUSAL.NoTrim;
  return stopping(t) ?? OK;
}

/** May ↶ UNDO act on lane `i`? The engine's check (`Action::Undo`): something to undo, and no stop pending. */
export function undoGate(i: number): Gate {
  const t = looper.track(i)();
  if (!t.canUndo) return REFUSAL.NoUndo;
  return stopping(t) ?? OK;
}

export const UNDO_TEXT = {
  glyph: '↶',
  word: 'UNDO',
  hint: 'undo the last overdub or trim',
  label: (track: number) => `Track ${track} undo the last overdub or trim`,
  title: 'Undo the last overdub or trim',
};
const REDO_TEXT: typeof UNDO_TEXT = {
  glyph: '↷',
  word: 'REDO',
  hint: 'bring back the overdub or trim',
  label: (track) => `Track ${track} redo the overdub or trim`,
  title: 'Bring back the overdub or trim you undid',
};

/** What lane `i`'s one UNDO key says: REDO while the engine's next UNDO brings back what the last one took
 * away. The press is the same `Undo` either way. A pending stop refuses it and leaves the word. */
export function undoText(i: number): typeof UNDO_TEXT {
  return looper.track(i)().canRedo ? REDO_TEXT : UNDO_TEXT;
}

/** May ↺ REV act on lane `i`? The engine's check (`Action::Reverse`): a committed loop, no stop pending. */
export function reverseGate(i: number): Gate {
  const t = looper.track(i)();
  if (!t.canReverse) return REFUSAL.NoReverse;
  return stopping(t) ?? OK;
}

/** May COPY or WIDE act on lane `i`? The engine's check (`Action::Copy`): a committed loop, and an EMPTY
 * lane to copy it to. (Its last refusal, a restart pending, has no sign in the feed: the engine names it.) */
export function copyGate(i: number): Gate {
  if (!looper.track(i)().canReverse) return REFUSAL.NoCopy;
  for (let j = 0; j < looper.trackCount; j++) {
    const t = looper.track(j)();
    if (t.state === 'EMPTY' && !t.next) return OK; // a lane that records next is taken
  }
  return REFUSAL.NoFreeLane;
}

/** May lane `i`'s EDIT pill open? Only over a committed loop: what COPY, WIDE and TRIM act on. Each of
 * them then gates itself inside the popover. */
export function editGate(i: number): Gate {
  return looper.track(i)().canReverse ? OK : REFUSAL.NoEdit;
}

/** May TAP set the tempo? Not once a loop has fixed it. */
export function tapGate(): Gate {
  return clock.bpmLocked() ? REFUSAL.TempoLocked : OK;
}

/** May FIXED be switched? Not while a capture reads it, nor while RETAKE (whose passes roll at the
 * loop's length) overrides it over a loop. The engine's own check of its toggle (`Looper::toggle_gate`);
 * this one disables the control and titles it. */
export function fixedGate(): Gate {
  if (otherCapturing()) return REFUSAL.FixedCapturing;
  if (looper.retakeEnabled() && looper.masterLengthFrames() > 0) return REFUSAL.FixedRetake;
  return OK;
}

/** May RETAKE be switched? Not while a capture reads it (it is read at arm). */
export function retakeGate(): Gate {
  return otherCapturing() ? REFUSAL.RetakeCapturing : OK;
}

/** May AUTO REC be switched? Not while a capture reads it, nor once a loop has locked the tempo (it only
 * starts a first take). */
export function autoRecGate(): Gate {
  if (otherCapturing()) return REFUSAL.AutoRecCapturing;
  if (clock.bpmLocked()) return REFUSAL.AutoRecLocked;
  return OK;
}

/** May FADE act? The engine's own check (`Looper::fade_all`), in its order: a fade running is stopped at once by a second press; not while a lane records or overdubs; only with a lane
 * playing. */
export function fadeGate(): Gate {
  const tracks = Array.from({ length: looper.trackCount }, (_, j) => looper.track(j)());
  if (tracks.some((t) => t.fading)) return OK;
  if (tracks.some((t) => t.state === 'RECORDING' || t.state === 'OVERDUBBING')) return REFUSAL.Capturing;
  return tracks.some((t) => t.state === 'PLAYING') ? OK : REFUSAL.NoFade;
}

// The looper's polite live-region text (rendered by Looper.tsx). `equals: false` so the same refusal
// pressed twice is written again rather than deduped away.
const [liveMsg, setLiveMsg] = createSignal('', { equals: false });
export { liveMsg };

/** Put `msg` on the looper's screen-reader status line. */
export function announceLooper(msg: string): void {
  setLiveMsg(msg);
}

/** The lane a keyboard press was refused on, and why. Looper.tsx shows `text` in that lane's well. */
type LaneCue = { track: number; text: string };

// The sighted twin of the announcement. One cue at a time: a newer one replaces it. Written by the key
// press and by this UI timer only, never by an audio-path timer (invariant 6).
const [laneCue, setLaneCue] = createSignal<LaneCue | null>(null);
export { laneCue };
let cueTimer: ReturnType<typeof setTimeout> | undefined;

/** How long a refusal stays on the lane. */
const CUE_MS = 1600;

/** Refuse a transport press on lane `i`: say why on the lane for `ms` and on the screen-reader line. */
export function refuseOnLane(i: number, reason: string, ms = CUE_MS): void {
  announceLooper(`Track ${i + 1}: ${reason}`);
  clearTimeout(cueTimer);
  setLaneCue({ track: i, text: reason });
  cueTimer = setTimeout(() => setLaneCue(null), ms);
}

/** Take the lane cue down early: an accepted press makes the old reason stale. */
export function dismissLaneCue(): void {
  clearTimeout(cueTimer);
  setLaneCue(null);
}
