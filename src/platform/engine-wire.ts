/**
 * OWNS: the JSON wire between the UI and the native engine host: the payloads of the `engine_*` Tauri commands, the `Command` batch the UI sends and
 * the feed frame it reads back. The Rust mirror is `src-tauri/src/engine_io/wire.rs`; one fixture,
 * `verify/fixtures/engine-wire.json`, holds both sides to the same JSON.
 *
 * Serde's external tagging with the Rust variant names (`src-tauri/crates/lf-engine/src/api.rs`): a
 * unit variant is its name (`"PlayAll"`), a newtype `{"RecDub":0}`, a tuple `{"SetVolume":[0,0.8]}`, a
 * struct variant an object with camelCase fields. `FxParam`/`FxKind` travel as the TS keys
 * (`src/ui/state/fx-metadata.ts`), an `InputSend`/`InputSendParam` as its key (`api.rs`), an `Instrument`
 * as its id, a `Frame` (i64) as a JSON number. A meter (the time signature, Rust `grid::Meter`; here
 * `TimeSignature`, as `Meter` is the input level) travels as `[num, den]` in `SetMeter` and as
 * `{num, den, beats}` in `Transport` and a session header.
 *
 * Commands go out as the typed values below (Tauri serialises them). Everything that comes back passes
 * a decoder that throws on a variant or a field it does not know how to read, so a drift between the
 * mirrors fails at the first frame instead of drawing garbage; unknown extra fields are ignored. Pure:
 * no Tauri, DOM or Solid import, so a Node guard imports this file directly.
 */
import { array, bool, fail, int, nullable, num, obj, oneOf, str, tagged, type Obj } from './wire-read.ts'; // explicit .ts: Node guards import this file
import type { PluginFormat } from './host';

/** A device frame (Rust `lf_engine::Frame`, i64). */
export type Frame = number;

export type LaneState = 'Empty' | 'Recording' | 'Overdubbing' | 'Playing' | 'Stopped';
export type Refusal =
  | 'Stopping'
  | 'PlayFirst'
  | 'Reversed'
  | 'OtherRecording'
  | 'Empty'
  | 'NoUndo'
  | 'NoClear'
  | 'ConfirmClear'
  | 'Capturing'
  | 'NoTrim'
  | 'NoMute'
  | 'NoReverse'
  | 'NoCopy'
  | 'NoFreeLane'
  | 'Fading'
  | 'NoFade'
  | 'FixedCapturing'
  | 'FixedRetake'
  | 'RetakeCapturing'
  | 'AutoRecCapturing'
  | 'AutoRecLocked'
  | 'TunerCapturing';
/** A setting a press switches (Rust `lf_engine::Toggle`): the click, END STOP, FIXED, RETAKE, AUTO REC, an
 * input send or a slot's GO LIVE. The engine switches it from the value it has when the press lands and
 * reports the value as `Toggled`. */
export type EngineToggle =
  | 'Click'
  | 'EndStop'
  | 'Fixed'
  | 'Retake'
  | 'AutoRec'
  | { Send: InputSendId }
  | { Live: 0 | 1 }
  /** Every unit of a built-in effect kind in both chains (unit contract §6, the old pedals): if any is on,
   * all go bypassed, else all come on; `Toggled`'s `on` is the value they took. No kept setting. */
  | { Units: UnitEffectKindId };
/** The hands-free actions (`src/app/actions.ts`; GO LIVE stays with the plugin host). `Halve` is TRIM to
 * the first half of the loop's bars; `Hold` and `Release` are HOLD's press and release, by the number of
 * the control (0..255) whose press the release ends; `FadeAll` is FADE; `Tuner` opens the tuner or closes
 * it, from the engine's value when it lands (refused with `TunerCapturing` while a take exists, never on
 * the way off); `Toggle` switches a setting (as `ActionOn` its lane is ignored). */
export type EngineAction =
  | 'RecDub'
  | 'PlayStop'
  | 'Undo'
  | 'Clear'
  | 'NextTrack'
  | 'PrevTrack'
  | 'PlayAll'
  | 'StopAll'
  | 'Mute'
  | 'Reverse'
  | 'Copy'
  | 'CopyWide'
  | 'Halve'
  | { Hold: number }
  | { Release: number }
  | 'FadeAll'
  | 'Tuner'
  | { Toggle: EngineToggle }
  /** A plate's lamp (unit contract §2): switches that unit's bypass from the engine's value. */
  | { ToggleUnit: UnitId };
/** The built-in instruments by id (`src/ui/state/instruments.ts`). */
export type InstrumentId = 'lead' | 'pad' | 'piano' | 'organ' | 'bass' | 'drum';
export type FxKindId = 'filter' | 'pitch' | 'stutter' | 'delay' | 'reverb';
export type FxParamId = 'cutoff' | 'q' | 'semitones' | 'rate' | 'time' | 'feedback' | 'mix' | 'amount';
/** Where the notes go: a built-in instrument, a plugin slot's plugin, or nowhere (`'Off'`: a slot whose
 * source is off; switching to it releases the held notes as any switch does). */
export type NoteTarget = { Builtin: InstrumentId } | { Slot: number } | 'Off';
/** The input effects share one switch wire. Echo, reverb and ring mod are sends; OTT runs inline. */
export type InputSendId = 'echo' | 'reverb' | 'ring' | 'ott';
export type InputSendParamId =
  | 'echoTime' | 'echoFeedback' | 'echoLevel' | 'reverbLevel' | 'ringFreq' | 'ringLevel'
  | 'ottDepth' | 'ottTime' | 'ottUpward' | 'ottDownward';
export type AudioBackend = 'Wasapi' | 'Asio' | 'Jack';

// ── The chain per slot (`docs/unit-contract.md` §2): the wire's unit shapes ─────────────────────────
// The native host takes these when the DEV flag `lf.chainNative` is on (`host.tauri.ts`). The browser
// fake (`chain-fake.ts`) answers all of them as the contract says the engine will.

/** A unit's id: an opaque non-zero u32, minted by whoever asks for the unit (`mintUnitId`). */
export type UnitId = number;
/** The unit kinds: a loaded plugin or a built-in. */
export type UnitKindId = 'plugin' | 'ott' | 'echo' | 'reverb' | 'ring' | 'synth';
/** The built-in effect kinds, which `Toggle.Units` switches (the old pedals). */
export type UnitEffectKindId = 'ott' | 'echo' | 'reverb' | 'ring';
/** A plugin's identity: what the scan names it by (`PluginDescriptor`'s `format`, `path`, `id`). */
export type PluginRef = { format: PluginFormat; path: string; id: string };
/** SYNTH's per-instrument levels, `gain<Name>` in the UI's `SYNTHS` order. */
export type SynthGainParamId = 'gainLead' | 'gainBass' | 'gainPad' | 'gainPiano' | 'gainOrgan' | 'gainDrum';
/** A built-in unit's parameter: today's send keys, SYNTH's `instrument` (the index in the UI's `SYNTHS`
 * order: 0 lead, 1 bass, 2 pad, 3 piano, 4 organ, 5 drum) and its levels. */
export type UnitParamId = InputSendParamId | 'instrument' | SynthGainParamId;
/** What restores a unit: `add`, the rig record and the v3 rig share it. */
export type UnitSpec = (
  | { kind: 'plugin'; plugin: PluginRef }
  | { kind: Exclude<UnitKindId, 'plugin'>; params?: Partial<Record<UnitParamId, number>> }
) & { bypass?: boolean };
export type UnitRecord = UnitSpec & { id: UnitId };
/** A unit as the engine applied it. `waiting`: held until a take ends; `failed`: no seat, or parked, the
 * plate in its place. */
export type UnitState = UnitRecord & {
  source: boolean;
  name: string;
  latency: Frame;
  error?: string;
  state: 'loading' | 'waiting' | 'seated' | 'leaving' | 'failed';
  /** `failed` by a park (unit contract §3): withdrawn, its seat kept with its place and latency, until a
   * restart reseats it or the player removes it. Absent: a failed add (no seat). */
  parked?: boolean;
  /** An edit of this unit waits for a take to end (its removal while `leaving`, a move while `seated`). */
  held?: boolean;
  /** `loading` or `waiting` by a reload (unit contract §3): its old instance stays seated, applied and
   * counted until the new one lands. Absent: an add, not applied yet. */
  reloading?: boolean;
};
/** One slot's chain as applied: its units in order, their latencies' sum (bypassed ones included), and
 * whether an edit waits for a take to end. */
export interface ChainState {
  units: UnitState[];
  latency: Frame;
  held: boolean;
}
/** The OTT face's band (low, mid, high): `gain` in dB at the frame's last sample, `gainMin`/`gainMax` its
 * range since the last frame, `level` the linked follower in dBFS (floor -120), `levelPeak` its largest. */
export interface BandMeter {
  gain: number;
  gainMin: number;
  gainMax: number;
  level: number;
  levelPeak: number;
}
/** A unit's meter since the last frame: its output peak per channel, and the OTT's bands. */
export interface UnitMeter {
  unit: UnitId;
  out: [number, number];
  bands?: [BandMeter, BandMeter, BandMeter];
}
/** A slot's input pick (unit contract §7; Rust `engine_io::InputPick` in an `Option`): `null` auto (input
 * 2 on a device with two or more, mono), a channel (mono: that channel on both sides at unity), or
 * `[left, right]`. 0-based. The one shape of the request, the saved settings and the fake. */
