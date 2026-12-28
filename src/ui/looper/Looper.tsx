import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount, type JSX } from 'solid-js';
import { clock, looper, sampleRate, type TrackState } from '../state/audio';
import { framesPerBar } from '../state/quantize';
import { registerLane, setGridBeats, setLaneFade, unregisterLane } from './waveform';
import { anyTrackIn, masterBars, noEnterRepeat, volumeDb } from './shared';
import { announceLooper, liveMsg, playStopGate, recDubGate, reverseGate, sentence, undoGate, undoText, why } from './gates';
import { DATA_STATE, createLaneView, takeSilence, type LaneWord, type NextPress } from './lane-state';
import { FxPanel } from './FxPanel';
import { mixGesture } from './mix-gesture';
import { Edit } from './Edit';
import { trackTags } from '../state/sound-tags';
import { recallSound, soundBusy } from '../state/sounds';
import { inputArmed } from '../state/native-io';
import { runAction } from '../../app/actions';
import './looper.css';

/**
 * The looper UI: five lanes of equal height stacked in the looper zone (composition binding:
 * `src/ui/AGENTS.md`), each read left to right as HEAD | GLASS | MIX, the columns aligned to the pixel down
 * the five:
 * - the head: the lane number printed large over its state word (a lit legend in the state colour, no
 *   plate), beside it the layer tag; the BIG KEY, which says what its next press gives (a symbol, and one
 *   word on the selected lane); STOP over the recessed CLR;
 * - the glass: this lane's strip of the one recessed pane (the waveform canvas, drawn by waveform.ts)
 *   with the count-in, the well messages, the start line and the pen (the live input's level, on the
 *   playhead: open while heard, filled while taken) over it;
 * - the mix: FX and MUTE (latched) and REV, UNDO, EDIT (momentary) in one row, then the level
 *   fader with its printed scale, ONE value window (level and pan) and the pan knob. Under 1200 px REV and
 *   UNDO fold into EDIT's menu and the knob into the window's pan field (`narrow`, below).
 *
 * A presentation layer: the audio engine and the per-track state machine live elsewhere, and the
 * waveform.ts rAF renderer draws each <canvas> by reading non-reactive looper getters. The lane's state
 * colour `--sc` (looper.css) lights the number and the state word; the wave is coloured by
 * waveform.ts. The selection is chrome: the strip one tone up, its head the brightest (looper.css).
 */

/** The state word under the lane number for each `LaneWord` (a rolling RETAKE's TAKE adds its pass
 * count). REC and OVERDUB need no mark of their own in the word: the filled pen and the big key's symbol
 * carry them past greyscale (D14). */
const STATE_WORD: Record<Exclude<LaneWord, 'TAKE'>, string> = {
  EMPTY: 'EMPTY',
  RECORDING: 'REC',
  ARMED: 'WAIT',
  LISTENING: 'LISTEN',
  OVERDUBBING: 'OVERDUB',
  PLAYING: 'PLAYING',
  STOPPED: 'STOPPED',
  FADING: 'FADING',
  ENDING: 'ENDING',
  MUTED: 'MUTED',
};

/** The fader's printed scale, in percent of the 0..150 travel: its ticks, and the 0 dB mark at 100. */
const FADER_TICKS = [0, 25, 50, 75, 125, 150];

function Fader(props: { index: number; disabled: boolean }) {
  // Production volume runs 0..1.5; preserve the 1.5 ceiling + 0 dB detent at 1.0.
  // The `.k-fader` recipe (a native <input type=range>) over a 0..150 integer domain (= vol × 100), its
  // scale printed under the slot (ticks and the 0 dB mark). The dB read-out is the value window's
  // (TrackLane). It shows its gesture's value until the engine has it (`mixGesture`), and builds on what
  // it shows. A double-click resets it to 0 dB, as the slot fader and the pan do.
  const vol = () => looper.mixShown(props.index, 'volume');
  const gesture = mixGesture(props.index, 'volume');

  const onInput = (e: Event) => {
    const input = e.target as HTMLInputElement;
    let v = Number(input.value) / 100;
    if (Math.abs(v - 1.0) < 0.05) v = 1.0; // 0 dB detent
    looper.setVolume(props.index, v);
    // Resync the DOM to the SHOWN value: inside the detent zone the snapped 1.0 equals the value already
    // shown, so Solid re-renders nothing and the native thumb would drift from the dB read-out for the
    // rest of the drag. Writing it back also makes the detent read as a magnetic snap on the thumb itself.
    input.value = String(Math.round(vol() * 100));
  };
  const onKeyDown = (e: KeyboardEvent) => {
    gesture.onKeyDown();
    if (props.disabled) return;
    // Coarser 0.05 keyboard step (the native step is fine for drag) — Right/Up raise, Left/Down lower.
    if (e.key === 'ArrowRight' || e.key === 'ArrowUp') {
      looper.setVolume(props.index, Math.min(1.5, vol() + 0.05));
      e.preventDefault();
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') {
      looper.setVolume(props.index, Math.max(0, vol() - 0.05));
      e.preventDefault();
    }
  };

  return (
    <div class="lp-lane__vol">
      <input
        class="k-fader lp-vbar"
        type="range"
        min="0"
        max="150"
        step="1"
        value={Math.round(vol() * 100)}
        disabled={props.disabled}
        aria-label={`Track ${props.index + 1} volume`}
        aria-valuetext={volumeDb(vol())}
        title={props.disabled ? undefined : 'Track volume. Double-click for 0 dB'}
        onInput={onInput}
        onKeyDown={onKeyDown}
        onKeyUp={gesture.onKeyUp}
        onPointerDown={gesture.onPointerDown}
        onLostPointerCapture={gesture.onLostPointerCapture}
        onDblClick={(e) => {
          // One send, and none when it already shows 0 dB. Resync the thumb as `onInput` does.
          if (props.disabled || vol() === 1.0) return;
          looper.setVolume(props.index, 1.0);
          e.currentTarget.value = String(Math.round(vol() * 100));
        }}
        onBlur={gesture.onBlur}
      />
      {/* the printed scale: each mark under the thumb's centre at its value (looper.css `--at`) */}
      <div class="lp-vbar__scale" aria-hidden="true">
        <For each={FADER_TICKS}>{(m) => <i class="lp-vbar__tick" style={{ '--at': m / 150 }} />}</For>
        <i class="lp-vbar__tick lp-vbar__unity" style={{ '--at': 100 / 150 }} />
        <span class="lp-vbar__zero" style={{ '--at': 100 / 150 }}>
          0
        </span>
      </div>
    </div>
  );
}

