import { For, createEffect, onCleanup, onMount } from 'solid-js';
import type { UnitState } from '../../platform';
import { noteOf } from '../tuner/pitch';
import { FaceKnob, UnitFace, paramOf, type KnobDef, type KnobFormat } from './UnitFace';
import { RING_FREQ_MAX, RING_FREQ_MIN, freqFrac, registerRingGlass, ringGeometry, type RingView } from './ring-loop';
import './ring-face.css';

/**
 * The RING MOD carrier modulator pedal (`docs/redesign/pedal-row.html`) on the CNC stompbox frame
 * (`UnitFace.tsx`). Live glowing-amber sine carrier & log frequency ruler on top, machined `FREQ`
 * (hero, log 20–1500 Hz with nearest note) and `LEVEL` stompbox knobs below.
 */

const DEF = { freq: 440, level: 0.5 };
const GLASS = { w: 362, wide: 168, narrow: 126 };
const SCALE_TICKS: readonly { hz: number; value: string; unit?: string; align?: 'left' | 'right' }[] = [
  { hz: 20, value: '20', unit: 'Hz', align: 'left' },
  { hz: 100, value: '100' },
  { hz: 440, value: '440' },
  { hz: 1500, value: '1.5', unit: 'kHz', align: 'right' },
];

function formatFreq(hz: number): KnobFormat {
  const n = noteOf(hz);
  const noteName = n ? `${n.name}${n.octave}` : '';
  const value = String(Math.round(hz));
  const unit = 'Hz';
  return {
    value,
    unit,
    note: noteName ? `· ${noteName}` : undefined,
    aria: noteName ? `${value} ${unit}, ${noteName}` : `${value} ${unit}`,
  };
}

const KNOBS: readonly KnobDef[] = [
  {
    param: 'ringFreq',
    label: 'FREQ',
    name: 'frequency',
    def: DEF.freq,
    min: RING_FREQ_MIN,
    max: RING_FREQ_MAX,
    log: true,
    quant: Math.round,
    format: formatFreq,
    wide: { x: 122, y: 286, size: 90 },
    narrow: { x: 122, y: 212, size: 58 },
    hero: true,
  },
  {
    param: 'ringLevel',
    label: 'LEVEL',
    name: 'level',
    def: DEF.level,
    wide: { x: 292, y: 292, size: 74 },
    narrow: { x: 292, y: 216, size: 50 },
  },
];

export function RingFace(props: { unit: () => UnitState; slotLetter: () => string; close: (keyboard: boolean) => void }) {
  const freq = () => paramOf(props.unit(), 'ringFreq', DEF.freq);
  const level = () => paramOf(props.unit(), 'ringLevel', DEF.level);
  const view: RingView = { freq: freq(), level: level() };
  createEffect(() => {
    view.freq = freq();
    view.level = level();
  });
  return (
    <UnitFace unit={props.unit} slotLetter={props.slotLetter} close={props.close} kind="ring" name="RING MOD" spec="CARRIER MOD">
      {(narrow) => (
        <>
          <Glass unit={props.unit().id} view={view} narrow={narrow()} freq={freq()} />
          <For each={KNOBS}>{(k) => <FaceKnob def={k} narrow={narrow} unit={props.unit} unitName="RING MOD" />}</For>
        </>
      )}
    </UnitFace>
  );
}

function Glass(props: { unit: number; view: RingView; narrow: boolean; freq: number }) {
  let canvas!: HTMLCanvasElement;
  onMount(() => onCleanup(registerRingGlass(canvas, props.unit, props.view)));
  const G = () => ringGeometry(GLASS.w, props.narrow ? GLASS.narrow : GLASS.wide);
  const read = () => formatFreq(props.freq);
  const xOf = (hz: number) => Math.round(G().X0 + freqFrac(hz) * (G().X1 - G().X0));
  return (
    <div class="uface__bezel">
      <div class="uface__glass">
        <canvas ref={canvas} class="uface__canvas ring__canvas" aria-hidden="true" />
        <span class="ring__cap" style={{ left: `${G().X0}px`, top: `${G().headTop}px` }} aria-hidden="true">
          SINE {read().note ? read().note : ''}
        </span>
        <span class="ring__read" style={{ left: `${G().X1}px`, top: `${G().readTop}px` }} title="carrier frequency and nearest note">
          {read().value}
          <span class="uface__u">{read().unit}</span>
        </span>
        <span class="ring__ch" style={{ left: `${G().X0 - 15}px`, top: `${G().lTop}px` }} aria-hidden="true">
          L
        </span>
        <span class="ring__ch" style={{ left: `${G().X0 - 15}px`, top: `${G().rTop}px` }} aria-hidden="true">
          R
        </span>
        <For each={SCALE_TICKS}>
          {(t) => (
            <span
              class="ring__hz"
              classList={{ 'ring__hz--left': t.align === 'left', 'ring__hz--right': t.align === 'right' }}
              style={{ left: `${xOf(t.hz)}px`, top: `${G().print}px` }}
              aria-hidden="true"
            >
              {t.value}
              {t.unit && <span class="uface__u">{t.unit}</span>}
            </span>
          )}
        </For>
        <span class="ring__out" style={{ left: `${G().MX}px`, top: `${G().headTop}px` }} aria-hidden="true">
          OUT
        </span>
        <span class="ring__ch" style={{ left: `${G().MX + 4}px`, top: `${G().print}px` }} aria-hidden="true">
          L
        </span>
        <span class="ring__ch" style={{ left: `${G().MX + 16}px`, top: `${G().print}px` }} aria-hidden="true">
          R
        </span>
      </div>
    </div>
  );
}
