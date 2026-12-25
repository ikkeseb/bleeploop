import { For } from 'solid-js';
import { Print, UnitFace, paramOf, type FaceProps, type KnobDef } from './UnitFace';
import { DB_LINES, SPAN, levelShare, reverbGeometry, reverbGlass } from './reverb-loop';
import './reverb-face.css';

/**
 * The REVERB single-knob stereo hall pedal on the CNC stompbox frame
 * (`UnitFace.tsx`). Live slate-teal 6-second hall tail glass on top with `LEVEL` readout (fixing the
 * mockup's `DECAY` label), monumental single hero `LEVEL` knob, bold wordmark and steel stomp footswitch.
 */

const DEF_LEVEL = 0.5;
const KNOBS: readonly KnobDef[] = [
  { param: 'reverbLevel', label: 'LEVEL', name: 'level', def: DEF_LEVEL, hero: true, wide: { x: 175, y: 286, size: 108 }, narrow: { x: 175, y: 212, size: 62 } },
];
const GLASS = { w: 314, wide: 168, narrow: 126 };

export function ReverbFace(props: FaceProps) {
  const level = () => paramOf(props.unit(), 'reverbLevel', DEF_LEVEL);
  return (
    <UnitFace {...props} kind="reverb" name="REVERB" spec="STEREO HALL" glass={GLASS} loop={reverbGlass} view={undefined} knobs={KNOBS}>
      {(H) => {
        const G = () => reverbGeometry(GLASS.w, H());
        const X = (ago: number) => G().X1 - (ago / SPAN) * (G().X1 - G().X0);
        return (
          <>
            <Print class="uface__title" x={G().X0} y={G().headTop}>LEVEL</Print>
            <Print class="uface__read" x={G().X1} y={G().headTop}>
              {Math.round(level() * 100)}
              <span class="uface__u">%</span>
            </Print>
            <For each={DB_LINES.filter((d) => H() === GLASS.wide || d === 0 || d === -40)}>
              {(db) => (
                <For each={[-1, 1] as const}>
                  {(dir) => (
                    <Print class={db === 0 ? 'uface__db is-zero' : 'uface__db'} y={G().YC + dir * levelShare(db) * G().HALF}>
                      {db === 0 ? '0' : `−${-db}`}
                    </Print>
                  )}
                </For>
              )}
            </For>
            <Print class="uface__ago uface__now" x={G().X1} y={G().print}>NOW</Print>
            <For each={[2, 4, 6]}>
              {(s) => (
                <Print class="uface__ago" x={X(s)} y={G().print}>
                  −{s}
                  <span class="uface__u">s</span>
                </Print>
              )}
            </For>
            <Print class="uface__ch" x={G().X1 + 14} y={G().YC - G().HALF / 2 - 6}>L</Print>
            <Print class="uface__ch" x={G().X1 + 14} y={G().YC + G().HALF / 2 - 6}>R</Print>
          </>
        );
      }}
    </UnitFace>
  );
}
