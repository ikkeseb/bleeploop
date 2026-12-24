import { activeIsDrum } from '../ui/state/instrument';
import { DRUM_KIT } from '../ui/state/drum-kit';
import * as layoutStore from '../ui/layout/layout-store';
import { stageOpen } from '../ui/stage/stage-store';
import { looper } from '../ui/state/audio';
import { cycleWaveLook } from '../ui/looper/wave-looks';
import { dismissToast, notifyNote, toasts } from '../notify';
import { runAction, selectTrack, type ActionId } from './actions';

/** The key that steps the wave's look (`wave-looks.ts`): not a looper action, so no pedal and no MIDI
 * learn; free of the note keys, the drum pads and the table below. */
const WAVE_LOOK_KEY = 'i';
const WAVE_TOAST = 'Wave: ';
/** How long the wave's toast stays (ms): a glance, not the store's 8 s linger, which suits a failure. */
const WAVE_TOAST_MS = 1500;

/** Take down every wave toast (the store keeps no per-toast duration, so this one keeps its own). */
function dismissWaveToasts(): void {
  for (const t of toasts()) if (t.message.startsWith(WAVE_TOAST)) dismissToast(t.id);
}

export interface TransportKeysOptions {
  /** Escape was pressed — the app closes the tuner, else cancels a pending MIDI learn, else closes
   * whichever popover is open. Never a play key. */
  onEscape: () => void;
}

export interface TransportKeys {
  dispose: () => void;
  /**
   * Was the last user input a POINTER? A pointer-driven popover close (trigger click or click-away)
   * must not leave the trigger focused (a focused button reads as "operated" to nothing, and a pointer
   * user expects focus to stay where they clicked). Keyboard closes KEEP the return, through
   * `returnFocus` so the transport still owns Space/Enter there. Read by app.tsx's popover focus effects.
   */
  lastInputWasPointer: () => boolean;
  /**
   * Focus `el` on the APP's behalf (the popover trigger after a keyboard close). The transport keys
   * do not yield to it: the user did not reach it to operate it, so Space after Escape arms REC
   * instead of re-opening the popover. Any later focus move (Tab, click) ends the exemption.
   */
  returnFocus: (el: HTMLElement | undefined) => void;
}

/**
 * Transport key → named action (`actions.ts`), on the selected track. The arrows and PageUp/PageDown
 * are what page-turner footswitches send; Backspace/Delete are a keyboard's take-back keys (CLEAR
 * wants a second press, see actions.ts); B opens and closes the stage view, and V steps its look while
 * it is open; N opens and closes the tuner; I steps the wave's look (not an action: `WAVE_LOOK_KEY`).
 * None is a note-play key, Esc or a digit; V alone is also a drum pad (Hi Tom, DRUM_KIT), so outside
 * the stage view it is left to the pads (see the handler). A letter matches either case. Help's Looper
 * keys section lists this table.
 */
export const KEY_ACTIONS: Readonly<Record<string, ActionId>> = {
  ' ': 'recDub',
  Enter: 'playStop',
  Backspace: 'undo',
  Delete: 'clear',
  ArrowDown: 'nextTrack',
  ArrowRight: 'nextTrack',
  PageDown: 'nextTrack',
  ArrowUp: 'prevTrack',
  ArrowLeft: 'prevTrack',
  PageUp: 'prevTrack',
  b: 'stageView',
  v: 'stageNextView',
  n: 'tunerToggle',
};

/**
 * Keyboard looper transport: an always-on WINDOW handler so transport survives with the keyboard pane
 * hidden (the footswitch/numpad-as-looper-pedal case). Disjoint from the note-play keys (a–l, w–p,
 * z/x) and from drum pads (see the drumActive gate) — the note path is untouched. Also owns the
 * capture-phase click handler that blurs pointer-activated controls (and the key handler that
 * releases a pointer-focused select) so the transport keys never get hijacked by a focused control.
 */
