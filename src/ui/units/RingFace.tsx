import { For } from 'solid-js';
import { noteOf } from '../tuner/pitch';
import { Print, UnitFace, paramOf, type FaceProps, type KnobDef, type KnobFormat } from './UnitFace';
import { RING_FREQ_MAX, RING_FREQ_MIN, freqFrac, ringGeometry, ringGlass, type RingView } from './ring-loop';
import './ring-face.css';

/**
 * The RING MOD carrier modulator pedal on the CNC stompbox frame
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

export function RingFace(props: FaceProps) {
  const freq = () => paramOf(props.unit(), 'ringFreq', DEF.freq);
  const view = (): RingView => ({ freq: freq(), level: paramOf(props.unit(), 'ringLevel', DEF.level) });
  const read = () => formatFreq(freq());
  return (
    <UnitFace {...props} kind="ring" name="RING MOD" spec="CARRIER MOD" glass={GLASS} loop={ringGlass} view={view()} knobs={KNOBS}>
      {(H) => {
        const G = () => ringGeometry(GLASS.w, H());
        const xOf = (hz: number) => Math.round(G().X0 + freqFrac(hz) * (G().X1 - G().X0));
        return (
          <>
            <Print class="uface__title" x={G().X0} y={G().headTop}>
              SINE {read().note ? read().note : ''}
            </Print>
            <Print class="uface__read" x={G().X1} y={G().readTop} title="carrier frequency and nearest note">
              {read().value}
              <span class="uface__u">{read().unit}</span>
            </Print>
            <Print class="uface__ch" x={G().X0 - 15} y={G().lTop}>L</Print>
            <Print class="uface__ch" x={G().X0 - 15} y={G().rTop}>R</Print>
            <For each={SCALE_TICKS}>
              {(t) => (
                <Print class={t.align ? `uface__ago uface__ago--${t.align}` : 'uface__ago'} x={xOf(t.hz)} y={G().print}>
                  {t.value}
                  {t.unit && <span class="uface__u">{t.unit}</span>}
                </Print>
              )}
            </For>
            <Print class="uface__out" x={G().MX} y={G().headTop}>OUT</Print>
            <Print class="uface__ch" x={G().MX + 4} y={G().print}>L</Print>
            <Print class="uface__ch" x={G().MX + 16} y={G().print}>R</Print>
          </>
        );
      }}
    </UnitFace>
  );
}
