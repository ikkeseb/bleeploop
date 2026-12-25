/**
 * The parameters of the engine's effects, once for every TypeScript consumer: the lane effects', the input
 * sends' and the built-in units'. The wire's readers, the browser fake, the controls and the saved-sound check
 * derive theirs from here. Pure, and outside the layers: `src/platform/`, which may not import `src/ui/`, reads
 * it, and so do Node guards. Rust keeps its own ranges (`dsp/fx/mod.rs` `FX_PARAM_DEFS`, `api.rs`
 * `InputSendParam::range`); `verify/guards/engine-wire.mjs` holds the two equal.
 */

export interface ParamRange<K extends string = string> {
  key: K;
  min: number;
  max: number;
  default: number;
  integer?: boolean;
}

/** A parameter as a control shows it. */
export interface FxParamDef<K extends string = string> extends ParamRange<K> {
  label: string;
  step: number;
  unit?: string;
  /** For index-style params: human labels (value is the index into this list). */
  choices?: readonly string[];
}

/** One lane effect's serialized state. */
export interface FxState {
  bypassed: boolean;
  params: Record<string, number>;
}

/** A length in beats, as an index into the engine's list (`dsp::fx::DIVISIONS`). */
const DIVISION = { min: 0, max: 3, step: 1, default: 1, integer: true, choices: ['1/4', '1/8', '1/8.', '1/16'] } as const;

const FX = {
  filter: [
    { key: 'cutoff', label: 'Cutoff', min: 120, max: 14000, step: 1, default: 1200, unit: 'Hz' },
    { key: 'q', label: 'Reso', min: 0.1, max: 14, step: 0.1, default: 2 },
  ],
  pitch: [{ key: 'semitones', label: 'Shift', min: -12, max: 12, step: 1, default: 0, unit: 'st', integer: true }],
  stutter: [{ ...DIVISION, key: 'rate', label: 'Rate' }],
  delay: [
    { ...DIVISION, key: 'time', label: 'Time' },
    { key: 'feedback', label: 'Fbk', min: 0, max: 0.95, step: 0.01, default: 0.4 },
    { key: 'mix', label: 'Mix', min: 0, max: 1, step: 0.01, default: 0.3 },
  ],
  reverb: [{ key: 'amount', label: 'Send', min: 0, max: 1, step: 0.01, default: 0.3 }],
} as const satisfies Record<string, readonly FxParamDef[]>;
export type FxKindId = keyof typeof FX;
export type FxParamId = (typeof FX)[FxKindId][number]['key'];
/** The lane effects' params by kind, each in its serialized order. */
export const FX_PARAM_DEFS: Readonly<Record<FxKindId, readonly FxParamDef<FxParamId>[]>> = FX;

/** The five FX in fixed serialized/chain order. */
export const FX_META: readonly { kind: FxKindId; label: string }[] = [
  { kind: 'filter', label: 'Filter' },
  { kind: 'pitch', label: 'Pitch' },
  { kind: 'stutter', label: 'Stutter' },
  { kind: 'delay', label: 'Delay' },
  { kind: 'reverb', label: 'Reverb' },
];

/** Default per-track FX state array (five entries, chain order): every FX bypassed, its params at their defaults. */
export function defaultFxStates(): FxState[] {
  return FX_META.map((m) => ({
    bypassed: true,
    params: Object.fromEntries(FX_PARAM_DEFS[m.kind].map((d) => [d.key, d.default])),
  }));
}

/** The input effects share one switch wire. Echo, reverb and ring mod are sends; OTT runs inline. */
export const INPUT_SENDS = ['echo', 'reverb', 'ring', 'ott'] as const;
export type InputSendId = (typeof INPUT_SENDS)[number];

const SEND_PARAMS = [
  { ...DIVISION, key: 'echoTime', send: 'echo', label: 'Time' },
  { key: 'echoFeedback', send: 'echo', label: 'Fbk', min: 0, max: 0.95, step: 0.01, default: 0.4 },
  { key: 'echoLevel', send: 'echo', label: 'Level', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'reverbLevel', send: 'reverb', label: 'Level', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'ringFreq', send: 'ring', label: 'Freq', min: 20, max: 1500, step: 1, default: 440, unit: 'Hz' },
  { key: 'ringLevel', send: 'ring', label: 'Level', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'ottDepth', send: 'ott', label: 'Depth', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'ottTime', send: 'ott', label: 'Time', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'ottUpward', send: 'ott', label: 'Up', min: 0, max: 1, step: 0.01, default: 1 },
  { key: 'ottDownward', send: 'ott', label: 'Down', min: 0, max: 1, step: 0.01, default: 1 },
] as const satisfies readonly (FxParamDef & { send: InputSendId })[];
export type InputSendParamId = (typeof SEND_PARAMS)[number]['key'];
export type InputSendParamDef = FxParamDef<InputSendParamId> & { send: InputSendId };
export const INPUT_SEND_PARAMS: readonly InputSendParamDef[] = SEND_PARAMS;

const synthGain = <K extends string>(key: K) => ({ key, min: 0, max: 1.5, default: 1 });
/** SYNTH's pick (the index in the UI's `SYNTHS`) and its per-instrument levels, `gain<Name>` in that order. */
const SYNTH_PARAMS = [
  { key: 'instrument', min: 0, max: 5, default: 0, integer: true },
  synthGain('gainLead'),
  synthGain('gainBass'),
  synthGain('gainPad'),
  synthGain('gainPiano'),
  synthGain('gainOrgan'),
  synthGain('gainDrum'),
] as const;
/** A built-in unit's parameter: the send keys and SYNTH's. */
export type UnitParamId = InputSendParamId | (typeof SYNTH_PARAMS)[number]['key'];
const sendParams = (send: InputSendId) => SEND_PARAMS.filter((d) => d.send === send);
/** The built-in units' params by kind: a send's unit has the send's. */
export const UNIT_PARAM_DEFS: Readonly<Record<InputSendId | 'synth', readonly ParamRange<UnitParamId>[]>> = {
  echo: sendParams('echo'),
  reverb: sendParams('reverb'),
  ring: sendParams('ring'),
  ott: sendParams('ott'),
  synth: SYNTH_PARAMS,
};