export function installTransportKeys(opts: TransportKeysOptions): TransportKeys {
  let lastInputWasPointer = false;
  let waveToastTimer: ReturnType<typeof setTimeout> | undefined;
  // The element the app itself last focused via returnFocus(); cleared by any other focus move.
  let appFocused: Element | null = null;

  const onKeyDown = (e: KeyboardEvent) => {
    lastInputWasPointer = false;
    // One physical Escape, one dismissal: a held key's repeats would close what lay under the thing it
    // closed (the tuner's off lands mid-hold, then a repeat cancels learn or closes the stage view).
    if (e.key === 'Escape') {
      if (!e.repeat) opts.onEscape();
      return;
    }

    if (e.repeat || e.metaKey || e.ctrlKey || e.altKey) return;

    // Yield rule — the transport gives the key up only to a control the USER is operating:
    // - editable fields (input/select/textarea/contenteditable) always keep their keys (a select the
    //   pointer focused is no longer focused here: the capture handler below released it);
    // - buttons and tabindex>=0 widgets (SplitStack divider = role=separator, which binds
    //   Enter/Arrows/Home) keep them, unless the app put focus there itself (returnFocus: the
    //   popover trigger after Escape), so Space after Escape arms REC instead of re-opening;
    // - tabindex=-1 elements (the Help/Settings popovers, focused on open for screen readers) are
    //   focus targets, not controls, so the play path stays live behind an open popover. Help's tab
    //   panels are tabindex=0: one reached by Tab keeps the keys to scroll, a clicked one is blurred.
    // The arrows and PageUp/PageDown lose nothing to this: every widget that binds them (sliders, the
    // divider) keeps them above, a focused pedal face binds only Shift+arrow (its nudge), and a focused
    // popover never scrolled by key (its scroller is a child).
    const el = document.activeElement as HTMLElement | null;
    if (el && el !== document.body) {
      const tag = el.tagName;
      if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA' || el.isContentEditable) return;
      if (el !== appFocused && (tag === 'BUTTON' || (el.hasAttribute('tabindex') && el.tabIndex >= 0))) {
        return;
      }
    }

    // The transport keys run their named action (KEY_ACTIONS). preventDefault stops Space, the arrows
    // and PageUp/PageDown from scrolling. A refused action says why on the selected lane (actions.ts).
    // V steps the stage view's look only inside that view: outside it the key belongs to the drum pads
    // (the digits' `padsLive` rule below is the same idea), so it is neither run nor default-prevented.
    const action = KEY_ACTIONS[e.code === 'Space' ? ' ' : e.key.length === 1 ? e.key.toLowerCase() : e.key];
    if (action && (action !== 'stageNextView' || stageOpen())) {
      e.preventDefault();
      runAction(action);
      return;
    }

    // I steps the wave's look on the main screen, and says which in one note toast for WAVE_TOAST_MS
    // (the last one replaced and its time restarted, so a run of presses leaves one).
    if (e.key.toLowerCase() === WAVE_LOOK_KEY && !stageOpen()) {
      e.preventDefault();
      clearTimeout(waveToastTimer);
      dismissWaveToasts();
      notifyNote(WAVE_TOAST + cycleWaveLook());
      waveToastTimer = setTimeout(dismissWaveToasts, WAVE_TOAST_MS);
      return;
    }

    // Digits 1–5 select a track, through actions.ts so a digit is a looper press there too (it breaks a
    // pending CLEAR and takes the lane cue down, as an arrow does). Collision precedence: in drum mode the pad grid owns 1–4
    // (Crash/Ride/Cowbell/Tamb, DRUM_KIT) — note-play wins — so digit-select yields those; '5' is
    // never a pad key and always selects. In piano mode all of 1–5 select. (activeIsDrum() is the
    // shared predicate from ui/state/instrument.ts, the same one Keyboard.tsx's drumActive reads.) The
    // yield only applies while the keyboard pane is VISIBLE: the pad key handler lives in Keyboard.tsx
    // and unmounts with the pane, so with it hidden the digits would otherwise go entirely dead in
    // drum mode. The stage view and the tuner hide the keyboard too (it stays mounted underneath, its
    // key handler off while either is open), so there the digits always select.
    if (e.key >= '1' && e.key <= '5') {
      const idx = Number(e.key) - 1;
      const padsLive = layoutStore.keyboardVisible() && !stageOpen() && !looper.tunerOn();
      if (activeIsDrum() && padsLive && DRUM_KIT.some((pad) => pad.key === e.key)) return;
      e.preventDefault();
      selectTrack(idx);
    }
  };
  window.addEventListener('keydown', onKeyDown);

  // A pointer click leaves the clicked <button> focused, so the keydown yield above (correctly)
  // hands Space/Enter/digits back to it — hijacking transport until focus moves. Fix the CAUSE, not
  // the yield: after a POINTER activation only (e.detail > 0; keyboard-activated clicks report 0, so
  // Tab-focus is untouched and the yield keeps serving keyboard users), blur the activated control so
  // the window transport handler owns the keys again. Delegated at the window so it covers every
  // button (lanes, transport, tools) including ones mounted later. CAPTURE phase is load-bearing:
  // Solid delegates 'click' at document (below window in the bubble chain) and several buttons'
  // onClick call e.stopPropagation() (slot A/B, the slot's source controls) — a bubble-phase window
  // listener would never see those. Capture runs top-down before any bubble handler, and e.target is
  // still the deepest clicked node, so closest() resolves. Safe for the popover triggers: the panels
  // manage their own focus (focusPanel moves INTO the panel via microtask, which runs after this
  // synchronous blur; a keyboard close re-focuses the trigger), so none rely on a button staying
  // focused after a click.
  // input[type=range] is in the selector for the same reason: a dragged slider (looper/FX/master
  // volume, plugin params) keeps focus with no visible ring (:focus-visible is pointer-suppressed),
  // so transport keys die silently. A drag ending off the thumb still lands here — a range takes
  // implicit pointer capture, so mouseup retargets to it and the click fires on the slider. Sliders
  // reached by Tab are untouched — no click, so their arrow-key control survives. Help's tab panels
  // (role=tabpanel) are Tab stops a reader scrolls by key, and a click on their text focuses them the
  // same way, so the transport would go dead behind an open Help: they blur too. The capture phase
  // also makes this the one place that records whether the last input was a pointer, for the popover
  // focus return.
  const onClick = (e: MouseEvent) => {
    lastInputWasPointer = e.detail > 0;
    // Explicit type arg: the compound selector misses TS's tag-name overload, which would infer a
    // bare Element (no .blur()).
    if (e.detail > 0) {
      (e.target as HTMLElement | null)?.closest<HTMLElement>('button, input[type="range"], [role="tabpanel"]')?.blur();
    }
  };
  window.addEventListener('click', onClick, { capture: true });

  // A <select> the pointer focused (the slot's source and input, the FX drawer's divisions) keeps focus
  // the same way, and the yield above hands it every arrow, PageUp/PageDown and letter. It cannot be
  // blurred on its click, which would close the list it opens, and a pick is not the only way out: a
  // pick of the value it had and a list dismissed with Escape fire no `change`. So the key decides:
  // while its list is open the keys go to the list, not the page (measured in Chromium by
  // `verify/probes/transport-focus.mjs`; WebView2 is the same engine, unmeasured), and the first key
  // the page sees with that select still focused blurs it in the CAPTURE phase, before this file's
  // handler and the note keys (Keyboard.tsx) read the focus. Tab keeps its own move. A select reached
  // from the keyboard keeps its keys: only a pointerdown on it, or on the <label> that focuses it (the FX
  // drawer wraps its division select in one), marks it, and its blur clears the mark.
  let pointerSelect: HTMLSelectElement | null = null;
  const onPointerDown = (e: PointerEvent) => {
    const control = e.target instanceof Element ? (e.target.closest('label')?.control ?? e.target) : null;
    pointerSelect = control instanceof HTMLSelectElement ? control : null;
  };
  window.addEventListener('pointerdown', onPointerDown, { capture: true });
  const onKeyDownCapture = (e: KeyboardEvent) => {
    if (e.key !== 'Tab' && pointerSelect && document.activeElement === pointerSelect) pointerSelect.blur();
  };
  window.addEventListener('keydown', onKeyDownCapture, { capture: true });
  const onFocusOut = (e: FocusEvent) => {
    if (e.target === pointerSelect) pointerSelect = null;
  };
  window.addEventListener('focusout', onFocusOut, { capture: true });

  const onFocusIn = (e: FocusEvent) => {
    if (e.target !== appFocused) appFocused = null;
  };
  window.addEventListener('focusin', onFocusIn, { capture: true });

  return {
    dispose: () => {
      clearTimeout(waveToastTimer);
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('click', onClick, { capture: true });
      window.removeEventListener('pointerdown', onPointerDown, { capture: true });
      window.removeEventListener('keydown', onKeyDownCapture, { capture: true });
      window.removeEventListener('focusout', onFocusOut, { capture: true });
      window.removeEventListener('focusin', onFocusIn, { capture: true });
    },
    lastInputWasPointer: () => lastInputWasPointer,
    returnFocus: (el) => {
      if (!el) return;
      appFocused = el; // before focus(): focusin fires synchronously and must see it
      el.focus();
    },
  };
}