export type InputPick = number | [number, number] | null;
/** What a slot reads (`DeviceStatus.inputChannels`): a pick resolved, never auto. */
export type ReadPick = Exclude<InputPick, null>;

/** Two picks alike (a pair by its sides, in order). */
export function samePick(a: InputPick | undefined, b: InputPick | undefined): boolean {
  return Array.isArray(a) && Array.isArray(b) ? a[0] === b[0] && a[1] === b[1] : a === b;
}

/** A pick as it travels: a channel or `[left, right]`, 0-based (`null` is the caller's). */
function readPick(v: unknown, what: string): ReadPick {
  if (!Array.isArray(v)) return int(v, what, 0, 0xffff_ffff);
  const [l, r] = array(v, what, 2);
  return [int(l, `${what}[0]`, 0, 0xffff_ffff), int(r, `${what}[1]`, 0, 0xffff_ffff)];
}

/**
 * A meter (time signature, Rust `lf_engine::grid::Meter`): `num/den`, and `beats`, the beats a bar that
 * BPM, TAP, the count-in numerals and the beat dots count. The engine sends `beats`, so the UI never
 * derives it: a compound meter counts the dotted quarter (6/8 has two beats, 12/8 four). Only one of
 * `TIME_SIGNATURES` crosses the wire.
 */
export interface TimeSignature {
  num: number;
  den: number;
  beats: number;
}

/** The meters the engine offers (`Meter::OFFERED`), in its order, 4/4 (the default) first; the fixture's
 * `meters` table pins both sides to it. */
export const TIME_SIGNATURES: readonly TimeSignature[] = [
  { num: 4, den: 4, beats: 4 },
  { num: 3, den: 4, beats: 3 },
  { num: 6, den: 8, beats: 2 },
  { num: 12, den: 8, beats: 4 },
  { num: 5, den: 4, beats: 5 },
];

/** 4/4: the engine's default, and the meter of a session or a scripted frame that names none. */
export const FOUR_FOUR: TimeSignature = TIME_SIGNATURES[0];

const LANE_STATES: readonly LaneState[] = ['Empty', 'Recording', 'Overdubbing', 'Playing', 'Stopped'];
const REFUSALS: readonly Refusal[] = [
  'Stopping',
  'PlayFirst',
  'Reversed',
  'OtherRecording',
  'Empty',
  'NoUndo',
  'NoClear',
  'ConfirmClear',
  'Capturing',
  'NoTrim',
  'NoMute',
  'NoReverse',
  'NoCopy',
  'NoFreeLane',
  'Fading',
  'NoFade',
  'FixedCapturing',
  'FixedRetake',
  'RetakeCapturing',
  'AutoRecCapturing',
  'AutoRecLocked',
  'TunerCapturing',
];
const UNIT_TOGGLES: readonly Extract<EngineToggle, string>[] = ['Click', 'EndStop', 'Fixed', 'Retake', 'AutoRec'];
/** The unit actions; `Hold` and `Release` carry their control (`decodeAction`). */
const ACTIONS: readonly Extract<EngineAction, string>[] = [
  'RecDub',
  'PlayStop',
  'Undo',
  'Clear',
  'NextTrack',
  'PrevTrack',
  'PlayAll',
  'StopAll',
  'Mute',
  'Reverse',
  'Copy',
  'CopyWide',
  'Halve',
  'FadeAll',
  'Tuner',
];
const INSTRUMENTS: readonly InstrumentId[] = ['lead', 'pad', 'piano', 'organ', 'bass', 'drum'];
const FX_KINDS: readonly FxKindId[] = ['filter', 'pitch', 'stutter', 'delay', 'reverb'];
const FX_PARAMS: readonly FxParamId[] = ['cutoff', 'q', 'semitones', 'rate', 'time', 'feedback', 'mix', 'amount'];
/** Each effect's params, in `FX_KINDS` (chain) order and its defs' order (`FX_PARAM_DEFS`). */
const FX_KIND_PARAMS: readonly (readonly FxParamId[])[] = [['cutoff', 'q'], ['semitones'], ['rate'], ['time', 'feedback', 'mix'], ['amount']];
const INPUT_SENDS: readonly InputSendId[] = ['echo', 'reverb', 'ring', 'ott'];
const INPUT_SEND_PARAMS: readonly InputSendParamId[] = [
  'echoTime', 'echoFeedback', 'echoLevel', 'reverbLevel', 'ringFreq', 'ringLevel',
  'ottDepth', 'ottTime', 'ottUpward', 'ottDownward',
];
const BACKENDS: readonly AudioBackend[] = ['Wasapi', 'Asio', 'Jack'];
const UNIT_KINDS: readonly UnitKindId[] = ['plugin', 'ott', 'echo', 'reverb', 'ring', 'synth'];
const UNIT_EFFECT_KINDS: readonly UnitEffectKindId[] = ['ott', 'echo', 'reverb', 'ring'];
const UNIT_PARAMS: readonly UnitParamId[] = [
  ...INPUT_SEND_PARAMS, 'instrument', 'gainLead', 'gainBass', 'gainPad', 'gainPiano', 'gainOrgan', 'gainDrum',
];
const UNIT_STATES: readonly UnitState['state'][] = ['loading', 'waiting', 'seated', 'leaving', 'failed'];
const PLUGIN_FORMATS: readonly PluginFormat[] = ['clap', 'vst3', 'vst2'];

/** Lanes and plugin slots (`lf_engine::TRACK_COUNT`, `SLOT_COUNT`). */
export const ENGINE_LANES = 5;
export const ENGINE_SLOTS = 2;
/** The units a slot's chain holds at most (unit contract §1, Rust `MAX_UNITS` beside `SLOT_COUNT`, not
 * yet built). */
export const MAX_UNITS = 8;
/** Sources a scope batch carries (`lf_engine::scope::SCOPE_SOURCES`), in order: the five lanes after
 * their FX, then the monitor (the live wet signal and the input sends), then the master: the engine's
 * output as the device takes it, through the limiter and with the monitor summed in. */
export const SCOPE_SOURCES = ENGINE_LANES + 2;
/** The monitor's place in a scope batch: the live wet signal with the input sends, before the limiter. */
export const SCOPE_MONITOR = ENGINE_LANES;
/** The master's place in a scope batch: the engine's whole output, limiter and monitor included. */
export const SCOPE_MASTER = ENGINE_LANES + 1;

/** Rust `lf_engine::Command`, as it crosses `input_send` (an engine item, `midi-wire.ts` `InputItem`). */
export type EngineCommand =
  | 'PlayAll'
  | 'StopAll'
  | 'ClearAll'
  | 'AllNotesOff'
  /** A hands-free press the engine does not run as an action (TAP, GO LIVE), sent before the setting it
   * changes: it disarms a pending pedal CLEAR, which the setting alone does not. */
  | 'Press'
  | { RecDub: number }
  | { PlayStop: number }
  | { Stop: number }
  | { Undo: number }
  | { Reverse: number }
  | { Copy: number }
  /** WIDE COPY: COPY, the copy 20 ms behind its source and panned to the other side. */
  | { CopyWide: number }
  /** TRIM (F16): the lane keeps its first `bars` bars as heard, repeated across the loop. */
  | { Trim: [number, number] }
  | { Clear: number }
  /** The take chain, `[lane, on]`: applied only while the lane is EMPTY. A FIXED take on a chained lane
   * that closes on its own hands the recording to the next chained EMPTY lane, from the seam. */
  | { SetChain: [number, boolean] }
  | { SelectTrack: number }
  | { Action: EngineAction }
  | { ActionOn: [number, EngineAction] }
  | { SetBpm: number }
  /** The meter, `[num, den]` of one of `TIME_SIGNATURES`; dropped while the tempo is locked (a loop
   * exists), as `SetBpm` is. */
  | { SetMeter: [number, number] }
  | { SetMetronome: boolean }
  | { SetClickVolume: number }
  | { SetMasterVolume: number }
  | { SetMasterMute: boolean }
  | { SetLoopEndStop: boolean }
  /** FADE's length: 1, 2, 4 or 8 bars. */
  | { SetFadeBars: number }
  | { SetFixedLength: boolean }
  | { SetFixedBars: number }
  | { SetRetake: boolean }
  | { SetAutoRecord: boolean }
  | { SetAutoSensitivity: number }
  | { SetVolume: [number, number] }
  | { SetMute: [number, boolean] }
  /** DUB FEEDBACK, 0..1: what an overdub keeps of the loop it passes over (0 replaces it). */
  | { SetDubFeedback: [number, number] }
  /** A lane's pan, -1 (hard left) to 1 (hard right), 0 the centre; the engine clamps it and glides there. */
  | { SetPan: [number, number] }
  | { SetFxParam: [number, FxParamId, number] }
  | { SetFxBypass: [number, FxKindId, boolean] }
  | { SelectInstrument: NoteTarget }
  | { NoteOn: [number, number] }
  | { NoteOff: number }
  | { PitchBend: number }
  | { Modulation: number }
  /** GO LIVE: the slot's own input (its pick, `EngineHost.setSlotInputChannel`) feeds it; both
   * slots may be live at once. */
  | { SetSlotLive: [number, boolean] }
  /** A slot's output level (linear, 0..), heard and recorded; an empty live slot's is its input's level. */
  | { SetSlotGain: [number, number] }
  /** A built-in instrument's output level (linear, 0.., default 1), smoothed, heard and recorded, whether
   * or not it is the note target. */
  | { SetInstrumentGain: [InstrumentId, number] }
  | { SetInputSend: [InputSendId, boolean] }
  | { SetInputSendParam: [InputSendParamId, number] }
  /** The live scope taps on or off: the UI asks for columns while the stage view is open
   * (`ScopeUpdate`). Off (the default) the engine folds and sends nothing. */
  | { SetScope: boolean }
  /** The tuner on or off, outright: the UI sends only `false` (Escape, the tuner's close), so two quick
   * presses never reopen it. `true` while a take exists leaves it off, with no refusal. Never kept, never
   * replayed (no reset frame's `settings` carry it). The press is `{ Action: 'Tuner' }`. */
  | { SetTuner: boolean }
  /** A unit's bypass, outright (unit contract §2). A command naming an id that is not seated is dropped. */
  | { SetUnitBypass: [UnitId, boolean] }
  /** A built-in unit's parameter, clamped as the unit clamps it; one of another kind is dropped. */
  | { SetUnitParam: [UnitId, UnitParamId, number] };

