import { For, onCleanup, onMount } from 'solid-js';
import type { UnitState } from '../../platform';
import { FaceKnob, UnitFace, type KnobDef } from './UnitFace';
import { OTT_SPAN, ottGeometry, registerOttGlass } from './ott-loop';
import './ott-face.css';

/**
 * The OTT double-wide flagship pedal (`docs/redesign/pedal-row.html`) on the CNC stompbox frame
 * (`UnitFace.tsx`). Live 3-band OLED glass on top (warm-white lift / amber cut, driven by `ott-loop.ts`),
 * four machined stompbox knobs across the deck (`DEPTH` hero, `TIME`, `▲UP`, `▼DOWN`), engraved divider,
 * bold wordmark and steel stomp footswitch below.
 */

/** The glass: its 0 dB line (`y0`) and px per dB (`px`), the span's half-height (55.2 px wide, 37.2 narrow) over `OTT_SPAN`. */
const GLASS = { w: 546, wide: { y0: 88, px: 55.2 / OTT_SPAN }, narrow: { y0: 64, px: 37.2 / OTT_SPAN } };
const KNOBS: readonly KnobDef[] = [
  { param: 'ottDepth', label: 'DEPTH', name: 'depth', def: 0.5, wide: { x: 96, y: 286, size: 90 }, narrow: { x: 96, y: 212, size: 58 }, hero: true },
  { param: 'ottTime', label: 'TIME', name: 'time', def: 0.5, wide: { x: 244, y: 292, size: 70 }, narrow: { x: 244, y: 216, size: 50 } },
  { param: 'ottUpward', label: 'UP', name: 'upward', def: 1, wide: { x: 376, y: 292, size: 70 }, narrow: { x: 376, y: 216, size: 50 }, tri: 'up' },
  { param: 'ottDownward', label: 'DOWN', name: 'downward', def: 1, wide: { x: 504, y: 292, size: 70 }, narrow: { x: 504, y: 216, size: 50 }, tri: 'dn' },
];

export function OttFace(props: { unit: () => UnitState; slotLetter: () => string; close: (keyboard: boolean) => void }) {
  return (
    <UnitFace unit={props.unit} slotLetter={props.slotLetter} close={props.close} kind="ott" name="OTT" spec="MULTIBAND DYNAMICS">
      {(narrow) => {
        const g = () => GLASS[narrow() ? 'narrow' : 'wide'];
        return (
          <>
            <Glass unit={props.unit().id} y0={g().y0} px={g().px} />
            <For each={KNOBS}>{(k) => <FaceKnob def={k} narrow={narrow} unit={props.unit} unitName="OTT" />}</For>
          </>
        );
      }}
    </UnitFace>
  );
}

function Glass(props: { unit: number; y0: number; px: number }) {
  const values: HTMLElement[] = [];
  let canvas!: HTMLCanvasElement;
  onMount(() => onCleanup(registerOttGlass(canvas, values, props.unit)));
  const G = ottGeometry(GLASS.w);
  const dbs = [OTT_SPAN, 0, -OTT_SPAN];
  return (
    <div class="uface__bezel">
      <div class="uface__glass">
        <canvas ref={canvas} class="uface__canvas ott__canvas" data-y0={props.y0} data-px={props.px} aria-hidden="true" />
        <For each={dbs}>
          {(d) => (
            <span class="ott__db" classList={{ 'is-zero': d === 0 }} style={{ top: `${props.y0 - d * props.px}px` }} aria-hidden="true">
              {d > 0 ? `+${d}` : d < 0 ? `−${-d}` : '0'}
            </span>
          )}
        </For>
        <For each={['LOW', 'MID', 'HIGH']}>
          {(name, i) => {
            const b = G.band(i());
            return (
              <>
                <span class="ott__band" style={{ left: `${b.tx0}px` }} aria-hidden="true">
                  {name}
                </span>
                <span
                  class="ott__gv"
                  style={{ left: `${b.lx + G.LAD}px` }}
                  ref={(el) => (values[i()] = el)}
                  title={`${name.toLowerCase()} band gain now`}
                >
                  <span>0.0</span>
                  <span class="uface__u">dB</span>
                </span>
              </>
            );
          }}
        </For>
        <For each={[['88', 'Hz'], ['2.5', 'kHz']] as const}>
          {([v, u], i) => (
            <span class="ott__hz" style={{ left: `${Math.round(G.bx(i() + 1))}px` }} aria-hidden="true">
              {v}
              <span class="uface__u">{u}</span>
            </span>
          )}
        </For>
      </div>
    </div>
  );
}