/** A pan as its read-out says it: `L 30`, `C` or `R 30` (percent of the way to that side). */
function panText(pan: number): string {
  const pct = Math.round(pan * 100);
  if (pct === 0) return 'C';
  return pct < 0 ? `L ${-pct}` : `R ${pct}`;
}

/** The pointer's detent around the centre, in percent: a drag inside it lands on the centre. The keys
 * step across it. */
const PAN_DETENT = 2;

/** The knob's printed ring: eleven ticks from -135° to 135° and the centre mark at 12 o'clock, in a
 * 52-unit box round a 32-unit knob (looper.css sizes it with the knob). */
const KNOB_TICKS = Array.from({ length: 11 }, (_, i) => {
  const a = ((-135 + 27 * i) * Math.PI) / 180;
  const r0 = 18.5;
  const r1 = i === 0 || i === 10 ? 23.5 : 22.5;
  const f = (n: number) => n.toFixed(2);
  return { x1: f(26 + r0 * Math.sin(a)), y1: f(26 - r0 * Math.cos(a)), x2: f(26 + r1 * Math.sin(a)), y2: f(26 - r1 * Math.cos(a)), major: i === 0 || i === 10 };
});
const KnobRing = (): JSX.Element => (
  <svg class="lp-knob__ring" viewBox="0 0 52 52" aria-hidden="true">
    <For each={KNOB_TICKS}>{(t) => <line class={t.major ? 'is-major' : undefined} x1={t.x1} y1={t.y1} x2={t.x2} y2={t.y2} />}</For>
    <line class="is-centre" x1="26" y1="7.5" x2="26" y2="2.5" />
  </svg>
);

/**
 * The lane's pan: the `.k-knob` turned by the pan (-135° hard left, 135° hard right), driven by a native
 * range over -100..100 (percent of the way to a side) laid over it, so it drags, steps and speaks as a
 * slider. Folded (`narrow`), the knob goes and the range lies over the value window's pan field, where
 * the pan is printed. A drag snaps to the centre inside the detent; the arrow keys step by 1 and Page
 * Up/Down by 10 (no detent), Home and End go hard left and right, and 0 (while focused), a double-click
 * or an Alt-click centre it. It shows its gesture's value until the engine has it (`mixGesture`), as the
 * fader does.
 */
