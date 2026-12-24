import { For, createEffect, createSignal, on, onCleanup } from 'solid-js';
import type { UnitState } from '../../platform';
import { clock } from '../state/audio';
import { setUnitParam } from '../state/chain';
import { sideways } from '../transport/value-drag';
import { Print, UnitFace, paramOf, type FaceProps, type KnobDef } from './UnitFace';
import { echoGeometry, echoGlass, type EchoView } from './echo-loop';
import { ECHO_FEEDBACK_MAX, ECHO_STEPS, stepOfIndex, stepSeconds, type EchoTempo } from './echo-time';
import './echo-face.css';

/**
 * The ECHO stereo tempo delay pedal on the CNC
 * stompbox frame (`UnitFace.tsx`). Live ice-blue OLED tape display on top, machined `FEEDBACK` (hero)
 * and `LEVEL` stompbox knobs in the middle, and a milled 4-key illuminated hardware division bank
 * (`1/16`, `1/8`, `1/8.`, `1/4`) below them above the stomp zone.
 */

const KNOBS: readonly KnobDef[] = [
  { param: 'echoFeedback', label: 'FEEDBACK', name: 'feedback', def: 0.4, max: ECHO_FEEDBACK_MAX, hero: true, wide: { x: 118, y: 270, size: 84 }, narrow: { x: 112, y: 185, size: 46 } },
  { param: 'echoLevel', label: 'LEVEL', name: 'level', def: 0.5, wide: { x: 316, y: 270, size: 74 }, narrow: { x: 322, y: 185, size: 42 } },
];
const DEF = { time: 1, feedback: 0.4, level: 0.5 };
const GLASS = { w: 398, wide: 168, narrow: 110 };

const ms = (s: number): number => Math.round(s * 1000);

export function EchoFace(props: FaceProps) {
  const tempo = (): EchoTempo => {
    const m = clock.meter();
    return { bpm: clock.bpm(), beats: m.beats, num: m.num, den: m.den };
  };
  const step = () => stepOfIndex(paramOf(props.unit(), 'echoTime', DEF.time));
  const view = (): EchoView => ({
    step: step(),
    feedback: paramOf(props.unit(), 'echoFeedback', DEF.feedback),
    level: paramOf(props.unit(), 'echoLevel', DEF.level),
    tempo: tempo(),
  });
  return (
    <UnitFace
      {...props}
      kind="echo"
      name="ECHO"
      spec="STEREO TEMPO DELAY"
      glass={GLASS}
      loop={echoGlass}
      view={view()}
      knobs={KNOBS}
      deck={(narrow) => <TimeBank unit={props.unit} narrow={narrow()} step={step()} tempo={tempo()} />}
    >
      {(H) => {
        const G = () => echoGeometry(GLASS.w, H());
        const barsX = (bars: number) => G().X1 - (bars / 2) * (G().X1 - G().X0);
        return (
          <>
            <Print class="uface__title" x={G().X0} y={G().spanTop}>
              {Math.round(tempo().bpm)} BPM · {ECHO_STEPS[step()].label}
            </Print>
            <Print class="uface__read" x={G().X1} y={G().spanTop} title="the time between repeats">
              {ms(stepSeconds(tempo(), step()))}
              <span class="uface__u">ms</span>
            </Print>
            <Print class="uface__ago uface__now" x={G().X1} y={G().print}>
              NOW
            </Print>
            <For each={[1, 2]}>
              {(bars) => (
                <Print class={bars === 2 ? 'uface__ago uface__ago--left' : 'uface__ago'} x={barsX(bars)} y={G().print}>
                  −{bars}
                  <span class="uface__u">{bars === 1 ? 'bar' : 'bars'}</span>
                </Print>
              )}
            </For>
            <Print class="uface__ch" x={G().X0 - 16} y={G().lTop}>L</Print>
            <Print class="uface__ch" x={G().X0 - 16} y={G().rTop}>R</Print>
            <Print class="uface__out" x={G().MX} y={G().outTop}>OUT</Print>
            <Print class="uface__ch" x={G().MX + 4} y={G().print}>L</Print>
            <Print class="uface__ch" x={G().MX + 16} y={G().print}>R</Print>
          </>
        );
      }}
    </UnitFace>
  );
}

const STEP_PX = 36;
const WHEEL_STEP = 50;
const PENDING_MS = 500;
const PENDING_MAX = 8;

/** Milled 4-key illuminated hardware division bank (`1/16`, `1/8`, `1/8.`, `1/4`). Keeps full slider
 * accessibility (keyboard arrows, Home/End, wheel, vertical drag) plus direct click on any division key. */
