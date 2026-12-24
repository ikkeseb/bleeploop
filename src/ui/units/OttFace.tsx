import { For } from 'solid-js';
import { Print, UnitFace, type FaceProps, type KnobDef } from './UnitFace';
import { OTT_SPAN, ottGeometry, ottGlass } from './ott-loop';
import './ott-face.css';

/**
 * The OTT double-wide flagship pedal on the CNC stompbox frame
 * (`UnitFace.tsx`). Live 3-band OLED glass on top (warm-white lift / amber cut, driven by `ott-loop.ts`),
 * four machined stompbox knobs across the deck (`DEPTH` hero, `TIME`, `▲UP`, `▼DOWN`), engraved divider,
 * bold wordmark and steel stomp footswitch below.
 */

const GLASS = { w: 546, wide: 168, narrow: 126 };
const KNOBS: readonly KnobDef[] = [
  { param: 'ottDepth', label: 'DEPTH', name: 'depth', def: 0.5, wide: { x: 96, y: 286, size: 90 }, narrow: { x: 96, y: 212, size: 58 }, hero: true },
  { param: 'ottTime', label: 'TIME', name: 'time', def: 0.5, wide: { x: 244, y: 292, size: 70 }, narrow: { x: 244, y: 216, size: 50 } },
  { param: 'ottUpward', label: 'UP', name: 'upward', def: 1, wide: { x: 376, y: 292, size: 70 }, narrow: { x: 376, y: 216, size: 50 }, tri: 'up' },
  { param: 'ottDownward', label: 'DOWN', name: 'downward', def: 1, wide: { x: 504, y: 292, size: 70 }, narrow: { x: 504, y: 216, size: 50 }, tri: 'dn' },
];

export function OttFace(props: FaceProps) {
  const values: HTMLElement[] = [];
  return (
    <UnitFace {...props} kind="ott" name="OTT" spec="MULTIBAND DYNAMICS" glass={GLASS} loop={ottGlass} view={values} knobs={KNOBS}>
      {(H) => {
        const G = () => ottGeometry(GLASS.w, H());
        return (
          <>
            <For each={[OTT_SPAN, 0, -OTT_SPAN]}>
              {(d) => (
                <Print class={d === 0 ? 'uface__db is-zero' : 'uface__db'} y={G().Y0 - d * G().PX}>
                  {d > 0 ? `+${d}` : d < 0 ? `−${-d}` : '0'}
                </Print>
              )}
            </For>
            <For each={['LOW', 'MID', 'HIGH']}>
              {(name, i) => {
                const b = () => G().band(i());
                return (
                  <>
                    <Print class="ott__band" x={b().tx0}>{name}</Print>
                    <Print class="ott__gv" x={b().lx + G().LAD} ref={(el) => (values[i()] = el)} title={`${name.toLowerCase()} band gain now`}>
                      <span>0.0</span>
                      <span class="uface__u">dB</span>
                    </Print>
                  </>
                );
              }}
            </For>
            <For each={[['88', 'Hz'], ['2.5', 'kHz']] as const}>
              {([v, u], i) => (
                <Print class="ott__hz" x={Math.round(G().bx(i() + 1))}>
                  {v}
                  <span class="uface__u">{u}</span>
                </Print>
              )}
            </For>
          </>
        );
      }}
    </UnitFace>
  );
}