function Pan(props: { index: number; disabled: boolean }) {
  const pan = () => looper.mixShown(props.index, 'pan');
  const gesture = mixGesture(props.index, 'pan');
  const pct = () => Math.round(pan() * 100);
  /** A pointer is down on it: only its drag snaps inside the detent. */
  let pointerHeld = false;
  /** An Alt-press centres, and its drag stays there until the pointer lets go. */
  let altHeld = false;
  const release = () => (pointerHeld = altHeld = false);

  const set = (v: number, input: HTMLInputElement) => {
    looper.setPan(props.index, v / 100);
    // Resync the DOM to the SHOWN value (inside the detent the thumb would drift from it), as the fader.
    input.value = String(pct());
  };
  const onInput = (e: Event) => {
    const input = e.target as HTMLInputElement;
    const v = Number(input.value);
    set(altHeld || (pointerHeld && Math.abs(v) <= PAN_DETENT) ? 0 : v, input);
  };
  const onPointerDown = (e: PointerEvent) => {
    gesture.onPointerDown();
    pointerHeld = true;
    altHeld = e.altKey;
    if (altHeld && !props.disabled) set(0, e.currentTarget as HTMLInputElement);
  };
  const onKeyDown = (e: KeyboardEvent) => {
    gesture.onKeyDown();
    if (props.disabled) return;
    const step: Record<string, number> = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1, PageUp: 10, PageDown: -10 };
    let v: number;
    if (e.key in step) v = Math.max(-100, Math.min(100, pct() + step[e.key]));
    else if (e.key === 'Home') v = -100;
    else if (e.key === 'End') v = 100;
    else if (e.key === '0') v = 0;
    else return;
    e.preventDefault();
    set(v, e.currentTarget as HTMLInputElement);
  };

  return (
    <div class="lp-lane__pan">
      <KnobRing />
      <div class="k-knob lp-knob" style={{ '--a': `${pan() * 135}deg` }} aria-disabled={props.disabled ? 'true' : undefined} />
      <input
        class="lp-pan"
        type="range"
        min="-100"
        max="100"
        step="1"
        value={pct()}
        disabled={props.disabled}
        aria-label={`Track ${props.index + 1} pan`}
        aria-valuetext={panText(pan())}
        title={props.disabled ? undefined : 'Pan: L, C (centre) or R. Double-click for the centre'}
        onInput={onInput}
        onKeyDown={onKeyDown}
        onKeyUp={gesture.onKeyUp}
        onPointerDown={onPointerDown}
        onPointerUp={release}
        onPointerCancel={release}
        onLostPointerCapture={() => {
          release();
          gesture.onLostPointerCapture();
        }}
        onDblClick={(e) => !props.disabled && set(0, e.currentTarget)}
        onBlur={() => {
          release();
          gesture.onBlur();
        }}
      />
    </div>
  );
}

/** A lane volume's read-out in the value window: the figure, its unit smaller (`volumeDb`'s text whole,
 * so the read-out still says `+0.0 dB`). */
function DbText(props: { text: string }) {
  const parts = () => /^(.*?)( dB)?$/.exec(props.text) ?? [props.text, props.text];
  return (
    <>
      {parts()[1]}
      <Show when={parts()[2]}>
        <span class="lp-unit">{parts()[2]}</span>
      </Show>
    </>
  );
}

/** Stop a smooth scroll still running in the lane stack where it is: an instant scroll to the current
 * offset cancels it. */
function haltScroll(stack: HTMLElement | null | undefined): void {
  stack?.scrollTo({ top: stack.scrollTop, behavior: 'instant' });
}

/**
 * Scroll the lane stack just enough to show `lane` whole, from the nearer edge, and not at all when it
 * already shows; instantly under reduced motion. Only the stack scrolls: `scrollIntoView` would walk
 * every scroll container above it too, the overflow-hidden zones included. Whole pixels, rounded past
 * the edge, so a fractional lane edge never stays under the fold. A reveal still running stops first:
 * it is headed for the lane selected before, and a lane measured as in view before it lands would ride
 * out of view with it (a double press inside its first frames).
 */
function revealLane(lane: HTMLElement): void {
  const stack = lane.parentElement;
  if (!stack) return;
  haltScroll(stack);
  const view = stack.getBoundingClientRect();
  const r = lane.getBoundingClientRect();
  const dy =
    r.top < view.top ? Math.floor(r.top - view.top) : r.bottom > view.bottom ? Math.ceil(r.bottom - view.bottom) : 0;
  if (dy === 0) return;
  const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
  stack.scrollBy({ top: dy, behavior: still ? 'instant' : 'smooth' });
}

/** The big key's symbols, one per thing its next press does (`lane-state.ts` `NextPress`). */
const NEXT_GLYPH: Record<NextPress, () => JSX.Element> = {
  REC: () => <circle class="fill" cx="12" cy="12" r="7.5" />,
  LISTEN: () => (
    <>
      <circle cx="12" cy="12" r="7.5" />
      <circle class="fill" cx="12" cy="12" r="2.6" />
    </>
  ),
  CANCEL: () => <path d="M6 6l12 12M18 6L6 18" />,
  LOOP: () => <path class="fill" d="M7 4.4v15.2L19.6 12z" />,
  LAYER: () => <path d="M12 4.2v15.6M4.2 12h15.6" />,
  ENDS: () => <rect class="fill" x="6" y="6" width="12" height="12" rx="1" />,
  KEEP: () => <path d="M4.4 12.8l5 5L19.6 6.6" />,
};