/** Whether `c` is a `Toggle.Units` action (pressed or `ActionOn`): one of `isUnitCommand`'s. */
export function isKindToggle(c: EngineCommand): boolean {
  if (typeof c !== 'object') return false;
  const action = 'Action' in c ? c.Action : 'ActionOn' in c ? c.ActionOn[1] : null;
  return action !== null && typeof action === 'object' && 'Toggle' in action && typeof action.Toggle === 'object' && 'Units' in action.Toggle;
}

/**
 * A batch command only a chain host takes (unit contract §2): `SetUnitBypass`, `SetUnitParam`, and the
 * actions `ToggleUnit` and `Toggle.Units` (pressed or `ActionOn`). The native host takes these when the
 * DEV flag `lf.chainNative` is on (`host.tauri.ts`). Wherever `ChainHost.available` is false, the outbox
 * drops them before queuing (`src/platform/index.ts`) and `host.tauri.ts`'s `input_send` refuses a batch
 * that carries one.
 */
export function isUnitCommand(c: EngineCommand): boolean {
  if (typeof c !== 'object') return false;
  if ('SetUnitBypass' in c || 'SetUnitParam' in c) return true;
  if (isKindToggle(c)) return true;
  const action = 'Action' in c ? c.Action : 'ActionOn' in c ? c.ActionOn[1] : null;
  return action !== null && typeof action === 'object' && 'ToggleUnit' in action;
}

/** Rust `engine_io::DeviceRequest`: what `engine_open` opens (or switches to). The input picks are each
 * plugin slot's (`inputChannels`, `InputPick`s), or one channel for both (`inputChannel`, from before the
 * per-slot pick); 0-based, null = auto (input 2 on a device with two or more). */
export type DeviceRequest = {
  backend: AudioBackend;
  /** WASAPI capture / render endpoint id; null = the default. ASIO ignores both (the cached driver). */
  input: string | null;
  output: string | null;
  /** Frames per device callback; null = the driver's default. */
  buffer: number | null;
  /** The engine's rate, 44100 or 48000; null = the device's own. ASIO runs it when the driver can, else
   * its own; WASAPI runs the endpoint's own (`DeviceStatus.sampleRate` says what runs). A request
   * without it asks for the device's own. */
  sampleRate: number | null;
} & ({ inputChannels: [InputPick, InputPick] } | { inputChannel: number | null });

/** Rust `engine_io::DeviceStatus`: the device that runs. */
export interface DeviceStatus {
  backend: AudioBackend;
  sampleRate: number;
  block: number;
  inputName: string;
  outputName: string;
  /** Input plus output latency the driver reports, and its input side (frames). */
  alignFrames: Frame;
  inputFrames: Frame;
  /** False when WASAPI opened output only (no capture device, or its stream failed): the engine's
   * input is silence. Always true on ASIO. */
  inputOpen: boolean;
  /** JACK xrun callbacks and missing device-clock frames since this device opened. */
  xruns?: number;
  missingFrames?: number;
  /** What each plugin slot reads (0-based): its pick, or auto (input 2 on a device with two or more,
   * mono) where it has none or the device lacks it, either side of a pair. The native engine always
   * sends it; a scripted probe frame may leave it out. */
  inputChannels?: [ReadPick, ReadPick];
  /** The pick each slot's read answers (`null` auto): the running request's, kept where the device lacks
   * it. A read that differs from it is a fallback; a request that differs from the pick just asked is a
   * switch the status has not caught up with. The native engine always sends it; a scripted probe frame
   * may leave it out. */
  inputRequests?: [InputPick, InputPick];
}

/** Rust `lf_engine::LaneInfo` (the TS `TrackPublic`). */
export interface LaneInfo {
  state: LaneState;
  length: Frame;
  armed: boolean;
  autoArmed: boolean;
  canUndo: boolean;
  canReverse: boolean;
  reversed: boolean;
  /** A pending stop: at the loop end (END STOP), or where a fade ends. */
  stopAt: Frame | null;
  /** FADE: the lane fades out and stops at `stopAt`. */
  fading: boolean;
  retakePass: number;
  /** CLEAR is armed on this lane: its next CLEAR press clears it. The engine's own arm, which every hand
   * shares (the lane's CLR, the key, a pedal); it drops it on the window's end, any other looper press
   * and a device stop. The native engine always sends it; a scripted probe frame may leave it out. */
  clearArmed: boolean;
  /** The lane is in the take chain (`SetChain`): set while EMPTY, kept while its chain take records,
   * dropped by its commit or a CLEAR. The native engine always sends it; a scripted probe frame may leave
   * it out. */
  chained: boolean;
  /** The EMPTY lane an approved RETAKE hands the recording to once its pass has finished; false as soon
   * as that no longer holds. The native engine always sends it; a scripted probe frame may leave it out. */
  next: boolean;
}

/** Rust `lf_engine::Event`, decoded to a `type`-tagged union. */
export type EngineEvent =
  | { type: 'Lane'; frame: Frame; lane: number; info: LaneInfo }
  /** The master loop length (0 = none), the tempo, the meter and their lock (they lock together). */
  | { type: 'Transport'; frame: Frame; master: Frame; bpm: number; meter: TimeSignature; locked: boolean }
  /** A counted beat (`meter.beats` a bar; the pulses between a compound meter's beats click with no
   * event): `beatInBar` counts beats from 0, `countLeft` the count-in's beats still to come. */
  | { type: 'Beat'; frame: Frame; beatInBar: number; countLeft: number; clicked: boolean }
  | { type: 'Selected'; frame: Frame; lane: number }
  | { type: 'Refused'; frame: Frame; lane: number; reason: Refusal }
  | { type: 'TakeRejected'; frame: Frame; lane: number; overdub: boolean }
  | { type: 'PassDropped'; frame: Frame; lane: number; pass: number }
  /** COPY into `to` is done; `feedback` is the DUB FEEDBACK the engine copied (the source's may have moved
   * since). */
  | { type: 'Copied'; frame: Frame; from: number; to: number; feedback: number }
  /** The engine cleared the lane (CLEAR, a pedal's confirmed CLEAR, every lane on CLEAR ALL): its volume,
   * mute and FX are back to their defaults. Before the lane's Lane event in the same frame. */
  | { type: 'Cleared'; frame: Frame; lane: number }
  /** The engine's MUTE toggle (a pedal's, the MUTE button's) switched the lane's mute; the lane's `Mix`
   * follows, and the UI reads the mute from that. */
  | { type: 'Muted'; frame: Frame; lane: number; on: boolean }
  /** The lane's mix as the engine applied it, sent when it differs from the last one delivered (each
   * lane once from a new engine); a reset frame carries the last one the host read, per lane. The FX params
   * crossed as f32, so a value sent with more than seven significant digits comes back rounded. */
  | { type: 'Mix'; frame: Frame; lane: number; mix: LaneMix }
  /** A toggled setting's value as the engine applies it: after an accepted `Toggle`, and whenever it differs
   * from the last one delivered (a setter changed it; a full ring delayed it). The UI shows the setting from
   * it; a reset frame's settings carry the value the host last read. */
  | { type: 'Toggled'; frame: Frame; toggle: EngineToggle; on: boolean }
  /** The tuner's state, on every change whatever caused it (a press, `SetTuner`, a take starting, a
   * stopped device); a reset frame carries it while the tuner is on. The UI shows the tuner exactly while
   * the last one said on (invariant 3). Not a `Toggled`: the engine closes it on its own. */
  | { type: 'Tuner'; frame: Frame; on: boolean };

/** Rust `engine_io::DeviceEvent`, decoded to a `type`-tagged union. */
export type DeviceEvent =
  | { type: 'Lost'; backend: AudioBackend; reason: string }
  | { type: 'Recovered'; status: DeviceStatus }
  | { type: 'Fallback'; status: DeviceStatus }
  | { type: 'ShareLost'; reason: string }
  | { type: 'EngineFaulted' }
  /** A loss's fallback rebuilt the engine at `to` Hz, not its `from`, whether or not that device then
   * started: the loops left with the old engine. `device` is the lost one. */
  | { type: 'LoopsDropped'; device: string; from: number; to: number };

/**
 * Rust `engine_io::OpenError`: why `engine_open` did not open. A refusal: `device` runs at `to` Hz while
 * the engine, at `from` Hz, holds audio, so a switch would drop the loops (open again with `force` once the
 * player confirms). A failure: the open's text.
 */
export type OpenError = { type: 'RateChange'; device: string; from: number; to: number } | { type: 'Failed'; text: string };