function TimeBank(props: { unit: () => UnitState; narrow: boolean; step: number; tempo: EchoTempo }) {
  const [held, setHeld] = createSignal<number | null>(null);
  const pos = () => held() ?? props.step;
  const enabled = () => props.unit().state === 'seated';
  let pending: { q: number; at: number }[] = [];
  let lastSeen = props.step;
  createEffect(
    on(
      () => props.step,
      (s) => {
        if (s === lastSeen) return;
        lastSeen = s;
        const i = pending.findIndex((p) => p.q === s);
        if (i >= 0) pending.splice(0, i + 1);
      },
      { defer: true },
    ),
  );
  const committed = (): number => {
    if (drag?.last != null) return drag.last;
    const now = performance.now();
    pending = pending.filter((p) => now - p.at < PENDING_MS);
    return pending.length > 0 ? pending[pending.length - 1].q : props.step;
  };
  const send = (p: number, force = false): number => {
    const q = Math.min(ECHO_STEPS.length - 1, Math.max(0, Math.round(p)));
    if (force || q !== committed()) {
      setUnitParam(props.unit().id, 'echoTime', ECHO_STEPS[q].index);
      pending.push({ q, at: performance.now() });
      if (pending.length > PENDING_MAX) pending.shift();
      if (drag) drag.last = q;
    }
    return q;
  };
  const length = (p: number) => ms(stepSeconds(props.tempo, p));
  let lastDownOnKey = false;
  let drag: { id: number; y: number; from: number; last: number | null; moved: boolean } | null = null;
  const letGo = () => {
    drag = null;
    setHeld(null);
  };
  createEffect(() => {
    if (!enabled()) letGo();
  });
  onCleanup(letGo);
  const onDown = (e: PointerEvent) => {
    // The press focuses the frame, as a knob's does (`UnitFace.tsx` `FaceKnob`).
    e.preventDefault();
    const el = e.currentTarget as HTMLElement;
    el.closest<HTMLElement>('.uface')?.focus({ preventScroll: true });
    if (drag || !enabled() || e.button !== 0) return;
    // Direct press on a division key selects it immediately, and vertical motion scrubs divisions like a
    // rotary step control.
    const keyEl = (e.target as HTMLElement).closest<HTMLElement>('.echo__st');
    lastDownOnKey = keyEl != null;
    el.setPointerCapture(e.pointerId);
    if (keyEl) {
      const idx = Number(keyEl.dataset.step);
      const start = Number.isInteger(idx) ? send(idx, true) : committed();
      drag = { id: e.pointerId, y: e.clientY, from: start, last: Number.isInteger(idx) ? start : null, moved: false };
      return;
    }
    drag = { id: e.pointerId, y: e.clientY, from: committed(), last: null, moved: false };
    setHeld(drag.from);
  };
  const onMove = (e: PointerEvent) => {
    if (!drag || drag.id !== e.pointerId || !enabled()) return;
    if (!drag.moved && Math.abs(drag.y - e.clientY) < 4) return;
    drag.moved = true;
    const p = Math.min(ECHO_STEPS.length - 1, Math.max(0, drag.from + Math.round((drag.y - e.clientY) / STEP_PX)));
    if (p !== held()) setHeld(send(p));
  };
  const onUp = (e: PointerEvent) => {
    if (drag?.id === e.pointerId) letGo();
  };
  const onKey = (e: KeyboardEvent) => {
    if (!enabled()) return;
    const by = { ArrowUp: 1, ArrowRight: 1, PageUp: 1, ArrowDown: -1, ArrowLeft: -1, PageDown: -1 }[e.key];
    if (by !== undefined) send(committed() + by);
    else if (e.key === 'Home') send(0);
    else if (e.key === 'End') send(ECHO_STEPS.length - 1);
    else return;
    e.preventDefault();
    e.stopPropagation();
  };
  let wheelAcc = 0;
  const wheel = (e: WheelEvent) => {
    if (!enabled() || sideways(e)) return;
    e.preventDefault();
    const dy =
      e.deltaMode === WheelEvent.DOM_DELTA_LINE
        ? e.deltaY * WHEEL_STEP
        : e.deltaMode === WheelEvent.DOM_DELTA_PAGE
          ? e.deltaY * WHEEL_STEP * ECHO_STEPS.length
          : e.deltaY;
    wheelAcc += dy;
    const n = Math.trunc(wheelAcc / WHEEL_STEP);
    if (n === 0) return;
    wheelAcc -= n * WHEEL_STEP;
    send(committed() - n);
  };
  return (
    <div class="echo__time">
      <div
        class="echo__well"
        role="slider"
        tabindex={0}
        aria-label="ECHO time"
        aria-valuemin={0}
        aria-valuemax={ECHO_STEPS.length - 1}
        aria-valuenow={pos()}
        aria-valuetext={`${ECHO_STEPS[pos()].label}, ${length(pos())} ms`}
        aria-disabled={!enabled()}
        data-param="echoTime"
        data-control
        onPointerDown={onDown}
        onPointerMove={onMove}
        onPointerUp={onUp}
        onPointerCancel={onUp}
        on:lostpointercapture={onUp}
        onKeyDown={onKey}
        onDblClick={(e) => {
          if (!enabled() || lastDownOnKey || (e.target as HTMLElement).closest('.echo__st')) return;
          send(stepOfIndex(DEF.time), true);
        }}
        ref={(el) => {
          el.addEventListener('wheel', wheel, { passive: false });
          onCleanup(() => el.removeEventListener('wheel', wheel));
        }}
      >
        <div class="echo__bank" aria-hidden="true">
          <For each={ECHO_STEPS}>
            {(s, i) => (
              <span
                class="echo__st"
                classList={{ 'is-on': pos() === i(), 'is-off': !enabled() }}
                data-step={i()}
                data-control
              >
                <i class="echo__led" />
                {s.label}
              </span>
            )}
          </For>
        </div>
      </div>
      <div class="echo__caption" aria-hidden="true">
        <span class="echo__t-lgd">TIME</span>
        <span class="uface__val echo__t-val" classList={{ 'is-adjusting': held() !== null }}>
          {ECHO_STEPS[pos()].label}
          <span class="uface__u">{length(pos())} ms</span>
        </span>
      </div>
    </div>
  );
}