function TrackLane(props: {
  index: number;
  fxTrack: number | null;
  onToggleFx: (i: number) => void;
  fxRef: (el: HTMLButtonElement) => void;
  returnFocus?: (el: HTMLElement | undefined) => void;
}) {
  const track = looper.track(props.index);
  const state = () => track().state;
  const reversed = () => track().reversed;
  // REV and UNDO hold their columns on every lane: disabled, with the engine's reason as the title, where
  // a press would be refused (gates.ts).
  const rev = createMemo(() => reverseGate(props.index));
  const undo = createMemo(() => undoGate(props.index));
  // The lane's display state, word, well message and count-in numeral: `lane-state.ts`, shared with the
  // stage view. An EMPTY lane has no well message but the take chain's: the big key's ● already says
  // "press to record"; the spoken 'record' action lives on the key's aria-label. A guitar-first install's empty
  // looper adds one start line on the selected lane (`startLine`), naming the key and the pedal, until
  // its first loop.
  const { displayState, word, stopping, fading, muted, clearArmed, cue, chain, silence, wellMsg, wellCount, startLine, next, countRow } =
    createLaneView(props.index);
  const fxSelected = () => props.fxTrack === props.index;
  const isEmpty = () => state() === 'EMPTY';
  // Any of the lane's effects engaged in the mix the engine applied (the feed's, never a control's
  // overlay), as an input-effect plate's lamp reads its own send. The FX key's LED shows it; its lit legend says the drawer is open.
  const fxEngaged = () => !isEmpty() && looper.fxState(props.index).some((s) => !s.bypassed);
  const stateWord = () => {
    const w = word();
    return w === 'TAKE' ? `TAKE ${track().retakePass}` : STATE_WORD[w];
  };
  // What a take on this lane would hear: every live slot (GO LIVE), so on the screen the lit LIVE keys say it and
  // the pen carries no letter; a screen reader is told here. On the selected lane only, the one a press or a pedal
  // records onto. Nothing live: no source.
  const source = () => {
    if (looper.selectedTrack() !== props.index) return '';
    const [a, b] = inputArmed();
    return a && b ? 'A+B' : a ? 'A' : b ? 'B' : '';
  };

  // The big key says one thing: what the next press gives (`next`), a symbol and, on the selected lane, a word.
  // What the lane does now is the number's, the wave's and the pen's. The spoken aria carries the exact action, so the key is an action
  // button, not a toggle: no aria-pressed ("stop recording, pressed" contradicts itself). MUTE and REV below are
  // toggles: one label each, the state in aria-pressed.
  const coreGlyph = createMemo(() => (
    <svg class="lp-core__glyph" viewBox="0 0 24 24" aria-hidden="true">
      {NEXT_GLYPH[next()]()}
    </svg>
  ));
  /** The key's title in its own word: what LOOP, LAYER and KEEP give. The spoken label keeps the exact action. */
  const nextTitle = () => {
    switch (next()) {
      case 'LOOP':
        return 'Stop recording and loop it';
      case 'LAYER':
        return 'Play a layer on top of this loop';
      case 'KEEP':
        return 'Keep this layer in the loop';
      default:
        return sentence(recDubAria());
    }
  };
  // The word stands on the lane a press or a pedal acts on, and only while the press would be taken.
  const nextWord = () => (looper.selectedTrack() === props.index && recGate().ok && next() !== 'ENDS' ? next() : '');
  const recDubAria = () => {
    switch (displayState()) {
      case 'EMPTY':
        return 'record';
      case 'ARMED':
        return 'cancel, waiting for the downbeat';
      case 'LISTENING':
        return 'cancel auto record';
      case 'RECORDING':
        return next() === 'ENDS' ? 'recording to the bar line, then stopped' : 'stop recording';
      // STOPPED: recDubGate always refuses it, so the core's title says why.
      case 'PLAYING':
      case 'STOPPED':
        return 'overdub';
      case 'OVERDUBBING':
        return 'stop overdub';
    }
  };
  // The refusal gates (gates.ts) own every "why not": STOPPED (decision a — play it first), reverse
  // (M-4), a pending loop-end stop, and another lane capturing (except an EMPTY lane during a rolling
  // RETAKE). Memoized per lane so the five-lane scans run once per state change.
  // A control's aria-label names its action; a refusal goes in its title (its description), as on ↺ REV.
  const recGate = createMemo(() => recDubGate(props.index));
  const playGate = createMemo(() => playStopGate(props.index));
  const playStopGlyph = () => (state() === 'STOPPED' || state() === 'EMPTY' ? '▶' : '■');
  const playStopAction = () => (stopping() ? 'stop now' : playStopGlyph() === '▶' ? 'play' : 'stop');
  // The take chain's mark: with FIXED on, an EMPTY lane's PLAY (which has nothing to play) is CHAIN, a
  // latched key that shows the engine's mark (`chained` on the feed), never its own flip. FIXED off,
  // the key is PLAY again and a mark left on the lane waits, said in PLAY's title.
  const chained = () => track().chained;
  const chainKey = () => isEmpty() && looper.fixedLengthEnabled();
  const chainTitle = () =>
    looper.retakeEnabled()
      ? 'Take chain: it records only with RETAKE off'
      : !looper.chainFits()
        ? "Take chain: FIXED's bars must repeat across the loop or make whole loops; until they do, a take here is an ordinary take"
        : chained()
          ? 'In the take chain: one REC records each chained track in turn, for the bars on FIXED, while the ones before it play. Press to take this track out'
          : 'Add this track to the take chain: one REC records each chained track in turn, for the bars on FIXED, while the ones before it play';

  // Two-step clear: a take is irreversible, so the first press only ARMS (CLR? lit) for a short window;
  // a second press within it actually clears. No blocking window.confirm, which keeps the workflow fast.
  // It is the engine's CLEAR, one arm with the key's and a pedal's: either hand may arm and the other
  // confirm, and the key reads the engine's arm off the feed (`clearArmed`).
  let clrEl: HTMLButtonElement | undefined;

  // The waveform canvas is driven entirely by the plain-TS rAF renderer in waveform.ts; Solid only
  // mounts the element and (de)registers it. No reactivity touches the draw loop (invariant 6). The
  // <canvas> is created ONCE here and never wrapped in a keyed/conditional block, so a layout change
  // (stage resize / keyboard move / FX drawer open) never remounts it.
  // The engine's counted beats still own a forced count-in. An ordinary arm follows
  // the moving loop instead. A free take can cross that boundary without stopping.
  /** This arm's count has begun: past its last beat the row stays spent until the take shows. */
  const counted = createMemo((was: boolean) => displayState() === 'ARMED' && (was || wellCount() > 0), false);
  const waiting = () => displayState() === 'ARMED' && looper.masterLengthFrames() > 0 && !looper.trackCounted(props.index);
  // The layer tag, off the feed: the overdub being played in, the ones in the loop, or the one UNDO holds out (its
  // own number: over one kept layer it is the second).
  const layer = createMemo(() => {
    const { layers, layerOut } = track();
    if (layerOut) return { kind: 'out', n: layers + 1, title: 'Layer taken out: REDO brings it back' };
    if (state() === 'OVERDUBBING') return { kind: 'adding', n: layers, title: 'Adding a layer' };
    return { kind: 'in', n: layers, title: 'Layers added to this loop' };
  });
  const remaining = {
    el: undefined as HTMLDivElement | undefined,
    bar: 0,
    mode: '',
    penEl: undefined as HTMLDivElement | undefined,
    pen: '' as '' | 'heard' | 'rec' | 'dub',
  };
  // The pen: the live input on the lane it lands on. Open while it is only heard, filled while it is taken.
  createEffect(() => {
    const d = displayState();
    remaining.pen = silence() ? '' : d === 'RECORDING' ? 'rec' : d === 'OVERDUBBING' ? 'dub' : source() && !cue() ? 'heard' : '';
  });
  createEffect(() => {
    remaining.bar = framesPerBar(clock.bpm(), sampleRate(), clock.meter().beats);
    remaining.mode = cue() || stopping() ? '' : waiting() ? 'wait' : displayState() === 'RECORDING' ? 'take' : '';
  });
  let canvasEl: HTMLCanvasElement | undefined;
  onMount(() => {
    if (canvasEl) registerLane(props.index, canvasEl, remaining);
  });
  onCleanup(() => {
    if (canvasEl) unregisterLane(canvasEl);
  });
  // A FADE reaches the wave plain (invariant 6): the frame its stop lands on while the lane fades.
  createEffect(() => setLaneFade(props.index, fading() ? track().stopAt : null));

  // A lane a key or a footswitch selects comes into view: at small windows the stack scrolls, and a
  // selected lane below its fold hid its refusal cue too. Not on this lane's own pointer press: it is on
  // screen already, and a scroll between pointerdown and pointerup would move the pressed button out
  // from under the pointer and lose the click; for the same reason the press stops a reveal still
  // running. A press on the lane already selected changes nothing, so its `pressed` waits for the next
  // change, which moves the selection away and clears it here.
  let laneEl: HTMLDivElement | undefined;
  let pressed = false;
  createEffect((was: boolean) => {
    const selected = looper.selectedTrack() === props.index;
    if (selected && !was && !pressed && laneEl) revealLane(laneEl);
    pressed = false;
    return selected;
  }, looper.selectedTrack() === props.index);

  return (
    <div
      ref={laneEl}
      class="lp-lane"
      classList={{
        'is-selected': looper.selectedTrack() === props.index,
        'is-stopping': stopping(),
        'is-fading': fading(),
        'is-cued': cue() !== '',
      }}
      data-state={DATA_STATE[displayState()]}
      data-muted={muted() ? 'true' : undefined}
      role="group"
      aria-label={`Track ${props.index + 1}`}
      aria-current={looper.selectedTrack() === props.index ? 'true' : undefined}
      onPointerDown={(e) => {
        haltScroll(laneEl?.parentElement);
        // Editing the queue must leave REC/DUB on its current lane. RECORDING includes the count-in.
        // Leave pressed false so an automatic handoff can still reveal the queued lane.
        if (e.target instanceof Element && e.target.closest('.lp-pb--chain') && anyTrackIn('RECORDING', 'OVERDUBBING')) return;
        pressed = true;
        // A selection is a looper press to the engine and disarms CLEAR, so CLR's confirming press sends
        // none (it would only arm the lane again); other presses here select the lane.
        const confirming = clearArmed() && e.target instanceof Node && clrEl?.contains(e.target) === true;
        if (!confirming) looper.selectTrack(props.index);
      }}
    >
      {/* the head: the number and its layer tag over the state word · the big key · STOP over CLR */}
      <div class="lp-lane__left">
        <div class="lp-lane__idbox">
          <span class="lp-lane__idline">
            <span class="lp-lane__num">{String(props.index + 1)}</span>
            {/* the layers on this loop: amber and open while one is being played in, filled once kept, struck out
                while UNDO holds it out */}
            <Show when={layer().n > 0}>
              <span class="lp-lane__layer" data-layer={layer().kind} title={layer().title}>
                +{layer().n}
              </span>
            </Show>
          </span>
          <Show when={source()}>
            <span class="lp-lane__src lf-visually-hidden">Hears slot {source()}</span>
          </Show>
          <span class="lp-lane__state" classList={{ 'lf-visually-hidden': isEmpty() }}>{stateWord()}</span>
        </div>

        <button
          class="k-key lp-core"
          disabled={!recGate().ok}
          onKeyDown={noEnterRepeat}
          onClick={(e) => {
            // A pointer press selected the lane on pointerdown; a keyboard one (detail 0) selects here,
            // so the selected track's keys then act on the lane this take started on.
            if (e.detail === 0) looper.selectTrack(props.index);
            void looper.recDub(props.index);
          }}
          aria-label={`Track ${props.index + 1} ${recDubAria()}`}
          title={why(recGate()) ?? nextTitle()}
        >
          {coreGlyph()}
          <Show when={nextWord()}>
            <span class="lp-core__word" aria-hidden="true">{nextWord()}</span>
          </Show>
        </button>

        <div class="lp-lane__pair">
          <Show
            when={chainKey()}
            fallback={
              <button
                class="k-key lp-pb lp-pb--play"
                disabled={!playGate().ok}
                onKeyDown={noEnterRepeat}
                onClick={() => looper.playStop(props.index)}
                aria-label={`Track ${props.index + 1} ${playStopAction()}`}
                title={
                  fading()
                    ? 'Fading out. Press to stop now.'
                    : stopping()
                      ? 'Stopping at loop end. Press again to stop now.'
                      : isEmpty() && chained()
                        ? 'In the take chain, which records only with FIXED on'
                        : why(playGate())
                }
              >
                <i class="lp-glyph" classList={{ 'lp-glyph--play': playStopGlyph() === '▶' && !stopping() }} aria-hidden="true" />
                {stopping() ? 'NOW' : playStopGlyph() === '▶' ? 'PLAY' : 'STOP'}
              </button>
            }
          >
            <button
              class="k-key k-key--latch lp-pb lp-pb--chain"
              aria-pressed={chained()}
              onKeyDown={noEnterRepeat}
              onClick={() => looper.setChain(props.index, !chained())}
              aria-label={`Track ${props.index + 1} take chain`}
              title={chainTitle()}
            >
              CHAIN
            </button>
          </Show>
          <button
            ref={clrEl}
            class="k-key k-key--clr lp-pb lp-pb--clr"
            classList={{ 'k-key--armed': clearArmed(), 'is-armed': clearArmed() }}
            disabled={isEmpty()}
            onClick={() => runAction('clear', props.index)}
            onKeyDown={noEnterRepeat}
            aria-label={
              clearArmed()
                ? `Track ${props.index + 1} clear, press again to confirm`
                : `Track ${props.index + 1} clear`
            }
          >
            {clearArmed() ? 'CLR?' : 'CLR'}
          </button>
        </div>
      </div>

      {/* the glass: this lane's strip of the one recessed pane (waveform + playhead drawn by waveform.ts) */}
      <div class="lp-lane__well">
        <canvas ref={canvasEl} />
        <Show when={!isEmpty() && state() !== 'RECORDING' && trackTags(props.index).length > 0}>
          <div class="lp-lane__sounds">
            <For each={trackTags(props.index)}>
              {(tag) => (
                <button type="button" class="lp-lane__sound" disabled={soundBusy()}
                  title={`${tag.edited ? 'Edited for this take. Recall the saved version of' : 'Recall'} ${tag.name} in slot ${tag.slot === 0 ? 'A' : 'B'}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    void recallSound(tag.slot, tag.id);
                  }}>{tag.name}{tag.edited ? ' *' : ''}</button>
              )}
            </For>
          </div>
        </Show>
        <div ref={remaining.penEl} class="lp-pen" aria-hidden="true" hidden>
          <i />
        </div>
        <div ref={remaining.el} class="lp-lane__remaining" aria-hidden="true" hidden><b /><span /></div>
        {/* the count-in, drawn before the press that starts it and lit beat by beat while it runs: the take begins
            at the record symbol */}
        <Show when={countRow() > 0 && !silence()}>
          <div class="lp-lane__ahead" classList={{ 'is-counting': !isEmpty() }} aria-hidden="true">
            <Show when={startLine()}>
              <kbd class="lp-lane__key">SPACE</kbd>
            </Show>
            <For each={Array.from({ length: countRow() }, (_, k) => countRow() - k)}>
              {(n) => <span classList={{ 'is-now': wellCount() === n, 'is-past': counted() && wellCount() < n }}>{n}</span>}
            </For>
            <i />
          </div>
        </Show>
        <Show when={wellMsg() && !(countRow() > 0 && !silence())}>
          <div class="lp-lane__wellmsg" classList={{ 'is-waiting': waiting() && !cue() && !silence(), 'is-cue': cue() !== '', 'is-next': cue() === '' && (chain() === 'NEXT' || silence() !== '') }}>
            <Show when={wellCount() > 0}>
              <span class="lp-lane__count" aria-hidden="true">
                {wellCount()}
              </span>
            </Show>
            <span class="lp-lane__cue">{wellMsg()}</span>
          </div>
        </Show>
        <Show when={startLine() && next() === 'LISTEN'}>
          <div class="lp-lane__wellmsg lp-lane__start">
            <span class="lp-lane__start-line">
              Press <kbd class="lp-lane__key">SPACE</kbd> or your pedal ·{' '}
              AUTO REC starts when you play
            </span>
          </div>
        </Show>
      </div>

      {/* the mix: FX and MUTE (latched) | REV, UNDO, EDIT (momentary), each at one x on every lane (a key
          that does not apply is disabled, never absent); under them the fader, the value window and the
          pan. Folded (`narrow`, shared.ts), REV and UNDO live in EDIT's menu. */}
      <div class="lp-lane__right">
        <div class="lp-lane__mods">
          <button
            ref={props.fxRef}
            class="k-key k-key--latch lp-pb lp-pb--fx"
            classList={{ 'is-open': fxSelected(), 'has-fx': fxEngaged() }}
            disabled={isEmpty()}
            onKeyDown={noEnterRepeat}
            onClick={() => props.onToggleFx(props.index)}
            aria-label={`Track ${props.index + 1} FX`}
            aria-pressed={fxSelected()}
            title={isEmpty() ? undefined : fxEngaged() ? "This track's effects: one or more is on" : "This track's effects"}
          >
            {/* the LED: any of the lane's effects engaged; the lit legend: its drawer open */}
            <i class="k-led" classList={{ 'is-on': fxEngaged() }} />
            FX
          </button>
          <button
            class="k-key k-key--latch lp-pb lp-pb--mute"
            disabled={isEmpty()}
            onKeyDown={noEnterRepeat}
            onClick={() => looper.toggleMute(props.index)}
            aria-label={`Track ${props.index + 1} mute`}
            aria-pressed={looper.trackMuted(props.index)}
          >
            MUTE
          </button>

          {/* Per-track reverse: toggles forward/reversed; the swap lands on the next loop boundary
              (click-free, like undo). */}
          <button
            class="k-key k-key--mo lp-pb lp-pb--rev"
            disabled={!rev().ok}
            classList={{ 'is-on': reversed() }}
            onKeyDown={noEnterRepeat}
            onClick={() => looper.reverse(props.index)}
            aria-label={`Track ${props.index + 1} reverse`}
            aria-pressed={reversed()}
            title={why(rev()) ?? 'Reverse / forward (toggle)'}
          >
            REV
          </button>

          {/* One-level undo of the last overdub or trim; the key then reads REDO, and a press redoes it. */}
          <button
            class="k-key k-key--mo lp-pb lp-pb--undo"
            classList={{ 'is-holding': undo().ok && track().canRedo }}
            disabled={!undo().ok}
            onKeyDown={noEnterRepeat}
            onClick={() => looper.undoLastOverdub(props.index)}
            aria-label={undoText(props.index).label(props.index + 1)}
            title={why(undo()) ?? undoText(props.index).title}
          >
            {undoText(props.index).word}
          </button>

          {/* COPY, WIDE and TRIM (and, folded, REV and UNDO) behind one key (`Edit.tsx`). */}
          <Edit index={props.index} returnFocus={props.returnFocus} />
        </div>

        {/* the mix line: the fader, ONE value window (the level and the pan), the pan knob */}
        <div class="lp-lane__mix">
          <Fader index={props.index} disabled={isEmpty()} />
          <span class="k-win lp-lane__win" classList={{ 'is-off': isEmpty() }}>
            <span class="lp-vdb">
              <DbText text={volumeDb(looper.mixShown(props.index, 'volume'))} />
            </span>
            <span class="lp-pan__val">{panText(looper.mixShown(props.index, 'pan'))}</span>
          </span>
          <Pan index={props.index} disabled={isEmpty()} />
        </div>
      </div>
    </div>
  );
}

/** `returnFocus` is the transport keys' (app.tsx), for a keyboard close of a lane's popover or FX drawer. */
export function Looper(props: { returnFocus?: (el: HTMLElement | undefined) => void }) {
  const master = () => looper.masterLengthFrames();
  const hasMaster = () => master() > 0;
  // The lanes' bar grid counts the meter's beats; the draw loop reads them plain (invariant 6).
  createEffect(() => setGridBeats(clock.meter().beats));

  // Master length as a musician-readable "N bar · S.S s" — used only by the SR live announcement now
  // (the visible loop readout lives in the command bar's ring-dial).
  const masterLabel = () => {
    const m = master();
    if (m <= 0) return '—';
    const bars = masterBars(m, clock.bpm(), sampleRate(), clock.meter().beats);
    const secs = m / sampleRate();
    return `${bars} bar${bars > 1 ? 's' : ''} · ${secs.toFixed(1)} s`;
  };

  // One FX drawer for the whole looper: the index of the selected track (its drawer docks under that
  // lane), or null.
  const [fxTrack, setFxTrack] = createSignal<number | null>(null);
  const toggleFx = (i: number) => setFxTrack((cur) => (cur === i ? null : i));
  // Each lane's FX key: the drawer's ✕ pressed by key (a click with detail 0, as
  // `src/app/transport-keys.ts` reads it) unmounts the focused button, so focus goes back to the key
  // that opened it, on the app's behalf so Space there still arms REC. A pointer close leaves focus
  // where the transport keys' blur put it.
  const fxPills: (HTMLButtonElement | undefined)[] = [];
  const closeFx = (i: number, e: MouseEvent) => {
    setFxTrack(null);
    if (e.detail === 0) props.returnFocus?.(fxPills[i]);
  };

  // If the track whose FX drawer is open gets cleared back to EMPTY, close the drawer.
  createEffect(() => {
    const i = fxTrack();
    if (i !== null && looper.track(i)().state === 'EMPTY') setFxTrack(null);
  });

  // Screen-reader status line: operational transitions are otherwise silent to AT. A polite live region
  // announces record/arm/overdub starts + the master-loop resolution, diffed so it fires on transitions.
  let prevSnap = Array.from({ length: looper.trackCount }, () => ({
    state: 'EMPTY' as TrackState,
    armed: false,
    autoArmed: false,
    stopAt: null as number | null,
    fading: false,
    silence: '',
  }));
  let prevHasMaster = false;
  let prevSelected = looper.selectedTrack();
  createEffect(() => {
    const cur = Array.from({ length: looper.trackCount }, (_, i) => {
      const t = looper.track(i)();
      return { state: t.state, armed: t.armed, autoArmed: t.autoArmed, stopAt: t.stopAt, fading: t.fading === true, silence: takeSilence(i) };
    });
    const masterNow = hasMaster();
    let msg = '';
    // Selection first (1–5 keys are otherwise silent to AT: "Space now targets track 3" needs saying);
    // a state transition in the same tick overrides it below.
    const selected = looper.selectedTrack();
    if (selected !== prevSelected) msg = `Track ${selected + 1} selected`;
    prevSelected = selected;
    for (let i = 0; i < looper.trackCount; i++) {
      const p = prevSnap[i];
      const c = cur[i];
      const wasArmed = p.state === 'RECORDING' && p.armed;
      const isArmed = c.state === 'RECORDING' && c.armed;
      const wasListening = p.state === 'RECORDING' && p.autoArmed;
      const isListening = c.state === 'RECORDING' && c.autoArmed;
      const wasLiveRec = p.state === 'RECORDING' && !p.armed && !p.autoArmed;
      const isLiveRec = c.state === 'RECORDING' && !c.armed && !c.autoArmed;
      if (c.fading && !p.fading) msg = `Track ${i + 1} fading out. Press stop to stop now.`;
      else if (c.stopAt !== null && p.stopAt === null) msg = `Track ${i + 1} stopping at loop end. Press stop again to stop now.`;
      else if (c.state === 'STOPPED' && p.stopAt !== null) msg = `Track ${i + 1} stopped`;
      else if (isListening && !wasListening) msg = `Track ${i + 1} listening for input`;
      else if (isArmed && !wasArmed) msg = `Track ${i + 1} armed, waiting for the downbeat`;
      else if (isLiveRec && !wasLiveRec) msg = `Recording track ${i + 1}`;
      else if (c.state === 'OVERDUBBING' && p.state !== 'OVERDUBBING') msg = `Overdubbing track ${i + 1}`;
      else if (c.state === 'PLAYING' && p.state === 'RECORDING') msg = `Track ${i + 1} take recorded`;
      else if (c.state === 'PLAYING' && p.state === 'OVERDUBBING') msg = `Track ${i + 1} overdub committed`;
      // Said once, as it appears, and over the arm or the start it comes with.
      if (c.silence && c.silence !== p.silence) msg = `Track ${i + 1}: ${c.silence}`;
    }
    if (masterNow && !prevHasMaster) msg = `Loop length set: ${masterLabel()}`;
    prevSnap = cur;
    prevHasMaster = masterNow;
    if (msg) announceLooper(msg);
  });

  return (
    <div class="lp">
      {/* Visually-hidden status line for screen readers — looper transitions are otherwise silent. */}
      <div class="lp__sr-status" role="status" aria-live="polite">
        {liveMsg()}
      </div>

      {/* The five lanes. Each item renders its lane plus — when its FX is selected — an FX drawer
          docked directly under it (the lane's own drawer): one row of title, the FX and the close key.
          The drawer is a SIBLING of the lane, so opening it never remounts the lane's waveform canvas. */}
      <div class="lp__lanes">
        <For each={Array.from({ length: looper.trackCount }, (_, i) => i)}>
          {(i) => (
            <>
              <TrackLane
                index={i}
                fxTrack={fxTrack()}
                onToggleFx={toggleFx}
                fxRef={(el) => (fxPills[i] = el)}
                returnFocus={props.returnFocus}
              />
              <Show when={fxTrack() === i}>
                <div class="lp-drawer" role="group" aria-label={`FX, Track ${i + 1}`}>
                  <span class="lp-drawer__title">FX · Track {i + 1}</span>
                  <FxPanel index={i} />
                  <button
                    class="k-key k-key--mo lp-drawer__close"
                    onClick={(e) => closeFx(i, e)}
                    aria-label="Close FX panel"
                    title="Close FX panel"
                  >
                    ✕
                  </button>
                </div>
              </Show>
            </>
          )}
        </For>
      </div>
    </div>
  );
}