/**
 * Where the playhead comes from: the callback rendering device frame `frame` entered at Unix time
 * `atMs`, the device runs `rate` frames a second, and loop position 0 plays at `grid + k * master` (the
 * looper's grid anchor). The player hears a frame the output latency after it renders
 * (`DeviceStatus.alignFrames - inputFrames`).
 */
export interface ClockAnchor {
  frame: Frame;
  atMs: number;
  rate: number;
  grid: Frame;
}

/** The input since the last frame, per plugin slot (its pick, before any plugin): each side's linear peak
 * (`[left, right]`, a mono pick's twice), and whether a sample on either reached full scale. The slot's
 * meter shows the louder side. A scripted frame may give a slot one number: its peak on both sides. */
export interface Meter {
  peak: [[number, number], [number, number]];
  clip: [boolean, boolean];
  /** Record tap peak, or linked 4 ms RMS with AUTO on. */
  record: number;
}

/**
 * Changed waveform bins of one lane: bins `[start, start + min.length)` of 1024 frames each (the web
 * looper's `PEAK_FRAMES`), from loop position 0 (a take's first frame while it records), in the order
 * they play (a reversed lane reversed). `count` is the lane's valid bin total after this update
 * (0 = cleared).
 */
export interface PeakUpdate {
  lane: number;
  start: number;
  count: number;
  min: number[];
  max: number[];
}

/**
 * Live scope columns since the last frame, sent only while the UI asked for them (`SetScope`). A
 * column is `bin` frames of sound: `min[s][k]` and `max[s][k]` are column `k` of source `s`, in
 * `SCOPE_SOURCES` order. `frame` is the device frame the first column covers and each later column
 * starts `bin` frames after the one before it, so the draw places a column by its own frame. Every
 * array holds the same number of columns.
 */
export interface ScopeUpdate {
  frame: Frame;
  bin: number;
  /** Columns were lost before this batch (a full ring, a device-frame skip, a held feed, a new
   * engine): the UI drops the trace it holds instead of splicing this batch onto it. */
  gap: boolean;
  min: number[][];
  max: number[][];
}

/**
 * One tuner reading (Rust `TunerUpdate`), the host's pitch detector over the inputs while the
 * tuner is on, about 20 to 25 a second: `hz` the pitch (to 3 decimals), null when the window had none;
 * `level` the window's RMS in dBFS (to 1 decimal), at most 0, floor -120.
 */
export interface TunerUpdate {
  hz: number | null;
  level: number;
}

/** One `engine_feed` message. */
export interface FeedFrame {
  seq: number;
  /** The first frame after a subscribe or a new engine: the UI replaces its state with this one. */
  reset: boolean;
  /** Reset frames only: the engine this state is of. A new engine has another number, and a snapshot names
   * the one it was read from. */
  engine?: number;
  /** Ordered missed events and changed peaks after a hold or withhold, without replacing the view. */
  catchUp: boolean;
  /** Reset frames only: the settings the engine remembers, in replay order, as the UI sent them; a
   * lane's mix as the engine last applied it (its `Mix`, also among the reset's events), or as sent
   * while no engine has reported the lane yet. A setting missing from it is at the engine's default. */
  settings?: EngineCommand[];
  /** Each plugin slot's live flag (GO LIVE) as the engine applied it: on a reset frame and when it
   * changed; absent = unchanged. The UI shows GO LIVE from it (invariant 3). */
  live?: [boolean, boolean];
  events: EngineEvent[];
  device: DeviceEvent[];
  /** Absent = unchanged; null = no device runs; else the device that runs now. */
  status?: DeviceStatus | null;
  anchor: ClockAnchor | null;
  meter: Meter | null;
  peaks: PeakUpdate[];
  /** null: this frame carries no scope columns (the stage view is closed, or none finished since the
   * last frame). The wire leaves the field out then; a decoded frame always has it. */
  scope: ScopeUpdate | null;
  /** null: this frame carries no tuner reading (the tuner is off, or the tick produced none; always in a
   * reset frame). The wire leaves the field out then; a decoded frame always has it. */
  tuner: TunerUpdate | null;
  /** Each slot's chain as applied (unit contract §2): on a reset frame and on change; absent = unchanged. */
  chains?: [ChainState, ChainState];
  /** One meter per metered unit since the last frame (unit contract §2); absent = none. */
  unitMeters?: UnitMeter[];
}

// ── Decoders ───────────────────────────────────────────────────────────────────────────────────────

const lane = (v: unknown, what: string) => int(v, what, 0, ENGINE_LANES - 1);

/** The offered meter `num/den`, or a throw. */
function offeredMeter(num: unknown, den: unknown, what: string): TimeSignature {
  const n = int(num, `${what}.num`, 1, 255);
  const d = int(den, `${what}.den`, 1, 255);
  return TIME_SIGNATURES.find((m) => m.num === n && m.den === d) ?? fail(`${what} ${n}/${d} is not an offered meter`, { num, den });
}

/** A meter as `Transport` and a session header carry it: `{num, den, beats}`, `beats` as this build counts
 * it (one counted otherwise is refused, never read another way). */
function decodeTimeSignature(v: unknown, what: string): TimeSignature {
  const o = obj(v, what);
  const extra = Object.keys(o).filter((k) => !['num', 'den', 'beats'].includes(k));
  if (extra.length > 0) fail(`${what} has unknown fields`, extra);
  const meter = offeredMeter(o.num, o.den, what);
  const beats = int(o.beats, `${what}.beats`);
  if (beats !== meter.beats) fail(`${what} ${meter.num}/${meter.den} counted in ${beats} beats a bar: this build counts it in ${meter.beats}`, v);
  return meter;
}

/** A `Toggle`: a unit toggle's name, `{"Send": key}`, `{"Live": slot}` or `{"Units": kind}`. */
function decodeToggle(v: unknown, what: string): EngineToggle {
  const [name, send] = tagged(v, what);
  if (name === 'Send') oneOf(send, INPUT_SENDS, `${what}.Send`);
  else if (name === 'Live') slot(send, `${what}.Live`);
  else if (name === 'Units') oneOf(send, UNIT_EFFECT_KINDS, `${what}.Units`);
  else if (send !== undefined) fail(`${what} ${name} is a unit variant`, v);
  else oneOf(name, UNIT_TOGGLES, what);
  return v as EngineToggle;
}

/** An `Action`: a unit action's name, `{"Hold": control}` / `{"Release": control}` (a u8),
 * `{"Toggle": toggle}` or `{"ToggleUnit": unit}`. */
function decodeAction(v: unknown, what: string): EngineAction {
  const [name, control] = tagged(v, what);
  if (name === 'Hold' || name === 'Release') int(control, `${what}.${name}`, 0, 255);
  else if (name === 'Toggle') decodeToggle(control, `${what}.Toggle`);
  else if (name === 'ToggleUnit') unitId(control, `${what}.ToggleUnit`);
  else if (control !== undefined) fail(`${what} ${name} is a unit variant`, v);
  else oneOf(name, ACTIONS, what);
  return v as EngineAction;
}
const slot = (v: unknown, what: string) => int(v, what, 0, ENGINE_SLOTS - 1);
/** A unit id: a non-zero u32. */
const unitId = (v: unknown, what: string): UnitId => int(v, what, 1, 0xffff_ffff);

/** A `NoteTarget`: `{"Builtin": id}`, `{"Slot": slot}` or `"Off"`. */
export function decodeNoteTarget(v: unknown, what: string): NoteTarget {
  const [target, payload] = tagged(v, what);
  if (target === 'Builtin') oneOf(payload, INSTRUMENTS, `${what}.Builtin`);
  else if (target === 'Slot') slot(payload, `${what}.Slot`);
  else if (target !== 'Off' || payload !== undefined) fail(`unknown ${what} variant`, v);
  return v as NoteTarget;
}
const frame = (v: unknown, what: string) => int(v, what, Number.MIN_SAFE_INTEGER);

function decodeLaneInfo(v: unknown): LaneInfo {
  const o = obj(v, 'LaneInfo');
  return {
    state: oneOf(o.state, LANE_STATES, 'LaneInfo.state'),
    length: int(o.length, 'LaneInfo.length'),
    armed: bool(o.armed, 'LaneInfo.armed'),
    autoArmed: bool(o.autoArmed, 'LaneInfo.autoArmed'),
    canUndo: bool(o.canUndo, 'LaneInfo.canUndo'),
    canReverse: bool(o.canReverse, 'LaneInfo.canReverse'),
    reversed: bool(o.reversed, 'LaneInfo.reversed'),
    stopAt: o.stopAt === null ? null : frame(o.stopAt, 'LaneInfo.stopAt'),
    fading: bool(o.fading, 'LaneInfo.fading'),
    retakePass: int(o.retakePass, 'LaneInfo.retakePass'),
    clearArmed: o.clearArmed === undefined ? false : bool(o.clearArmed, 'LaneInfo.clearArmed'),
    chained: o.chained === undefined ? false : bool(o.chained, 'LaneInfo.chained'),
    next: o.next === undefined ? false : bool(o.next, 'LaneInfo.next'),
  };
}

