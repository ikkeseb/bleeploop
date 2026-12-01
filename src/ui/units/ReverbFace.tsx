import { For, onCleanup, onMount } from 'solid-js';
import type { UnitState } from '../../platform';
import { FaceKnob, UnitFace, paramOf, type KnobDef } from './UnitFace';
import { DB_LINES, SPAN, levelShare, registerReverbGlass, reverbGeometry } from './reverb-loop';
import './reverb-face.css';

/**
 * The REVERB single-knob stereo hall pedal (`docs/redesign/pedal-row.html`) on the CNC stompbox frame
 * (`UnitFace.tsx`). Live slate-teal 6-second hall tail glass on top with `LEVEL` readout (fixing the
 * mockup's `DECAY` label), monumental single hero `LEVEL` knob, bold wordmark and steel stomp footswitch.
 */

const DEF_LEVEL = 0.5;
const KNOBS: readonly KnobDef[] = [
  { param: 'reverbLevel', label: 'LEVEL', name: 'level', def: DEF_LEVEL, hero: true, wide: { x: 175, y: 286, size: 108 }, narrow: { x: 175, y: 212, size: 62 } },
];
const GLASS = { w: 314, wide: 168, narrow: 126 };

export function ReverbFace(props: { unit: () => UnitState; slotLetter: () => string; close: (keyboard: boolean) => void }) {
  const level = () => paramOf(props.unit(), 'reverbLevel', DEF_LEVEL);
  return (
    <UnitFace unit={props.unit} slotLetter={props.slotLetter} close={props.close} kind="reverb" name="REVERB" spec="STEREO HALL">
      {(narrow) => (
        <>
          <Glass unit={props.unit().id} narrow={narrow()} level={level()} />
          <For each={KNOBS}>{(k) => <FaceKnob def={k} narrow={narrow} unit={props.unit} unitName="REVERB" />}</For>
        </>
      )}
    </UnitFace>
  );
}

function Glass(props: { unit: number; narrow: boolean; level: number }) {
  let canvas!: HTMLCanvasElement;
  onMount(() => onCleanup(registerReverbGlass(canvas, props.unit)));
  const G = () => reverbGeometry(GLASS.w, props.narrow ? GLASS.narrow : GLASS.wide);
  const X = (ago: number) => G().X1 - (ago / SPAN) * (G().X1 - G().X0);
  const dbTop = (db: number, dir: -1 | 1) => G().YC + dir * levelShare(db) * G().HALF;
  return (
    <div class="uface__bezel">
      <div class="uface__glass">
        <canvas ref={canvas} class="uface__canvas reverb__canvas" aria-hidden="true" />
        <span class="reverb__cap" style={{ left: `${G().X0}px`, top: `${G().headTop}px` }} aria-hidden="true">
          LEVEL
        </span>
        <span class="reverb__read" style={{ left: `${G().X1}px`, top: `${G().headTop}px` }} aria-hidden="true">
          {Math.round(props.level * 100)}
          <span class="uface__u">%</span>
        </span>
        <For each={DB_LINES.filter((d) => !props.narrow || d === 0 || d === -40)}>
          {(db) => (
            <For each={[-1, 1] as const}>
              {(dir) => (
                <span class="reverb__db" classList={{ 'is-zero': db === 0 }} style={{ top: `${dbTop(db, dir)}px` }} aria-hidden="true">
                  {db === 0 ? '0' : `−${-db}`}
                </span>
              )}
            </For>
          )}
        </For>
        <span class="reverb__ago reverb__now" style={{ left: `${G().X1}px`, top: `${G().print}px` }} aria-hidden="true">
          NOW
        </span>
        <For each={[2, 4, 6]}>
          {(s) => (
            <span class="reverb__ago" style={{ left: `${X(s)}px`, top: `${G().print}px` }} aria-hidden="true">
              −{s}
              <span class="uface__u">s</span>
            </span>
          )}
        </For>
        <span class="reverb__ch" style={{ left: `${G().X1 + 14}px`, top: `${G().YC - G().HALF / 2 - 6}px` }} aria-hidden="true">
          L
        </span>
        <span class="reverb__ch" style={{ left: `${G().X1 + 14}px`, top: `${G().YC + G().HALF / 2 - 6}px` }} aria-hidden="true">
          R
        </span>
      </div>
    </div>
  );
}