export function decodeEvent(raw: unknown): EngineEvent {
  const [name, payload] = tagged(raw, 'Event');
  const o = obj(payload, `Event.${name}`);
  const at = frame(o.frame, `${name}.frame`);
  switch (name) {
    case 'Lane':
      return { type: 'Lane', frame: at, lane: lane(o.lane, 'Lane.lane'), info: decodeLaneInfo(o.info) };
    case 'Transport':
      return {
        type: 'Transport',
        frame: at,
        master: int(o.master, 'Transport.master'),
        bpm: int(o.bpm, 'Transport.bpm'),
        // The engine always sends it; a scripted probe frame from before meters may leave it out.
        meter: o.meter === undefined ? FOUR_FOUR : decodeTimeSignature(o.meter, 'Transport.meter'),
        locked: bool(o.locked, 'Transport.locked'),
      };
    case 'Beat':
      return {
        type: 'Beat',
        frame: at,
        beatInBar: int(o.beatInBar, 'Beat.beatInBar', 0, 255),
        countLeft: int(o.countLeft, 'Beat.countLeft', 0, 255),
        clicked: bool(o.clicked, 'Beat.clicked'),
      };
    case 'Selected':
      return { type: 'Selected', frame: at, lane: lane(o.lane, 'Selected.lane') };
    case 'Refused':
      return { type: 'Refused', frame: at, lane: lane(o.lane, 'Refused.lane'), reason: oneOf(o.reason, REFUSALS, 'Refused.reason') };
    case 'TakeRejected':
      return { type: 'TakeRejected', frame: at, lane: lane(o.lane, 'TakeRejected.lane'), overdub: bool(o.overdub, 'TakeRejected.overdub') };
    case 'PassDropped':
      return { type: 'PassDropped', frame: at, lane: lane(o.lane, 'PassDropped.lane'), pass: int(o.pass, 'PassDropped.pass') };
    case 'Copied':
      return {
        type: 'Copied',
        frame: at,
        from: lane(o.from, 'Copied.from'),
        to: lane(o.to, 'Copied.to'),
        feedback: num(o.feedback, 'Copied.feedback'),
      };
    case 'Cleared':
      return { type: 'Cleared', frame: at, lane: lane(o.lane, 'Cleared.lane') };
    case 'Muted':
      return { type: 'Muted', frame: at, lane: lane(o.lane, 'Muted.lane'), on: bool(o.on, 'Muted.on') };
    case 'Mix':
      return { type: 'Mix', frame: at, lane: lane(o.lane, 'Mix.lane'), mix: decodeLaneMix(o.mix, 'Mix.mix') };
    case 'Toggled':
      return { type: 'Toggled', frame: at, toggle: decodeToggle(o.toggle, 'Toggled.toggle'), on: bool(o.on, 'Toggled.on') };
    case 'Tuner':
      return { type: 'Tuner', frame: at, on: bool(o.on, 'Tuner.on') };
    default:
      return fail('unknown Event variant', raw);
  }
}

export function decodeDeviceStatus(raw: unknown): DeviceStatus {
  const o = obj(raw, 'DeviceStatus');
  return {
    backend: oneOf(o.backend, BACKENDS, 'DeviceStatus.backend'),
    sampleRate: int(o.sampleRate, 'DeviceStatus.sampleRate', 1),
    block: int(o.block, 'DeviceStatus.block'),
    inputName: str(o.inputName, 'DeviceStatus.inputName'),
    outputName: str(o.outputName, 'DeviceStatus.outputName'),
    alignFrames: int(o.alignFrames, 'DeviceStatus.alignFrames'),
    inputFrames: int(o.inputFrames, 'DeviceStatus.inputFrames'),
    inputOpen: bool(o.inputOpen, 'DeviceStatus.inputOpen'),
    ...(o.xruns === undefined ? {} : { xruns: int(o.xruns, 'DeviceStatus.xruns') }),
    ...(o.missingFrames === undefined ? {} : { missingFrames: int(o.missingFrames, 'DeviceStatus.missingFrames') }),
    ...(o.inputChannels === undefined ? {} : { inputChannels: slotChannels(o.inputChannels) }),
    ...(o.inputRequests === undefined ? {} : { inputRequests: slotRequests(o.inputRequests) }),
  };
}

function slotRequests(v: unknown): [InputPick, InputPick] {
  const [a, b] = array(v, 'DeviceStatus.inputRequests', ENGINE_SLOTS);
  const pick = (p: unknown, what: string): InputPick => nullable(p, (q) => readPick(q, what));
  return [pick(a, 'DeviceStatus.inputRequests[0]'), pick(b, 'DeviceStatus.inputRequests[1]')];
}

function slotChannels(v: unknown): [ReadPick, ReadPick] {
  const [a, b] = array(v, 'DeviceStatus.inputChannels', ENGINE_SLOTS);
  return [readPick(a, 'DeviceStatus.inputChannels[0]'), readPick(b, 'DeviceStatus.inputChannels[1]')];
}

/** One slot's meter peak: `[left, right]`, or a scripted frame's one number for both sides. */
function slotPeak(v: unknown, what: string): [number, number] {
  if (!Array.isArray(v)) {
    const p = num(v, what);
    return [p, p];
  }
  const [l, r] = array(v, what, 2);
  return [num(l, `${what}[0]`), num(r, `${what}[1]`)];
}

export function decodeDeviceEvent(raw: unknown): DeviceEvent {
  const [name, payload] = tagged(raw, 'DeviceEvent');
  switch (name) {
    case 'Lost': {
      const o = obj(payload, 'DeviceEvent.Lost');
      return { type: 'Lost', backend: oneOf(o.backend, BACKENDS, 'Lost.backend'), reason: str(o.reason, 'Lost.reason') };
    }
    case 'Recovered':
      return { type: 'Recovered', status: decodeDeviceStatus(payload) };
    case 'Fallback':
      return { type: 'Fallback', status: decodeDeviceStatus(payload) };
    case 'ShareLost':
      return { type: 'ShareLost', reason: str(obj(payload, 'DeviceEvent.ShareLost').reason, 'ShareLost.reason') };
    case 'EngineFaulted':
      if (payload !== undefined) fail('EngineFaulted is a unit variant', raw);
      return { type: 'EngineFaulted' };
    case 'LoopsDropped': {
      const o = obj(payload, 'DeviceEvent.LoopsDropped');
      return { type: 'LoopsDropped', ...rateChange(o, 'LoopsDropped') };
    }
    default:
      return fail('unknown DeviceEvent variant', raw);
  }
}

function rateChange(o: Obj, what: string): { device: string; from: number; to: number } {
  return { device: str(o.device, `${what}.device`), from: int(o.from, `${what}.from`, 1), to: int(o.to, `${what}.to`, 1) };
}

/** What an `engine_open` rejection holds: a refusal object, or a failure's text (anything else is read as
 * its text, so an IPC error never masks as a refusal). */
export function decodeOpenError(raw: unknown): OpenError {
  if (typeof raw === 'object' && raw !== null && 'RateChange' in raw) {
    return { type: 'RateChange', ...rateChange(obj((raw as Obj).RateChange, 'OpenError.RateChange'), 'RateChange') };
  }
  return { type: 'Failed', text: raw instanceof Error ? raw.message : String(raw) };
}

function decodePeaks(raw: unknown): PeakUpdate {
  const o = obj(raw, 'peaks[]');
  const min = array(o.min, 'peaks.min').map((v) => num(v, 'peaks.min[]'));
  const max = array(o.max, 'peaks.max', min.length).map((v) => num(v, 'peaks.max[]'));
  const update: PeakUpdate = {
    lane: lane(o.lane, 'peaks.lane'),
    start: int(o.start, 'peaks.start'),
    count: int(o.count, 'peaks.count'),
    min,
    max,
  };
  if (update.start + min.length > update.count) fail('peaks bins must end within count', raw);
  return update;
}

/** One scope batch: one array per source, every array the same number of columns. */
function decodeScope(raw: unknown): ScopeUpdate {
  const o = obj(raw, 'feed.scope');
  const outer = (v: unknown, what: string) => array(v, what, SCOPE_SOURCES);
  // Every array holds the same columns as the first source's: a batch that disagrees is refused, not
  // drawn short.
  const columns = array(outer(o.min, 'scope.min')[0], 'scope.min[0]').length;
  // One label per source, never one per sample: a batch carries up to 7 × 2 × 64 values, and this
  // decode runs on the thread that draws (as `decodePeaks`, which labels with a constant).
  const source = (v: unknown, what: string) => {
    const sample = `${what}[]`;
    return array(v, what, columns).map((x) => num(x, sample));
  };
  return {
    frame: frame(o.frame, 'scope.frame'),
    bin: int(o.bin, 'scope.bin', 1),
    gap: bool(o.gap, 'scope.gap'),
    min: outer(o.min, 'scope.min').map((v, s) => source(v, `scope.min[${s}]`)),
    max: outer(o.max, 'scope.max').map((v, s) => source(v, `scope.max[${s}]`)),
  };
}

/** The floor of a tuner reading's level (dBFS): the host sends nothing quieter. */
const TUNER_FLOOR_DB = -120;

/** One tuner reading: a pitch above 0 Hz or null, a finite level at or above -120 dBFS. No ceiling: the
 * host only floors it, and an over-range input reads above 0. */
function decodeTuner(raw: unknown): TunerUpdate {
  const o = obj(raw, 'feed.tuner');
  const hz = o.hz === null ? null : num(o.hz, 'tuner.hz');
  if (hz !== null && hz <= 0) fail('tuner.hz must be above 0 or null', o.hz);
  const level = num(o.level, 'tuner.level');
  if (level < TUNER_FLOOR_DB) fail(`tuner.level must be at or above ${TUNER_FLOOR_DB} dBFS`, o.level);
  return { hz, level };
}

export function decodeFeedFrame(raw: unknown): FeedFrame {
  const o = obj(raw, 'feed frame');
  const device = o.device === undefined || o.device === null ? [] : Array.isArray(o.device) ? o.device : [o.device];
  const out: FeedFrame = {
    seq: int(o.seq, 'feed.seq'),
    reset: bool(o.reset, 'feed.reset'),
    catchUp: o.catchUp === undefined ? false : bool(o.catchUp, 'feed.catchUp'),
    events: array(o.events, 'feed.events').map(decodeEvent),
    device: device.map(decodeDeviceEvent),
    anchor: nullable(o.anchor, (v) => {
      const a = obj(v, 'feed.anchor');
      return {
        frame: frame(a.frame, 'anchor.frame'),
        atMs: num(a.atMs, 'anchor.atMs'),
        rate: num(a.rate, 'anchor.rate'),
        grid: frame(a.grid, 'anchor.grid'),
      };
    }),
    meter: nullable(o.meter, (v) => {
      const m = obj(v, 'feed.meter');
      const [p0, p1] = array(m.peak, 'meter.peak', ENGINE_SLOTS);
      const [c0, c1] = array(m.clip, 'meter.clip', ENGINE_SLOTS);
      return {
        peak: [slotPeak(p0, 'meter.peak[0]'), slotPeak(p1, 'meter.peak[1]')],
        clip: [bool(c0, 'meter.clip[0]'), bool(c1, 'meter.clip[1]')],
        record: m.record === undefined ? 0 : num(m.record, 'meter.record'),
      };
    }),
    peaks: o.peaks === undefined || o.peaks === null ? [] : array(o.peaks, 'feed.peaks').map(decodePeaks),
    // Absent on the wire unless the stage view asked for columns and some finished.
    scope: o.scope === undefined || o.scope === null ? null : decodeScope(o.scope),
    // Absent on the wire unless the tuner is on and the host's detector read a window this tick.
    tuner: o.tuner === undefined || o.tuner === null ? null : decodeTuner(o.tuner),
  };
  if (o.engine !== undefined) out.engine = int(o.engine, 'feed.engine');
  if ('status' in o) out.status = o.status === null ? null : decodeDeviceStatus(o.status);
  if (o.settings !== undefined) out.settings = array(o.settings, 'feed.settings').map(decodeCommand);
  if (o.live !== undefined) {
    const [l0, l1] = array(o.live, 'feed.live', ENGINE_SLOTS);
    out.live = [bool(l0, 'feed.live[0]'), bool(l1, 'feed.live[1]')];
  }
  if (o.chains !== undefined) {
    const [c0, c1] = array(o.chains, 'feed.chains', ENGINE_SLOTS);
    out.chains = [decodeChainState(c0, 'feed.chains[0]'), decodeChainState(c1, 'feed.chains[1]')];
  }
  if (o.unitMeters !== undefined) out.unitMeters = array(o.unitMeters, 'feed.unitMeters').map(decodeUnitMeter);
  return out;
}

/** A built-in unit's params: each key a `UnitParamId`, each value a finite number. */
function decodeUnitParams(v: unknown, what: string): Partial<Record<UnitParamId, number>> {
  const o = obj(v, what);
  const params: Partial<Record<UnitParamId, number>> = {};
  for (const [k, x] of Object.entries(o)) params[oneOf(k, UNIT_PARAMS, `${what} key`)] = num(x, `${what}.${k}`);
  return params;
}

function decodeUnitState(v: unknown, what: string): UnitState {
  const o = obj(v, what);
  const kind = oneOf(o.kind, UNIT_KINDS, `${what}.kind`);
  const common = {
    id: unitId(o.id, `${what}.id`),
    bypass: o.bypass === undefined ? false : bool(o.bypass, `${what}.bypass`),
    source: bool(o.source, `${what}.source`),
    name: str(o.name, `${what}.name`),
    latency: int(o.latency, `${what}.latency`),
    state: oneOf(o.state, UNIT_STATES, `${what}.state`),
    ...(o.error === undefined ? {} : { error: str(o.error, `${what}.error`) }),
    ...(o.parked === undefined ? {} : { parked: bool(o.parked, `${what}.parked`) }),
    ...(o.held === undefined ? {} : { held: bool(o.held, `${what}.held`) }),
    ...(o.reloading === undefined ? {} : { reloading: bool(o.reloading, `${what}.reloading`) }),
  };
  if (kind === 'plugin') {
    const p = obj(o.plugin, `${what}.plugin`);
    const plugin = {
      format: oneOf(p.format, PLUGIN_FORMATS, `${what}.plugin.format`),
      path: str(p.path, `${what}.plugin.path`),
      id: str(p.id, `${what}.plugin.id`),
    };
    return { ...common, kind, plugin };
  }
  return { ...common, kind, ...(o.params === undefined ? {} : { params: decodeUnitParams(o.params, `${what}.params`) }) };
}

function decodeChainState(v: unknown, what: string): ChainState {
  const o = obj(v, what);
  const units = array(o.units, `${what}.units`).map((u, k) => decodeUnitState(u, `${what}.units[${k}]`));
  // Unit contract §4: at most `MAX_UNITS` units, plus the one install in flight that resolves at activation
  // as the source replacing the seated one (its plate shows `loading` beside the eight it may replace).
  if (units.length > MAX_UNITS + 1) fail(`${what}.units holds at most ${MAX_UNITS} and one install`, units.length);
  return { units, latency: int(o.latency, `${what}.latency`), held: bool(o.held, `${what}.held`) };
}

function decodeBandMeter(v: unknown, what: string): BandMeter {
  const o = obj(v, what);
  return {
    gain: num(o.gain, `${what}.gain`),
    gainMin: num(o.gainMin, `${what}.gainMin`),
    gainMax: num(o.gainMax, `${what}.gainMax`),
    level: num(o.level, `${what}.level`),
    levelPeak: num(o.levelPeak, `${what}.levelPeak`),
  };
}

function decodeUnitMeter(v: unknown): UnitMeter {
  const o = obj(v, 'UnitMeter');
  const [l, r] = array(o.out, 'UnitMeter.out', 2);
  const meter: UnitMeter = { unit: unitId(o.unit, 'UnitMeter.unit'), out: [num(l, 'UnitMeter.out[0]'), num(r, 'UnitMeter.out[1]')] };
  if (o.bands !== undefined) {
    const [lo, mid, hi] = array(o.bands, 'UnitMeter.bands', 3);
    meter.bands = [decodeBandMeter(lo, 'UnitMeter.bands[0]'), decodeBandMeter(mid, 'UnitMeter.bands[1]'), decodeBandMeter(hi, 'UnitMeter.bands[2]')];
  }
  return meter;
}

// ── Command and request validators (the fixture guard; the UI builds these values typed) ────────────

const UNIT_COMMANDS = ['PlayAll', 'StopAll', 'ClearAll', 'AllNotesOff', 'Press'] as const;
const LANE_COMMANDS = ['RecDub', 'PlayStop', 'Stop', 'Undo', 'Reverse', 'Copy', 'CopyWide', 'Clear', 'SelectTrack'] as const;
const BOOL_COMMANDS = ['SetMetronome', 'SetMasterMute', 'SetLoopEndStop', 'SetFixedLength', 'SetRetake', 'SetAutoRecord', 'SetScope', 'SetTuner'] as const;
const NUMBER_COMMANDS = [
  'SetBpm',
  'SetClickVolume',
  'SetMasterVolume',
  'SetFixedBars',
  'SetAutoSensitivity',
  'PitchBend',
  'Modulation',
] as const;

/**
 * Check that `raw` is a `Command` the Rust side reads; returns it typed. Throws otherwise. For the
 * fixture guard (the UI builds commands typed).
 * @public
 */
export function decodeCommand(raw: unknown): EngineCommand {
  const [name, p] = tagged(raw, 'Command');
  const pair = (what: string) => array(p, `${name} ${what}`, 2);
  if ((UNIT_COMMANDS as readonly string[]).includes(name)) {
    if (p !== undefined) fail(`${name} is a unit variant`, raw);
  } else if ((LANE_COMMANDS as readonly string[]).includes(name)) {
    lane(p, name);
  } else if ((BOOL_COMMANDS as readonly string[]).includes(name)) {
    bool(p, name);
  } else if ((NUMBER_COMMANDS as readonly string[]).includes(name)) {
    num(p, name);
  } else {
    switch (name) {
      case 'Action':
        decodeAction(p, 'Action');
        break;
      case 'ActionOn': {
        const [l, a] = pair('(lane, action)');
        lane(l, 'ActionOn.lane');
        decodeAction(a, 'ActionOn.action');
        break;
      }
      case 'SetVolume': {
        const [l, v] = pair('(lane, volume)');
        lane(l, 'SetVolume.lane');
        num(v, 'SetVolume.volume');
        break;
      }
      case 'Trim': {
        const [l, bars] = pair('(lane, bars)');
        lane(l, 'Trim.lane');
        int(bars, 'Trim.bars', 1);
        break;
      }
      case 'SetFadeBars':
        int(p, 'SetFadeBars', 1);
        break;
      case 'SetMeter': {
        const [n, d] = pair('(num, den)');
        offeredMeter(n, d, 'SetMeter');
        break;
      }
      case 'SetDubFeedback': {
        const [l, v] = pair('(lane, feedback)');
        lane(l, 'SetDubFeedback.lane');
        num(v, 'SetDubFeedback.feedback');
        break;
      }
      case 'SetPan': {
        const [l, v] = pair('(lane, pan)');
        lane(l, 'SetPan.lane');
        num(v, 'SetPan.pan');
        break;
      }
      case 'SetMute': {
        const [l, v] = pair('(lane, muted)');
        lane(l, 'SetMute.lane');
        bool(v, 'SetMute.muted');
        break;
      }
      case 'SetChain': {
        const [l, v] = pair('(lane, on)');
        lane(l, 'SetChain.lane');
        bool(v, 'SetChain.on');
        break;
      }
      case 'SetFxParam': {
        const [l, k, v] = array(p, 'SetFxParam (lane, param, value)', 3);
        lane(l, 'SetFxParam.lane');
        oneOf(k, FX_PARAMS, 'SetFxParam.param');
        num(v, 'SetFxParam.value');
        break;
      }
      case 'SetFxBypass': {
        const [l, k, v] = array(p, 'SetFxBypass (lane, kind, bypassed)', 3);
        lane(l, 'SetFxBypass.lane');
        oneOf(k, FX_KINDS, 'SetFxBypass.kind');
        bool(v, 'SetFxBypass.bypassed');
        break;
      }
      case 'SelectInstrument':
        decodeNoteTarget(p, 'NoteTarget');
        break;
      case 'NoteOn': {
        const [n, v] = pair('(note, velocity)');
        int(n, 'NoteOn.note', 0, 127);
        num(v, 'NoteOn.velocity');
        break;
      }
      case 'NoteOff':
        int(p, 'NoteOff.note', 0, 127);
        break;
      case 'SetSlotLive': {
        const [s, v] = pair('(slot, live)');
        slot(s, 'SetSlotLive.slot');
        bool(v, 'SetSlotLive.live');
        break;
      }
      case 'SetSlotGain': {
        const [s, v] = pair('(slot, gain)');
        slot(s, 'SetSlotGain.slot');
        num(v, 'SetSlotGain.gain');
        break;
      }
      case 'SetInstrumentGain': {
        const [i, v] = pair('(instrument, gain)');
        oneOf(i, INSTRUMENTS, 'SetInstrumentGain.instrument');
        num(v, 'SetInstrumentGain.gain');
        break;
      }
      case 'SetInputSend': {
        const [s, v] = pair('(send, on)');
        oneOf(s, INPUT_SENDS, 'SetInputSend.send');
        bool(v, 'SetInputSend.on');
        break;
      }
      case 'SetInputSendParam': {
        const [k, v] = pair('(param, value)');
        oneOf(k, INPUT_SEND_PARAMS, 'SetInputSendParam.param');
        num(v, 'SetInputSendParam.value');
        break;
      }
      case 'SetUnitBypass': {
        const [u, v] = pair('(unit, bypassed)');
        unitId(u, 'SetUnitBypass.unit');
        bool(v, 'SetUnitBypass.bypassed');
        break;
      }
      case 'SetUnitParam': {
        const [u, k, v] = array(p, 'SetUnitParam (unit, param, value)', 3);
        unitId(u, 'SetUnitParam.unit');
        oneOf(k, UNIT_PARAMS, 'SetUnitParam.param');
        num(v, 'SetUnitParam.value');
        break;
      }
      default:
        fail('unknown Command variant', raw);
    }
  }
  return raw as EngineCommand;
}

/**
 * Check that `raw` is a `DeviceRequest`; returns it typed. Throws otherwise. For the fixture guard.
 * @public
 */
export function decodeDeviceRequest(raw: unknown): DeviceRequest {
  const o = obj(raw, 'DeviceRequest');
  const base = {
    backend: oneOf(o.backend, BACKENDS, 'DeviceRequest.backend'),
    input: nullable(o.input, (v) => str(v, 'DeviceRequest.input')),
    output: nullable(o.output, (v) => str(v, 'DeviceRequest.output')),
    buffer: nullable(o.buffer, (v) => int(v, 'DeviceRequest.buffer', 1)),
    // Absent (a request from before the pick): the device's own rate, as the Rust side reads it.
    sampleRate: o.sampleRate === undefined ? null : nullable(o.sampleRate, (v) => int(v, 'DeviceRequest.sampleRate', 1)),
  };
  if (o.inputChannels === undefined) return { ...base, inputChannel: nullable(o.inputChannel, (c) => int(c, 'DeviceRequest.inputChannel', 0, 0xffff_ffff)) };
  const [a, b] = array(o.inputChannels, 'DeviceRequest.inputChannels', ENGINE_SLOTS);
  const pick = (v: unknown, what: string): InputPick => nullable(v, (p) => readPick(p, what));
  return { ...base, inputChannels: [pick(a, 'DeviceRequest.inputChannels[0]'), pick(b, 'DeviceRequest.inputChannels[1]')] };
}

// ── Session bytes (`engine_snapshot` / `engine_load_session`) ───────────────────────────────────────
//
// `[u32 LE headerLen][headerLen bytes of UTF-8 JSON][f32 LE planar PCM]`, no padding: per header track, in
// header order, `channels` blocks of `frames` samples (left, then right). The engine's snapshot writes 2
// for every track; a load writes 2, or 1 for a v1 or v2 session's mono stem, which the engine plays on both
// sides (`docs/unit-contract.md` §8). The PCM is in PLAY order (what is heard from loop
// position 0); `reversed` says the lane plays its recording backwards. A snapshot's track carries its
// lane's `mix` as the engine applied it where the snapshot pinned the loops, in session.json's track
// shape; a load's track carries the mix the engine sets on the frame the loops go in (required). A snapshot asked with the master (an export's) whose render succeeded names it in `master` and
// appends its left block, then its right, `master.frames` samples each, frame 0 at loop position 0,
// rendered with those mixes; one whose render failed carries `masterError` instead
// (`src-tauri/src/engine_io/session.rs` owns the layout).
// PCM moves as whole typed-array copies in the platform's byte order: little-endian on every target.

/** One effect of a lane's mix: session.json's FX shape (`FxState`, `src/ui/state/fx-metadata.ts`). */
export interface WireFxState {
  bypassed: boolean;
  params: Record<string, number>;
}

/** A lane's mix as the engine applied it (lf-engine's `LaneMix`): `fx` the five effects in chain order. */
export interface LaneMix {
  volume: number;
  muted: boolean;
  dubFeedback: number;
  /** -1 (hard left) to 1 (hard right). Absent: the centre, 0 (the engine writes it only off the centre,
   * and reads a mix without it as centred). */
  pan?: number;
  fx: WireFxState[];
}

/** One lane in a snapshot: committed lanes only. */
export interface SnapshotTrack {
  index: number;
  frames: number;
  /** Its PCM blocks: the engine writes 2 (left, right); absent is 1 (the browser fake's scripted
   * snapshot), read as both sides. */
  channels?: 1 | 2;
  reversed: boolean;
  state: 'Playing' | 'Stopped' | 'Overdubbing';
  /** Its mix on the frame the snapshot pinned the loops (not necessarily when it was asked for). */
  mix: LaneMix;
}

/** `engine_snapshot`'s header. */
export interface SnapshotHeader {
  /** The engine it was read from, as the feed's reset frame numbers it (`FeedFrame.engine`). */
  engine: number;
  rate: number;
  masterLengthFrames: number;
  bpm: number;
  /** The master's meter: its bars are `masterLengthFrames / framesPerBar(bpm, rate, meter.beats)`. */
  meter: TimeSignature;
  tracks: SnapshotTrack[];
  /** The wet master's two blocks follow the tracks' (a snapshot asked with the master). */
  master?: { frames: number };
  /** Why a snapshot asked with the master carries none: the render's error. */
  masterError?: string;
}

/** One lane in a load. */
export interface LoadTrack {
  index: number;
  frames: number;
  /** Its PCM blocks: 2 (left, right), or 1 (a mono stem the engine plays on both sides). */
  channels: 1 | 2;
  reversed: boolean;
  state: 'Playing' | 'Stopped';
  /** The lane's mix from the load's frame: its first loaded sample plays at it. */
  mix: LaneMix;
}

/** `engine_load_session`'s header: into an all-empty engine at the device's rate. */
export interface LoadHeader {
  bpm: number;
  /** `bars` count in it; absent: 4/4 (a header from before meters). */
  meter?: TimeSignature;
  bars: number;
  masterLengthFrames: number;
  tracks: LoadTrack[];
}

/** A stereo master's two channels. */
export interface StereoPcm {
  left: Float32Array;
  right: Float32Array;
}

/** A track's `channels`: 1 or 2. */
function channelCount(v: unknown, what: string): 1 | 2 {
  if (v !== 1 && v !== 2) fail(`${what} must be 1 or 2`, v);
  return v;
}

/** A track's PCM blocks: its `channels`, 1 when it names none (a scripted snapshot). */
const trackChannels = (t: { channels?: number }): number => t.channels ?? 1;

/** Pack a header and its PCM blocks (each header track's `channels` blocks, in order: left then right),
 * and a snapshot header's master. */
export function encodeSessionBytes(
  header: LoadHeader | SnapshotHeader,
  pcm: readonly Float32Array[],
  master?: StereoPcm,
): Uint8Array<ArrayBuffer> {
  const frames = header.tracks.flatMap((t) => Array.from({ length: trackChannels(t) }, () => t.frames));
  if (pcm.length !== frames.length) fail('each header track\'s channels in PCM blocks', { channels: frames.length, blocks: pcm.length });
  const masterFrames = 'master' in header && header.master ? header.master.frames : null;
  if ((masterFrames === null) !== (master === undefined)) fail('a master block pair exactly when the header names one', masterFrames);
  const blocks = master ? [...pcm, master.left, master.right] : pcm;
  const json = new TextEncoder().encode(JSON.stringify(header));
  const samples = blocks.reduce((n, block, k) => {
    const want = k < frames.length ? frames[k] : masterFrames;
    if (block.length !== want) fail(`session block ${k} holds ${block.length} samples`, want);
    return n + block.length;
  }, 0);
  const bytes = new Uint8Array(4 + json.length + samples * 4);
  const view = new DataView(bytes.buffer);
  view.setUint32(0, json.length, true);
  bytes.set(json, 4);
  let at = 4 + json.length;
  for (const block of blocks) {
    bytes.set(new Uint8Array(block.buffer, block.byteOffset, block.byteLength), at);
    at += block.byteLength;
  }
  return bytes;
}

/** Split session bytes into their JSON header, the PCM blocks of every header track in order (its
 * `channels`, 1 or 2: absent is 1), and the master's two blocks when the header names one (null
 * otherwise). */
export function splitSessionBytes(buffer: ArrayBuffer): { header: unknown; pcm: Float32Array[]; master: StereoPcm | null } {
  const view = new DataView(buffer);
  if (buffer.byteLength < 4) fail('session bytes too short for a header length', buffer.byteLength);
  const headerLen = view.getUint32(0, true);
  if (4 + headerLen > buffer.byteLength) fail('session header runs past the bytes', { headerLen, bytes: buffer.byteLength });
  const header: unknown = JSON.parse(new TextDecoder().decode(new Uint8Array(buffer, 4, headerLen)));
  const o = obj(header, 'session header');
  const tracks = array(o.tracks, 'session header.tracks');
  let at = 4 + headerLen;
  // The blocks are views of `buffer` where its samples are 4-byte aligned (no copy of a whole session),
  // copies where they are not: the caller hands over a buffer of its own.
  const aligned = at % 4 === 0;
  const block = (frames: number) => {
    if (at + frames * 4 > buffer.byteLength) fail('session PCM runs past the bytes', { at, frames, bytes: buffer.byteLength });
    const out = aligned ? new Float32Array(buffer, at, frames) : new Float32Array(buffer.slice(at, at + frames * 4));
    at += frames * 4;
    return out;
  };
  const pcm = tracks.flatMap((raw) => {
    const t = obj(raw, 'session track');
    const frames = int(t.frames, 'session track.frames');
    const channels = t.channels === undefined ? 1 : channelCount(t.channels, 'session track.channels');
    return Array.from({ length: channels }, () => block(frames));
  });
  let master: StereoPcm | null = null;
  if (o.master !== undefined) {
    const frames = int(obj(o.master, 'session master').frames, 'session master.frames');
    master = { left: block(frames), right: block(frames) };
  }
  if (at !== buffer.byteLength) fail('session bytes carry more than their header lists', { end: at, bytes: buffer.byteLength });
  return { header, pcm, master };
}

/** A lane's mix (a snapshot's or a load's track's, a `Mix` event's): exact fields, `pan` optional (absent
 * is the centre and stays absent), each effect's params by their keys (their ranges: `validateFxStates`,
 * where the UI takes it). */
function decodeLaneMix(raw: unknown, what: string): LaneMix {
  const o = obj(raw, what);
  const extra = Object.keys(o).filter((k) => !['volume', 'muted', 'dubFeedback', 'pan', 'fx'].includes(k));
  if (extra.length > 0) fail(`${what} has unknown fields`, extra);
  const fx = array(o.fx, `${what}.fx`, FX_KINDS.length).map((e, k): WireFxState => {
    const entry = obj(e, `${what}.fx[${k}]`);
    const params = obj(entry.params, `${what}.fx[${k}].params`);
    const keys = FX_KIND_PARAMS[k];
    if (Object.keys(params).length !== keys.length) fail(`${what}.fx[${k}].params must be ${keys.join(', ')}`, params);
    const out: Record<string, number> = {};
    for (const key of keys) out[key] = num(params[key], `${what}.fx[${k}].params.${key}`);
    return { bypassed: bool(entry.bypassed, `${what}.fx[${k}].bypassed`), params: out };
  });
  return {
    volume: num(o.volume, `${what}.volume`),
    muted: bool(o.muted, `${what}.muted`),
    dubFeedback: num(o.dubFeedback, `${what}.dubFeedback`),
    ...(o.pan === undefined ? {} : { pan: num(o.pan, `${what}.pan`) }),
    fx,
  };
}

/** Read `engine_load_session`'s bytes as the engine host does (every track one master long with its
 * mix, at most one track per lane), refusing a field it would ignore. */
export function decodeLoadSession(buffer: ArrayBuffer): { header: LoadHeader; pcm: Float32Array[][] } {
  const { header, pcm, master } = splitSessionBytes(buffer);
  if (master) fail('a load carries no master', header);
  const o = obj(header, 'load header');
  const extra = Object.keys(o).filter((k) => !['bpm', 'meter', 'bars', 'masterLengthFrames', 'tracks'].includes(k));
  if (extra.length > 0) fail('load header has unknown fields', extra);
  const length = int(o.masterLengthFrames, 'load.masterLengthFrames', 1);
  const seen = new Set<number>();
  const tracks = array(o.tracks, 'load.tracks').map((raw): LoadTrack => {
    const t = obj(raw, 'load track');
    const unknown = Object.keys(t).filter((k) => !['index', 'frames', 'channels', 'reversed', 'state', 'mix'].includes(k));
    if (unknown.length > 0) fail('load track has unknown fields', unknown);
    const track: LoadTrack = {
      index: lane(t.index, 'load track.index'),
      frames: int(t.frames, 'load track.frames'),
      channels: channelCount(t.channels, 'load track.channels'),
      reversed: bool(t.reversed, 'load track.reversed'),
      state: oneOf(t.state, ['Playing', 'Stopped'] as const, 'load track.state'),
      mix: decodeLaneMix(t.mix, 'load track.mix'),
    };
    if (track.frames !== length) fail(`load track ${track.index} is not one master long`, track.frames);
    if (seen.has(track.index)) fail(`load track ${track.index} is listed twice`, track.index);
    seen.add(track.index);
    return track;
  });
  const meter = o.meter === undefined ? {} : { meter: decodeTimeSignature(o.meter, 'load.meter') };
  const decoded: LoadHeader = { bpm: int(o.bpm, 'load.bpm', 1), ...meter, bars: int(o.bars, 'load.bars', 1), masterLengthFrames: length, tracks };
  return { header: decoded, pcm: perTrack(tracks, pcm) };
}

/** `blocks` (every track's channels in order) grouped by track. */
function perTrack(tracks: readonly { channels?: number }[], blocks: readonly Float32Array[]): Float32Array[][] {
  let at = 0;
  return tracks.map((t) => blocks.slice(at, (at += trackChannels(t))));
}

/** Read `engine_snapshot`'s bytes: each track's stem as its two sides (a one-channel track's block on
 * both, copied), and the wet master when the snapshot carries one. */
export function decodeSnapshot(buffer: ArrayBuffer): { header: SnapshotHeader; pcm: [Float32Array, Float32Array][]; master: StereoPcm | null } {
  const { header, pcm, master } = splitSessionBytes(buffer);
  const o = obj(header, 'snapshot header');
  const length = int(o.masterLengthFrames, 'snapshot.masterLengthFrames');
  const tracks = array(o.tracks, 'snapshot.tracks').map((raw): SnapshotTrack => {
    const t = obj(raw, 'snapshot track');
    const track: SnapshotTrack = {
      index: lane(t.index, 'snapshot track.index'),
      frames: int(t.frames, 'snapshot track.frames'),
      ...(t.channels === undefined ? {} : { channels: channelCount(t.channels, 'snapshot track.channels') }),
      reversed: bool(t.reversed, 'snapshot track.reversed'),
      state: oneOf(t.state, ['Playing', 'Stopped', 'Overdubbing'] as const, 'snapshot track.state'),
      mix: decodeLaneMix(t.mix, 'snapshot track.mix'),
    };
    if (track.frames !== length) fail(`snapshot track ${track.index} is not one master long`, track.frames);
    return track;
  });
  const decoded: SnapshotHeader = {
    // As the meter below: a scripted snapshot may leave it out, and so may a scripted reset frame.
    engine: o.engine === undefined ? 0 : int(o.engine, 'snapshot.engine'),
    rate: int(o.rate, 'snapshot.rate', 1),
    masterLengthFrames: length,
    bpm: int(o.bpm, 'snapshot.bpm', 1),
    // The engine always writes it; the browser fake's scripted snapshot may leave it out.
    meter: o.meter === undefined ? FOUR_FOUR : decodeTimeSignature(o.meter, 'snapshot.meter'),
    tracks,
  };
  if (master) {
    if (master.left.length !== length) fail('the snapshot master is not one master long', master.left.length);
    decoded.master = { frames: length };
  }
  if (o.masterError !== undefined) {
    if (master) fail('a snapshot carries a master and its error', o.masterError);
    decoded.masterError = str(o.masterError, 'snapshot.masterError');
  }
  const sides = perTrack(tracks, pcm).map(([left, right]): [Float32Array, Float32Array] => [left, right ?? left.slice()]);
  return { header: decoded, pcm: sides, master };
}
