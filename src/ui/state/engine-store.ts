import { batch, createSignal, type Accessor } from 'solid-js';
import {
  ENGINE_LANES,
  ENGINE_SLOTS,
  FOUR_FOUR,
  TIME_SIGNATURES,
  decodeOpenError,
  decodeSnapshot,
  encodeSessionBytes,
  jackHost,
  platform,
  sendEngine,
  sendEngineAlone,
  type DeviceEvent,
  type DeviceRequest,
  type DeviceStatus,
  type EngineCommand,
  type EngineEvent,
  type EngineToggle,
  type FeedFrame,
  type FxParamId,
  type InputPick,
  type InputSendId,
  type InputSendParamId,
  type LoadHeader,
  type LaneInfo,
  type LaneMix,
  type LaneState,
  type ScopeUpdate,
  type TimeSignature,
  type TunerUpdate,
  SCOPE_SOURCES,
} from '../../platform';
import { firstTakeSpan, openingSpan, type LoadSessionPayload, type PeakView, type TrackState } from './looper-types';
import { FX_META, FX_PARAM_DEFS, validateFxStates, type FxParamDef, type FxState } from './fx-metadata';
import type { ClearToken, SessionSource } from '../../session/session-source';
import type { StemSnapshot } from '../../session/stem-archive';
import { AUTO_RECORD_DEFAULT_SENSITIVITY } from './auto-record';
import { averageInterval, clampBars, framesPerBar, maxWholeBars } from './quantize';
import { readStoredNumber, writeStoredNumber } from './persist';
import { readAudioDeviceSettings, writeAudioDeviceSettings, type AudioDeviceSettings } from './audio-settings';
import {
  commitDeviceEdit,
  jackPicksMissing,
  missingJackSides,
  type KeptRoute,
  type DeviceEdit,
  saveSlotInputChannels,
  setAsioEnabled,
  setBufferSize,
  setSampleRatePick,
  slotInputChannels,
  switchAsioDriver,
  usingAsio,
} from './audio-devices';
import { autosave } from '../../session/autosave';
import { engineResync, resendUntilTaken } from './instrument';
import { clearTags, copyTags, emptyTags, loadTags, restoreClearedTags, takeStarted, trackTags } from './sound-tags';
import { endStartLine, withAt } from './instrument-slots';
import { adoptEngineLive, engineInputLive, inputArmed, setEngineInput } from './native-io';
import { notifyError, notifyInfo, notifyNote } from '../../notify';
import { settingsAction } from '../../settings-opener';
import { confirm } from '../confirm/confirm-store';
import { applyChains, chainShown } from './chain';
import { applyUnitMeters, dropUnitMeters } from '../units/unit-meters';
import type { StoredSend } from './rig-record';

/**
 * OWNS: the UI's view of the native engine (invariants 3 and 6): the feed reducer, the device that
 * runs, and the `looper` / `clock` / `master` shapes the UI reads (through `audio.ts` beside this
 * file), built on engine commands and the feed.
 *
 * The engine owns the musical state: lanes, the transport (master, BPM, meter and their lock), the beat
 * and the selection arrive on the feed, and nothing here predicts them. Each lane's mix (volume, MUTE, DUB
 * FEEDBACK, pan, FX) arrives too, as the engine applied it (`Mix`); a mix control shows its gesture's value
 * until the engine has it (the lane mix section below). The toggled settings (CLICK, END STOP, FIXED,
 * RETAKE, AUTO REC, each input send on or off) arrive as the engine applied them (`Toggled`): a button,
 * a key or a pedal sends the engine's toggle (`toggleSetting`), which the engine judges against its own
 * value, and the signal follows the event, never the press. The other settings the engine does not echo,
 * so this store keeps them (FIXED's bars, AUTO REC's sensitivity, FADE's bars, the click and master
 * levels, the sends' values; FADE's bars, the levels and the sends across a restart too): it sends each
 * change. On a `reset` frame it takes the settings the engine remembers, toggled ones included, so the
 * screen shows what the engine plays. `engineSession` is the
 * engine as export, recovery and import see it: the engine's PCM with each lane's mix as the engine
 * applied it (the snapshot's; an import's load carries its saved mix, which the engine applies with the
 * loops and reports as each lane's `Mix`), and the token of
 * the player's clear that emptied the looper (recovery deletes the jam for it, and keeps it for a new
 * engine's empty lanes). `openEngineDevice` turns the engine's refusal of a switch to another rate into
 * the player's confirm.
 *
 * Invariant 6: a frame writes a Solid signal only when its value changed; the waveform rAF reads the
 * plain mirror (`plain`) and extrapolates the playhead from the feed's clock anchor. The live scope
 * taps land in that mirror too and nowhere else (`applyScope`, read through `scopeInto`): a frame of
 * them writes no signal, and a draw loop reading them subscribes to nothing. So do the tuner's readings
 * (`applyTunerReading`, read through `tunerInto`); whether the tuner is on is a signal (`tunerOn`), written
 * only from the engine's `Tuner` event and set off by every reset frame before its events.
 */

/** A lane's public shape, filled from the feed's `LaneInfo`. */
interface TrackView {
  readonly state: TrackState;
  readonly lengthFrames: number;
  readonly armed: boolean;
  readonly autoArmed: boolean;
  readonly canUndo: boolean;
  readonly canReverse: boolean;
  readonly reversed: boolean;
  /** The frame of a pending stop, at the loop end or where a fade ends (the UI tests only for
   * null). */
  readonly stopAt: number | null;
  /** FADE: the lane fades out and stops at `stopAt`. */
  readonly fading: boolean;
  readonly retakePass: number;
  /** CLEAR is armed on this lane, as the engine holds it (`LaneInfo.clearArmed`): the CLR pill reads SURE?. */
  readonly clearArmed: boolean;
  /** The lane is in the take chain, as the engine holds it (`LaneInfo.chained`): set while EMPTY, kept
   * while its chain take records. */
  readonly chained: boolean;
  /** The lane records next, when the approved RETAKE's pass has finished (`LaneInfo.next`). */
  readonly next: boolean;
}

const TRACK_STATE: Record<LaneState, TrackState> = {
  Empty: 'EMPTY',
  Recording: 'RECORDING',
  Overdubbing: 'OVERDUBBING',
  Playing: 'PLAYING',
  Stopped: 'STOPPED',
};

const EMPTY_INFO: LaneInfo = {
  state: 'Empty',
  length: 0,
  armed: false,
  autoArmed: false,
  canUndo: false,
  canReverse: false,
  reversed: false,
  stopAt: null,
  fading: false,
  retakePass: 0,
  clearArmed: false,
  chained: false,
  next: false,
};

function trackView(info: LaneInfo): TrackView {
  return {
    state: TRACK_STATE[info.state],
    lengthFrames: info.length,
    armed: info.armed,
    autoArmed: info.autoArmed,
    canUndo: info.canUndo,
    canReverse: info.canReverse,
    reversed: info.reversed,
    stopAt: info.stopAt,
    fading: info.fading,
    retakePass: info.retakePass,
    clearArmed: info.clearArmed,
    chained: info.chained,
    next: info.next,
  };
}

function sameTrack(a: TrackView, b: TrackView): boolean {
  return (
    a.state === b.state &&
    a.lengthFrames === b.lengthFrames &&
    a.armed === b.armed &&
    a.autoArmed === b.autoArmed &&
    a.canUndo === b.canUndo &&
    a.canReverse === b.canReverse &&
    a.reversed === b.reversed &&
    a.stopAt === b.stopAt &&
    a.fading === b.fading &&
    a.retakePass === b.retakePass &&
    a.clearArmed === b.clearArmed &&
    a.chained === b.chained &&
    a.next === b.next
  );
}

const lanes = Array.from({ length: ENGINE_LANES }, () => createSignal<TrackView>(trackView(EMPTY_INFO), { equals: sameTrack }));
const [masterFrames, setMasterFrames] = createSignal(0);
const [bpm, setBpmSignal] = createSignal(120);
const [bpmLocked, setBpmLocked] = createSignal(false);
/** The meter (time signature) the engine runs, from its `Transport`: it locks with the tempo. */
const [meter, setMeterSignal] = createSignal<TimeSignature>(FOUR_FOUR, { equals: (a, b) => a.num === b.num && a.den === b.den });
const [selectedTrack, setSelectedTrack] = createSignal(0);
const [beat, setBeat] = createSignal(0);
const [countLeft, setCountLeft] = createSignal(0);
const [device, setDeviceSignal] = createSignal<DeviceStatus | null>(null);
const [feedResets, setFeedResets] = createSignal(0);
/** The engine's rate: its device's, kept while no device runs (a stopped device leaves the engine). Taken
 * from an open's answer, and from a feed frame's status after the frame's events, which are still the
 * engine's that ran before it (a new engine's come with its reset). */
const [engineRate, setEngineRate] = createSignal(48000);

// ── The settings this store keeps (the engine does not echo them) ──────────────────────────────────

const MAX_FIXED_BARS = 32; // the bar selector bound, the engine's `MAX_FIXED_BARS`
/** The engine's lane buffer: the host builds every engine with `HostConfig { max_loop_seconds: 60.0 }`
 * (`src-tauri/src/engine_io/mod.rs`). It bounds a FIXED take (`nextTakeMaxBars`). */
const LANE_BUFFER_SECONDS = 60;
const MASTER_KEY = 'lf.masterVolume'; // the saved master level, sent to every engine the feed resets
const CLICK_KEY = 'lf.clickVolume'; // the saved click level, the same way

/** Per lane: it waits behind a count-in the engine runs (the reducer's, set as the events arrive:
 * `applyEvent`'s `Beat`, `applyLane`, `endCount`). */
const counted = Array.from({ length: ENGINE_LANES }, () => createSignal(false));
const [loopEndStop, setLoopEndStopSignal] = createSignal(false);
const [fixedLength, setFixedLengthSignal] = createSignal(false);
const [fixedBars, setFixedBarsSignal] = createSignal(4);
/** FADE's lengths in bars (Rust `looper::FADE_BARS`) and the default. */
export const FADE_BARS = [1, 2, 4, 8] as const;
const DEFAULT_FADE_BARS = 2;
/** FADE's bars outlive a restart, as the master and click levels do: restored at boot, sent to an engine
 * that lacks them, adopted (and kept) from one that has them. */
const FADE_BARS_KEY = 'lf.fadeBars';
/** The longest of `FADE_BARS` at most `n`, at least the shortest (the engine's `set_fade_bars`). */
const fadeBarsOf = (n: number): number => [...FADE_BARS].reverse().find((b) => b <= n) ?? FADE_BARS[0];
const [fadeBars, setFadeBarsSignal] = createSignal(
  fadeBarsOf(readStoredNumber(FADE_BARS_KEY, DEFAULT_FADE_BARS, FADE_BARS[0], FADE_BARS[FADE_BARS.length - 1])),
);

function adoptFadeBars(n: number): void {
  const bars = fadeBarsOf(n);
  setFadeBarsSignal(bars);
  writeStoredNumber(FADE_BARS_KEY, bars);
}
/** The applied meter outlives a restart, kept as its index in `TIME_SIGNATURES` from the feed's
 * `Transport`. An engine whose settings lack it gets this kept meter; a known 4/4 is kept by the host too. */
const METER_KEY = 'lf.meter';
const storedMeter = (): TimeSignature => TIME_SIGNATURES[readStoredNumber(METER_KEY, 0, 0, TIME_SIGNATURES.length - 1)] ?? FOUR_FOUR;
/** This reset asks for the kept meter: its own `Transport` still shows the engine's default and must
 * not overwrite it. Cleared after the reset; later Transports keep what the engine applied. */
let meterAsked = false;
const [retake, setRetakeSignal] = createSignal(false);
const [autoRecord, setAutoRecordSignal] = createSignal(false);
const [autoSensitivity, setAutoSensitivitySignal] = createSignal(AUTO_RECORD_DEFAULT_SENSITIVITY);
const [metronome, setMetronomeSignal] = createSignal(false);
const [clickVolume, setClickVolumeSignal] = createSignal(readStoredNumber(CLICK_KEY, 0.7, 0, 1));
const [masterVolume, setMasterVolumeSignal] = createSignal(readStoredNumber(MASTER_KEY, 1, 0, 1));
const [masterMuted, setMasterMutedSignal] = createSignal(false);
/** The tuner is on, as the engine's last `Tuner` event said: never flipped by a press, never kept. */
const [tunerOn, setTunerOnSignal] = createSignal(false);

// ── The input sends (ECHO, REVERB, RING MOD) and the inline OTT, on the live input: a rig setting, not a session's, so kept in
// localStorage like the master and click levels, restored at boot and sent to an engine that lacks them ─

/** An input send param's range and default (Rust `InputSendParam::range`); the echo's time is an index
 * into the lane delay's divisions. */
export interface InputSendParamDef extends FxParamDef {
  key: InputSendParamId;
  send: InputSendId;
}

const DELAY_TIME = FX_PARAM_DEFS.delay[0];
const INPUT_SEND_PARAMS: readonly InputSendParamDef[] = [
  { ...DELAY_TIME, key: 'echoTime', send: 'echo', label: 'Time' },
  { key: 'echoFeedback', send: 'echo', label: 'Fbk', min: 0, max: 0.95, step: 0.01, default: 0.4 },
  { key: 'echoLevel', send: 'echo', label: 'Level', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'reverbLevel', send: 'reverb', label: 'Level', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'ringFreq', send: 'ring', label: 'Freq', min: 20, max: 1500, step: 1, default: 440, unit: 'Hz' },
  { key: 'ringLevel', send: 'ring', label: 'Level', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'ottDepth', send: 'ott', label: 'Depth', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'ottTime', send: 'ott', label: 'Time', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'ottUpward', send: 'ott', label: 'Up', min: 0, max: 1, step: 0.01, default: 1 },
  { key: 'ottDownward', send: 'ott', label: 'Down', min: 0, max: 1, step: 0.01, default: 1 },
];
const INPUT_SENDS: readonly InputSendId[] = ['echo', 'reverb', 'ring', 'ott'];
const inputSendKey = (id: string) => `lf.inputSend.${id}`;

const inputSendOn = Object.fromEntries(
  INPUT_SENDS.map((id) => [id, createSignal(readStoredNumber(inputSendKey(id), 0, 0, 1) === 1)]),
) as Record<InputSendId, ReturnType<typeof createSignal<boolean>>>;
const inputSendValues = Object.fromEntries(
  INPUT_SEND_PARAMS.map((d) => [d.key, createSignal(readStoredNumber(inputSendKey(d.key), d.default, d.min, d.max))]),
) as Record<InputSendParamId, ReturnType<typeof createSignal<number>>>;

/** A send as the engine applied it: its switch and its saved key. Not in chain mode (unit contract §6,
 * `lf.inputSend.*` stays as it is): there the legacy sends are silent, sent off on every reset frame, and
 * what they were became units (`rig-record.ts`), so the engine's off (and the `Toggled` it answers) writes
 * nothing. */
function adoptInputSend(id: InputSendId, on: boolean): void {
  if (chainShown()) return;
  inputSendOn[id][1](on);
  writeStoredNumber(inputSendKey(id), on ? 1 : 0);
}

/** The value `key` takes: clamped to its range, a division rounded to its index. */
function inputSendValue(key: InputSendParamId, value: number): number | null {
  const def = INPUT_SEND_PARAMS.find((d) => d.key === key);
  if (!def || !Number.isFinite(value)) return null;
  const bounded = Math.max(def.min, Math.min(def.max, value));
  return def.integer ? Math.round(bounded) : bounded;
}

function adoptInputSendParam(key: InputSendParamId, value: number): void {
  if (chainShown()) return; // as `adoptInputSend`
  const applied = inputSendValue(key, value);
  if (applied === null) return;
  inputSendValues[key][1](applied);
  writeStoredNumber(inputSendKey(key), applied);
}

/**
 * The stored sends as their resolvers read them at load, for the rig record's upgrade (unit contract §6):
 * per send its switch (`lf.inputSend.<id>`, off when absent), its params (each key, its default when absent
 * or out of range) and their defaults. Reads storage, never a signal.
 */
export function storedInputSends(): Record<InputSendId, StoredSend> {
  const sends = {} as Record<InputSendId, StoredSend>;
  for (const id of INPUT_SENDS) {
    const defs = INPUT_SEND_PARAMS.filter((d) => d.send === id);
    sends[id] = {
      on: readStoredNumber(inputSendKey(id), 0, 0, 1) === 1,
      params: Object.fromEntries(defs.map((d) => [d.key, readStoredNumber(inputSendKey(d.key), d.default, d.min, d.max)])),
      defaults: Object.fromEntries(defs.map((d) => [d.key, d.default])),
    };
  }
  return sends;
}

/** The input sends, for the command bar's IN FX control. In chain mode (which draws no IN FX row) the
 * legacy sends stay silent: a press or a script sets nothing (`adoptInputSend`). */
export const engineInputSends = {
  params: INPUT_SEND_PARAMS,
  on: (id: InputSendId): boolean => inputSendOn[id][0](),
  /** The key's switch, as a press: the engine's toggle (`toggleSetting`), the OTT's as the sends'. */
  toggle: (id: InputSendId): void => {
    if (!chainShown()) toggleSetting({ Send: id });
  },
  /** On or off outright: initialization and scripts, not a control. */
  setOn: (id: InputSendId, on: boolean): void => {
    if (chainShown()) return;
    adoptInputSend(id, on);
    sendEngine({ SetInputSend: [id, on] });
  },
  value: (key: InputSendParamId): number => inputSendValues[key][0](),
  setValue: (key: InputSendParamId, value: number): void => {
    if (chainShown()) return;
    adoptInputSendParam(key, value);
    sendEngine({ SetInputSendParam: [key, inputSendValues[key][0]()] });
  },
  /** Some send is on: the IN FX control reads engaged. */
  anyOn: (): boolean => INPUT_SENDS.some((id) => inputSendOn[id][0]()),
};

function defaultFx(): FxState[] {
  return FX_META.map((m) => ({
    bypassed: true,
    params: Object.fromEntries(FX_PARAM_DEFS[m.kind].map((d) => [d.key, d.default])),
  }));
}

// ── The plain mirror the 60 fps draw loop reads (invariant 6) ──────────────────────────────────────

interface LanePeaks {
  min: Float32Array;
  max: Float32Array;
  count: number;
  version: number;
}

/** Columns the scope mirror holds: about four seconds of 4 ms columns, a ring per source. */
const SCOPE_COLUMNS = 1024;

/**
 * A non-reactive view of the scope's columns, filled into a caller-owned object by `scopeInto` so the
 * rAF draw loop reads them with no allocation and no Solid subscription (invariant 6). `lo`/`hi` are
 * refs into the store's own arrays, one per source in `SCOPE_SOURCES` order (the five lanes after
 * their FX, the monitor, the master output); each is a ring of `SCOPE_COLUMNS` columns whose newest column
 * sits at `at - 1` and whose valid columns are the `count` before it. The newest column covers `bin`
 * frames from `frame`, and each older one `bin` frames earlier. `epoch` bumps whenever the trace
 * broke (a `gap`, a reset): a draw that holds state across frames starts over.
 * @public (`src/ui/stage/scope.ts` draws it; `verify/guards/stage-draw.mjs` allows `scopeInto`)
 */
export interface ScopeView {
  lo: readonly Float32Array[] | null;
  hi: readonly Float32Array[] | null;
  at: number;
  count: number;
  frame: number;
  bin: number;
  epoch: number;
}

/**
 * A non-reactive view of the tuner's last reading, filled into a caller-owned object by `tunerInto` so the
 * tuner's rAF loop reads it with no allocation and no Solid subscription (invariant 6). `hz` is the
 * pitch, null when the window had none; `level` the window's RMS in dBFS (-120 with no reading); `at`
 * when the reading arrived, on `performance.now()`'s clock, 0 with none held: the reading is dropped when
 * the tuner goes off and on a reset frame.
 */
export interface TunerReading {
  hz: number | null;
  level: number;
  at: number;
}

/** A tuner reading's level when none is held (the wire's floor, dBFS). */
const TUNER_SILENT_DB = -120;

const plain = {
  state: Array.from({ length: ENGINE_LANES }, (): TrackState => 'EMPTY'),
  waiting: Array.from({ length: ENGINE_LANES }, () => false),
  muted: Array.from({ length: ENGINE_LANES }, () => false),
  retakePass: Array.from({ length: ENGINE_LANES }, () => 0),
  /** A count-in runs: from its first beat as it ARRIVES (one output latency before its numeral is
   * shown) until the lane behind it leaves its waiting state (`endCount`). */
  counting: false,
  /** The master boundary a later take started on (its record head counts from here). */
  takeStart: Array.from({ length: ENGINE_LANES }, () => 0),
  /** When the take that closed into the lane's playing loop was heard to close (`Date.now()`'s clock); 0
   * when none did, or the lane has stopped, emptied or been reset since. */
  closedAt: Array.from({ length: ENGINE_LANES }, () => 0),
  /** The frame the lane's overdub began on. */
  dubStart: Array.from({ length: ENGINE_LANES }, () => 0),
  /** The frames the lane's record head sweeps: the loop, or a multiply window past it; 0 for a free
   * take, which sweeps the loops it has reached (`laterTakeFrames`). */
  takeFrames: Array.from({ length: ENGINE_LANES }, () => 0),
  /** A first take's opening span (`openingSpan`), taken as it starts (`recSpanFrames`). */
  opening: Array.from({ length: ENGINE_LANES }, () => 1),
  /** The span the lane's take has reached (`recSpanFrames`); 0 as a take starts. */
  span: Array.from({ length: ENGINE_LANES }, () => 0),
  master: 0,
  /** The feed's clock anchor, with the master grid's (`grid`); `rate` 0 while no device runs (the
   * playhead holds still). */
  clock: { frame: 0, atMs: 0, rate: 0, grid: 0 },
  /** Frames between a rendered frame and the moment it is heard (the output latency). */
  heardLag: 0,
  /** Each slot's input peak in the last frame (linear), its loudest since a draw last took it, and the
   * frames that carried a clip on it since the store loaded: a counter. Both so a draw loop that missed
   * a frame still sees what it carried. */
  level: [0, 0] as [number, number],
  recordLevel: 0,
  untaken: [0, 0] as [number, number],
  clip: [false, false] as [boolean, boolean],
  clips: [0, 0] as [number, number],
  peaks: Array.from({ length: ENGINE_LANES }, (): LanePeaks => ({
    min: new Float32Array(0),
    max: new Float32Array(0),
    count: 0,
    version: 0,
  })),
  /** The live scope taps' columns (`ScopeView`), per source a ring of lows and one of highs: written
   * only by `applyScope`, read only by `scopeInto`. Preallocated, so a frame of columns allocates
   * nothing. */
  scope: {
    lo: Array.from({ length: SCOPE_SOURCES }, () => new Float32Array(SCOPE_COLUMNS)),
    hi: Array.from({ length: SCOPE_SOURCES }, () => new Float32Array(SCOPE_COLUMNS)),
    /** Where the next column lands. */
    at: 0,
    count: 0,
    /** The device frame the newest column covers, and the frames one column covers. */
    frame: 0,
    bin: 0,
    epoch: 0,
  },
  /** The tuner as the last `Tuner` event left it, and its last reading (`TunerReading`): written by
   * `setTuner` and `applyTunerReading`, read by `tunerInto`. */
  tuner: { on: false, hz: null as number | null, level: TUNER_SILENT_DB, at: 0 },
  /** Per lane, bumped when its committed loop may have changed: a waveform update while it neither
   * records nor overdubs, and the end of a take or layer. Still while a layer sums, whose snapshot is
   * the loop before it (`engineSession.revision`). */
  revision: Array.from({ length: ENGINE_LANES }, () => 0),
  /** Takes, layers and copies made on this page (`engineSession.takes`). */
  takes: 0,
  /** Reset frames applied: the engine this view follows (a new one: another rate, a fault; or a new
   * subscriber, a WebView reload). */
  resets: 0,
  /** Per lane: a `Cleared` took its loop and its own `Lane` event has not arrived yet (a feed tick may
   * split them). */
  clearing: Array.from({ length: ENGINE_LANES }, () => false),
  /** The loops the last clear took, by the frame its `Cleared`s share (CLEAR ALL's, one a lane). */
  cleared: { frame: -1, loops: [] as { lane: number; revision: number }[] },
  /** The player's clear that emptied the looper, in engine `gen` at its `rate` (`engineSession.clearToken`). */
  clear: null as (ClearToken & { gen: number }) | null,
};

const capturing = (s: TrackState) => s === 'RECORDING' || s === 'OVERDUBBING';
/** The lane holds a committed loop (overdubbing included; a take in flight has none yet). */
const holdsLoop = (s: TrackState) => s === 'PLAYING' || s === 'STOPPED' || s === 'OVERDUBBING';
/** A `Cleared` in the frame being applied took a loop (`noteClear`). */
let tookLoop = false;

/** The device frame the engine renders now, extrapolated from the last clock anchor. */
function renderedFrame(): number {
  const c = plain.clock;
  return c.rate > 0 ? c.frame + ((Date.now() - c.atMs) * c.rate) / 1000 : c.frame;
}

/** The device frame heard now: what was rendered one output latency ago. */
function heardFrame(): number {
  return renderedFrame() - plain.heardLag;
}

function phaseValue(): number {
  const m = plain.master;
  if (m <= 0) return 0;
  const p = (heardFrame() - plain.clock.grid) % m;
  return (p < 0 ? p + m : p) / m;
}

/** When device frame `frame` is heard, on `Date.now()`'s clock; now while no device runs. */
function heardAtMs(frame: number): number {
  const c = plain.clock;
  return c.rate > 0 ? c.atMs + ((frame - c.frame + plain.heardLag) * 1000) / c.rate : Date.now();
}

/** The longest a beat waits to be shown: a stale anchor must not park it. */
const MAX_BEAT_WAIT_MS = 1000;
const beatTimers = new Set<ReturnType<typeof setTimeout>>();
/** Bumped when a lane leaves its waiting state (`endCount`): a beat of the count it waited behind, still
 * to be shown, writes no numeral (the next count's may already be up). */
let countGen = 0;

/** Lane `lane` left its waiting state (its take began, or the arm was cancelled): the count it waited
 * behind is over, so the numeral reads 0 until the next count's first beat is heard, whatever beat is
 * still to be shown. */
function endCount(lane: number): void {
  countGen++;
  plain.counting = false;
  counted[lane][1](false);
  setCountLeft(0);
}

/** Run `show` when device frame `frame` is heard (the beat LED and the count-in numeral, as the playhead
 * is drawn): a beat arrives on the feed as the engine renders it, one output latency early. A few writes
 * a second, each one change (invariant 6). */
function whenHeard(frame: number, show: () => void): void {
  const wait = Math.min(MAX_BEAT_WAIT_MS, heardAtMs(frame) - Date.now());
  if (wait <= 0) {
    show();
    return;
  }
  const timer = setTimeout(() => {
    beatTimers.delete(timer);
    show();
  }, wait);
  beatTimers.add(timer);
}

/** The frames lane `i`'s take is drawn across while it records, the span its record head sweeps: the
 * master (a multiply's window, which grows the loop to it; a free take's loops so far, which may grow
 * it), or before a master a first take's doubling span (`firstTakeSpan`). The waveform places peak bins
 * by frame over it, so bins and head share one scale. */
function recSpanFrames(i: number): number {
  const m = plain.master;
  const elapsed = heardFrame() - plain.takeStart[i];
  // A free take (E10) runs until the press: the lane spans the loops it has reached, never promising a
  // close at the loop's end.
  const span =
    m <= 0
      ? firstTakeSpan(plain.opening[i], elapsed)
      : plain.takeFrames[i] > 0
        ? Math.max(m, plain.takeFrames[i])
        : Math.max(1, Math.ceil(elapsed / m)) * m;
  // A new anchor may step the extrapolated head back: a span once reached holds, so the bins are
  // re-placed once as it grows, never back and forth.
  if (span > plain.span[i]) plain.span[i] = span;
  return plain.span[i];
}

/** A take's record head, 0..1 of `span` (defaulting to `recSpanFrames(i)` — the waveform passes the span
 * it rasterised for so a frame's bins and head never split across a span growth); a later take waiting for
 * its downbeat rides the loop phase, a first take waiting (count-in, AUTO listening) has none: -1. */
function recHeadFrac(i: number, span?: number): number {
  if (plain.waiting[i]) return plain.master > 0 ? phaseValue() : -1;
  const f = (heardFrame() - plain.takeStart[i]) / (span && span > 0 ? span : recSpanFrames(i));
  return f < 0 ? 0 : f > 1 ? 1 : f;
}

/** The master boundary nearest `frame`: a lane event lands within a block of the boundary its take began on. */
/** The take boundary nearest `frame`: a loop boundary, or for a take that repeats across the loop (a take
 * chain's handoff lands at the end of the take before, mid-loop) a multiple of its length from one. */
function nearestBoundary(frame: number, take = 0): number {
  const m = plain.master;
  if (m <= 0) return frame;
  const step = take > 0 && m % take === 0 ? take : m;
  const grid = plain.clock.grid;
  return grid + Math.round((frame - grid) / step) * step;
}

function peaksInto(i: number, out: PeakView): PeakView {
  const p = plain.peaks[i];
  out.min = p.min;
  out.max = p.max;
  out.count = p.count;
  out.version = p.version;
  return out;
}

function scopeInto(out: ScopeView): ScopeView {
  const s = plain.scope;
  out.lo = s.lo;
  out.hi = s.hi;
  out.at = s.at;
  out.count = s.count;
  out.frame = s.frame;
  out.bin = s.bin;
  out.epoch = s.epoch;
  return out;
}

function tunerInto(out: TunerReading): TunerReading {
  const t = plain.tuner;
  out.hz = t.hz;
  out.level = t.level;
  out.at = t.at;
  return out;
}

/** The tuner on or off as the engine said (`Tuner`, or a reset frame's off): off drops the reading. */
function setTuner(on: boolean): void {
  plain.tuner.on = on;
  if (!on) {
    plain.tuner.hz = null;
    plain.tuner.level = TUNER_SILENT_DB;
    plain.tuner.at = 0;
  }
  setTunerOnSignal(on);
}

/** A frame's tuner reading into the mirror, stamped with its arrival. One that comes while the tuner is
 * off (a tick the host analysed as it closed) is dropped. */
function applyTunerReading(u: TunerUpdate): void {
  const t = plain.tuner;
  if (!t.on) return;
  t.hz = u.hz;
  t.level = u.level;
  t.at = performance.now();
}

// ── The feed reducer ──────────────────────────────────────────────────────────────────────────────

type EventListener = (ev: EngineEvent) => void;
const eventListeners = new Set<EventListener>();

/** Hear every engine event after the store applied it (the app puts a refusal on its lane; the native
 * smoke probe records beats). Returns the unsubscribe. */
export function onEngineEvent(listener: EventListener): () => void {
  eventListeners.add(listener);
  return () => eventListeners.delete(listener);
}

function applyLane(lane: number, frame: number, info: LaneInfo): void {
  const prev = plain.state[lane];
  const next = TRACK_STATE[info.state];
  const waiting = info.armed || info.autoArmed;
  // An approved roll's last pass records on with its number gone (0): the same take, not a new one.
  const newPass = info.retakePass > 0 && info.retakePass !== plain.retakePass[lane];
  if (next === 'RECORDING' && !waiting && (prev !== 'RECORDING' || plain.waiting[lane] || newPass)) {
    takeStarted(lane);
    // Pin the length at the start of the pass, even if FIXED changes for the next take.
    plain.takeFrames[lane] = plain.master === 0 && fixedLength()
      ? fixedTakeBars() * framesPerBar(bpm(), engineSampleRate(), meter().beats)
      : laterTakeFrames();
    plain.takeStart[lane] = nearestBoundary(frame, plain.takeFrames[lane]);
    plain.opening[lane] = openingSpan(bpm(), engineSampleRate(), meter().beats);
    plain.span[lane] = 0;
  }
  if (capturing(prev) && !capturing(next)) {
    plain.revision[lane]++;
    if (next !== 'EMPTY') plain.takes++;
  }
  // By the event's own frame, so a close that reaches the page late (a catch-up) is as old as it is.
  if (prev === 'RECORDING' && !plain.waiting[lane] && next === 'PLAYING') plain.closedAt[lane] = plain.clock.rate > 0 ? heardAtMs(frame) : 0;
  else if (next !== 'PLAYING' && next !== 'OVERDUBBING') plain.closedAt[lane] = 0;
  if (next === 'OVERDUBBING' && prev !== 'OVERDUBBING') plain.dubStart[lane] = frame;
  // The press's count beat precedes the lane's own event on the feed, so a lane that starts waiting
  // while a count runs is behind it; one that was waiting already is marked by the beat (`applyEvent`).
  if (plain.waiting[lane] && !waiting) endCount(lane);
  else if (!plain.waiting[lane] && waiting && plain.counting) counted[lane][1](true);
  if (next === 'EMPTY') {
    emptyTags(lane);
    cancelOverlays(lane);
  } else if (prev === 'EMPTY' && holdsLoop(next)) restoreClearedTags(lane);
  plain.clearing[lane] = false;
  plain.state[lane] = next;
  // The guitar-first start line ends with the first loop any lane holds. Here, per event, and not in an
  // effect on the lanes' signals: a frame is applied in one batch, so a take committed and cleared inside
  // one frame never shows a rendered state. A no-op once ended or on an install that owes no line.
  if (holdsLoop(next)) endStartLine();
  plain.waiting[lane] = waiting;
  plain.retakePass[lane] = info.retakePass;
  lanes[lane][1](trackView(info));
}

function applyEvent(ev: EngineEvent): void {
  switch (ev.type) {
    case 'Lane':
      applyLane(ev.lane, ev.frame, ev.info);
      break;
    case 'Transport':
      plain.master = ev.master;
      setMasterFrames(ev.master);
      setBpmSignal(ev.bpm);
      setMeterSignal(ev.meter);
      if (!meterAsked) writeStoredNumber(METER_KEY, TIME_SIGNATURES.indexOf(ev.meter));
      setBpmLocked(ev.locked);
      break;
    case 'Beat': {
      const { beatInBar, countLeft: left } = ev;
      // A count runs from the frame its beat arrives, and every waiting lane is behind it; only the
      // numeral waits to be heard.
      if (left > 0) {
        plain.counting = true;
        for (let i = 0; i < ENGINE_LANES; i++) if (plain.waiting[i]) counted[i][1](true);
      }
      // A count's end with no lane waiting behind it (a reset frame replays the lanes first, the drained
      // beats after them) is over here: no lane is left to end it (`endCount`).
      else if (plain.counting && !plain.waiting.some(Boolean)) plain.counting = false;
      const gen = countGen;
      whenHeard(ev.frame, () => {
        // The engine counts the beats (`meter.beats` a bar: a compound meter's dotted quarters).
        setBeat(beatInBar);
        if (gen === countGen) setCountLeft(left);
      });
      break;
    }
    case 'Selected':
      setSelectedTrack(ev.lane);
      break;
    case 'TakeRejected':
      console.error(`[engine] track ${ev.lane}'s ${ev.overdub ? 'overdub layer' : 'take'} rejected: input gap`);
      notifyError(
        ev.overdub
          ? `Could not keep the overdub on track ${ev.lane + 1}. Overdub it again.`
          : `Could not keep the take on track ${ev.lane + 1}. Record it again.`,
        'The audio input dropped out while it recorded, so no damaged audio was kept.',
      );
      break;
    case 'PassDropped':
      console.error(`[engine] track ${ev.lane}'s retake pass ${ev.pass} dropped: input gap`);
      notifyError(
        `Could not keep take ${ev.pass} on track ${ev.lane + 1}. Record it again.`,
        'The audio input dropped out during it, so neither it nor the take before it was kept.',
      );
      break;
    // COPY, CLEAR and a pedal's MUTE reach the lane's mix as its next `Mix`; a pending gesture on the lane
    // they replace is over.
    case 'Copied':
      copyTags(ev.from, ev.to);
      plain.takes++; // a loop no save holds yet, as a take is
      cancelOverlays(ev.to);
      break;
    case 'Cleared':
      // Before the lane's own Lane event: its state is still the one the clear ended.
      if (holdsLoop(plain.state[ev.lane])) {
        clearTags(ev.lane);
        if (ev.frame !== plain.cleared.frame) plain.cleared = { frame: ev.frame, loops: [] };
        plain.cleared.loops.push({ lane: ev.lane, revision: plain.revision[ev.lane] });
        plain.clearing[ev.lane] = true;
        tookLoop = true;
      }
      cancelOverlays(ev.lane);
      break;
    case 'Mix':
      applyMix(ev.lane, ev.mix);
      break;
    case 'Toggled':
      applyToggle(ev.toggle, ev.on);
      break;
    case 'Tuner':
      setTuner(ev.on);
      break;
  }
}

/** A toggled setting as the engine applied it (`Toggled`): its signal, and an input send's saved value. A
 * slot's GO LIVE shows the frame's `live` instead (`adoptEngineLive`). */
function applyToggle(toggle: EngineToggle, on: boolean): void {
  if (typeof toggle === 'object') {
    if ('Send' in toggle) adoptInputSend(toggle.Send, on);
  } else if (toggle === 'Click') setMetronomeSignal(on);
  else if (toggle === 'EndStop') setLoopEndStopSignal(on);
  else if (toggle === 'Fixed') setFixedLengthSignal(on);
  else if (toggle === 'Retake') setRetakeSignal(on);
  else setAutoRecordSignal(on);
}

/** Switch a toggled setting: the engine's toggle, which flips the value it has when the press lands (or
 * names a refusal on the selected lane, which `boot.ts` shows), so a pedal and a click never undo each
 * other. The setting's signal follows the engine's `Toggled`. */
function toggleSetting(toggle: EngineToggle): void {
  void sendEngine({ Action: { Toggle: toggle } });
}

function protectDepartedJam(rate: number, beforeReset: ClearToken | null): void {
  const clear = engineSession.clearToken();
  autosave.loopsDropped(rate, clear?.rate === rate ? clear : beforeReset);
}

/** `taking`: the lane that recorded when the frame came (-1 none; one that still waited lost nothing). Its
 * events have ended the take already. */
function applyDeviceEvent(ev: DeviceEvent, beforeReset: ClearToken | null, taking: number): void {
  switch (ev.type) {
    case 'Lost': {
      console.error(`[engine] ${ev.backend} device lost: ${ev.reason}`);
      const told = returnWatch !== null; // one of the wait's own opens failed: the same loss
      const waits = awaitReturn();
      if (!told) {
        const cut = taking < 0 ? '' : ` Recording on track ${taking + 1} ended there.`;
        notifyError(
          waits
            ? `The audio device is gone.${cut} Your loops are still here. Reconnect it and BleepLoop picks it up.`
            : 'Could not reach the audio device. Reconnect it and pick it again, or restart BleepLoop.',
          ev.reason,
          settingsAction('device'),
        );
      }
      // Kept as why no device runs; every reader gates it on the device status, which a recovery or a
      // fallback in the same or a later frame may already have filled.
      setOpenFailure(ev.reason);
      break;
    }
    case 'Recovered':
      notifyInfo('Audio device back', deviceLabel(ev.status));
      break;
    case 'Fallback':
      console.error(`[engine] fell back to ${deviceLabel(ev.status)}`);
      notifyNote('Switched to another audio device', deviceLabel(ev.status));
      break;
    case 'ShareLost':
      console.error(`[engine] share output lost: ${ev.reason}`);
      notifyError('Could not keep Share output running. Pick its device again.', ev.reason, settingsAction('device'));
      forgetShare();
      break;
    case 'EngineFaulted':
      protectDepartedJam(engineRate(), beforeReset);
      if (jackHost) setOpenFailure('The JACK engine stopped.');
      console.error(jackHost ? '[engine] the JACK engine faulted' : '[engine] the engine faulted and was replaced');
      notifyError(
        jackHost ? 'The JACK engine stopped.' : 'The audio engine restarted without your loops.',
        'Restart BleepLoop to recover the last saved loops. New takes are saved separately. Clear all new takes to bring back the earlier loops.',
      );
      break;
    case 'LoopsDropped': {
      protectDepartedJam(ev.from, beforeReset);
      console.error(`[engine] the loops recorded at ${ev.from} Hz left the engine: it was rebuilt at ${ev.to} Hz`);
      notifyNote(
        'Loops left the audio engine',
        `Select a ${kHz(ev.from)} device in Audio Settings or restart BleepLoop at that rate to restore any saved loops.`,
      );
      break;
    }
  }
}

/** The device in the last frame that named one: a frame without a status says it is still so. */
let fedDevice: DeviceStatus | null = null;
/** Losses the feed has told of: an open's reply that saw one pass may be older than it (`openWithRecovery`). */
let losses = 0;

/** The frame's word on the device. A device that an open's reply put on the screen and that died before the
 * feed had sent it leaves a loss without a status: the feed had none before it and has none now. */
function applyDeviceStatus(f: FeedFrame): void {
  const lost = f.device.some((d) => d.type === 'Lost' || d.type === 'EngineFaulted');
  if (lost) losses++;
  if (f.status !== undefined) setDevice((fedDevice = f.status));
  else if (lost && !fedDevice) setDevice(null);
}

const deviceWaiters: ((status: DeviceStatus) => void)[] = [];

function setDevice(status: DeviceStatus | null): void {
  // Once per open: WASAPI may run output only (no capture device, a microphone Windows blocks).
  if (status && !status.inputOpen && (device()?.inputOpen ?? true)) {
    console.error(`[engine] ${status.outputName} opened without an input`);
    const advice = status.backend === 'Jack'
      ? 'No JACK input connected. Check the input device.'
      : 'Could not open the audio input. Check the input device and Windows microphone privacy.';
    notifyError(advice, 'The engine plays, but hears nothing.');
  }
  // No device: the playhead holds where it is until the next anchor arrives.
  if (!status) plain.clock = { ...plain.clock, frame: renderedFrame(), atMs: Date.now(), rate: 0 };
  plain.heardLag = status ? Math.max(0, status.alignFrames - status.inputFrames) : 0;
  setDeviceSignal(status);
  if (status) {
    noteRoute(status);
    returnWatch = null; // any device that runs ends the wait for a lost one
  }
  if (status) for (const resolve of deviceWaiters.splice(0)) resolve(status);
}

/** Resolves once a device runs (at once when one does). */
export function whenDevice(): Promise<DeviceStatus> {
  const running = device();
  return running ? Promise.resolve(running) : new Promise((resolve) => deviceWaiters.push(resolve));
}

function applyPeaks(lane: number, start: number, count: number, min: readonly number[], max: readonly number[], catchUp: boolean): void {
  const p = plain.peaks[lane];
  const need = Math.max(count, start + min.length);
  if (p.min.length < need) {
    const size = Math.max(need, p.min.length * 2, 256);
    const grownMin = new Float32Array(size);
    const grownMax = new Float32Array(size);
    grownMin.set(p.min.subarray(0, p.count));
    grownMax.set(p.max.subarray(0, p.count));
    p.min = grownMin;
    p.max = grownMax;
  }
  p.min.set(min, start);
  p.max.set(max, start);
  p.count = count;
  p.version++;
  if (catchUp || !capturing(plain.state[lane])) plain.revision[lane]++;
}

// ── A take that hears nothing (`lane-state.ts` says it on the lane) ─────────────────────────────────

/** The record tap below this (linear, -60 dBFS) is silence: under a soft guitar, over a converter's noise. */
const TAKE_SILENCE = 0.001;
const unheard = Array.from({ length: ENGINE_LANES }, () => createSignal(false));
/** Per lane, the take in flight: which one (the state and its first frame, so each RETAKE pass is its own; null
 * without one), the frame its silence counts from, whether it has had sound, whether the lane listened for AUTO
 * REC, and what the signal says. */
const hearing = Array.from({ length: ENGINE_LANES }, () => ({ take: null as string | null, from: 0, heard: false, auto: false, said: false }));

/** Judge each capturing lane by the record tap, the signal the engine writes into a take: so an overdub is
 * heard apart from the loop under it. The feed's level is the loudest since the frame before, so nothing
 * played between two frames is missed. Silence is judged on a beat, sound on the frame that carries it, and
 * the signal is written on a change only (invariant 6). */
function judgeSilence(f: FeedFrame): void {
  const beat = f.events.findLast((ev) => ev.type === 'Beat');
  // Silence counts only while an input is live: a slot gone live late gets its whole bar to be heard.
  const live = inputArmed().some(Boolean);
  const bar = framesPerBar(bpm(), engineSampleRate(), meter().beats);
  for (let i = 0; i < ENGINE_LANES; i++) {
    const h = hearing[i];
    const state = plain.state[i];
    let silent = h.said;
    if (!capturing(state) || plain.waiting[i]) {
      h.take = null;
      h.auto = lanes[i][0]().autoArmed;
      silent = false;
    } else {
      const from = state === 'OVERDUBBING' ? plain.dubStart[i] : plain.takeStart[i];
      const take = `${state} ${from}`;
      if (take !== h.take) {
        h.take = take;
        h.from = from;
        h.heard = h.auto && state === 'RECORDING'; // AUTO REC began it on a sound
        h.auto = false;
        silent = false;
      }
      // What a take held before a reset is not known here, so its silence counts from the reset.
      if (!live || f.reset) h.from = Math.max(h.from, renderedFrame());
      if (plain.recordLevel >= TAKE_SILENCE) h.heard = true;
      // A take of one bar closes on the beat that would tell: it is told a beat before.
      const due = state === 'RECORDING' && plain.takeFrames[i] > 0 ? Math.min(bar, plain.takeFrames[i] - bar / meter().beats) : bar;
      if (h.heard || f.reset) silent = false;
      else if (beat && beat.frame - h.from >= due) silent = true;
    }
    if (silent !== h.said) unheard[i][1]((h.said = silent));
  }
}

/** A slot's input above this (linear, -34 dBFS) is somebody playing: over a pickup's hum and a quiet room. */
const INPUT_PLAYED = 0.02;
/** Feed frames of playing before it counts (about 0.2 s: a string, not a plug or a knock), and how long the
 * word stands after the last of them. */
const PLAYED_FRAMES = 12;
const PLAYED_HOLD_MS = 6000;
const played = [0, 1].map(() => ({ frames: 0, at: 0, said: false, signal: createSignal(false) }));

/** Whether slot `s`'s input is being played, live or not: `SlotControls.tsx` says so beside a LIVE that is
 * off. The device's own level, before the slot. Not while the tuner listens: tuning needs no LIVE. */
function judgePlayed(now: number): void {
  for (const s of [0, 1] as const) {
    const p = played[s];
    if (plain.tuner.on) p.frames = 0;
    else if (plain.level[s] < INPUT_PLAYED) p.frames = Math.max(0, p.frames - 1);
    else if (++p.frames >= PLAYED_FRAMES) {
      p.frames = PLAYED_FRAMES;
      p.at = now;
    }
    const said = p.at > 0 && !plain.tuner.on && now - p.at < PLAYED_HOLD_MS;
    if (said !== p.said) p.signal[1]((p.said = said));
  }
}
/** Slot `s`'s input is being played, or was in the last seconds (reactive). */
export const inputPlayed = (s: 0 | 1): boolean => played[s].signal[0]();

/**
 * One frame's scope columns into the mirror, oldest first. A batch the engine says it cannot splice
 * onto the trace (`gap`: a full ring, a device-frame skip, a held feed, a new engine) drops what the
 * mirror holds and bumps the epoch, so no draw joins two moments that never followed each other.
 */
function applyScope(u: ScopeUpdate): void {
  const s = plain.scope;
  if (u.gap) {
    s.count = 0;
    s.epoch++;
  }
  const columns = u.min[0]?.length ?? 0;
  for (let k = 0; k < columns; k++) {
    for (let src = 0; src < SCOPE_SOURCES; src++) {
      s.lo[src][s.at] = u.min[src][k];
      s.hi[src][s.at] = u.max[src][k];
    }
    s.at = (s.at + 1) % SCOPE_COLUMNS;
    if (s.count < SCOPE_COLUMNS) s.count++;
  }
  if (columns === 0) return;
  s.frame = u.frame + (columns - 1) * u.bin;
  s.bin = u.bin;
}

/** The trace the mirror holds is void: the engine this view follows changed, or it was replaced. */
function dropScope(): void {
  plain.scope.count = 0;
  plain.scope.epoch++;
}

/**
 * After a frame's events: a clear that took a loop and left no lane holding one hands the recovery its
 * token, bound to this engine; any loop still or again held cancels it (a partial clear, a commit). A
 * lane whose `Cleared` came without its own event yet counts as empty.
 */
function noteClear(): void {
  const loops = plain.state.some((s, i) => holdsLoop(s) && !plain.clearing[i]);
  if (loops) plain.clear = null;
  else if (tookLoop) {
    plain.clear = { gen: plain.resets, rate: engineRate(), loops: plain.cleared.loops };
    plain.cleared = { frame: -1, loops: [] };
  }
}

/**
 * Apply one feed frame, its signal writes as one batch. A `reset` frame REPLACES the view: a lane, the
 * transport or the selection it leaves out goes back to its empty default, the peaks are redrawn from
 * the frame alone, and the settings come from the engine's memory (`adoptSettings`).
 */
function applyFrame(f: FeedFrame): void {
  batch(() => applyFrameNow(f));
}

function applyFrameNow(f: FeedFrame): void {
  const beforeReset = f.reset ? engineSession.clearToken() : null;
  const taking = lanes.findIndex(([info]) => capturing(info().state) && !info().armed && !info().autoArmed);
  if (f.reset || f.catchUp) {
    for (const timer of beatTimers) clearTimeout(timer);
    beatTimers.clear();
  }
  if (f.reset) {
    for (const p of plain.peaks) {
      p.count = 0;
      p.version++;
    }
    for (let i = 0; i < ENGINE_LANES; i++) plain.revision[i]++;
    dropScope();
    dropUnitMeters();
    plain.resets++;
    setFeedResets(plain.resets);
    plain.clearing.fill(false);
    plain.counting = false;
    for (const [, setCounted] of counted) setCounted(false);
    setCountLeft(0);
    for (let i = 0; i < ENGINE_LANES; i++) cancelOverlays(i);
    // The tuner is not kept: a reset frame carries the engine's `Tuner` while it is on, and an engine
    // without one (a new engine, a rebuild) has it off.
    setTuner(false);
  }
  // The device and its clock first: the anchor is read after the frame's events, so a take the events
  // start snaps to the grid it carries.
  // A slot's saved pick stays the one the player asked for, on any device: one the device lacks reads
  // auto there (the status says what each slot reads, `SlotControls.tsx` shows both), and a device that
  // has it again reads it again, as the device side keeps it.
  applyDeviceStatus(f);
  if (f.anchor) plain.clock = f.anchor;
  if (f.reset) adoptSettings(f.settings ?? []);
  // GO LIVE as the engine applied it (a page's first reset disarmed it first: `engineResync`).
  if (f.live) adoptEngineLive(f.live);
  tookLoop = false;
  for (const ev of f.events) {
    applyEvent(ev);
    for (const listener of eventListeners) listener(ev);
  }
  if (f.reset) {
    for (let i = 0; i < ENGINE_LANES; i++) {
      if (!f.events.some((ev) => ev.type === 'Lane' && ev.lane === i)) applyLane(i, 0, EMPTY_INFO);
    }
    if (!f.events.some((ev) => ev.type === 'Transport')) {
      applyEvent({ type: 'Transport', frame: 0, master: 0, bpm: bpm(), meter: FOUR_FOUR, locked: false });
    }
    if (!f.events.some((ev) => ev.type === 'Selected')) setSelectedTrack(0);
    plain.closedAt.fill(0); // a replayed state is no close
    meterAsked = false;
  }
  noteClear();
  // EngineFaulted carries no rate. It belongs to the departing engine, even on a new device.
  for (const d of f.device) applyDeviceEvent(d, beforeReset, taking);
  if (f.status) setEngineRate(f.status.sampleRate);
  // No meter: no device runs, so the input reads silent.
  plain.recordLevel = f.meter?.record ?? 0;
  for (let s = 0; s < ENGINE_SLOTS; s++) {
    // The louder side of the slot's pair (a mono pick's sides are one channel).
    plain.level[s] = f.meter ? Math.max(f.meter.peak[s][0], f.meter.peak[s][1]) : 0;
    plain.untaken[s] = Math.max(plain.untaken[s], plain.level[s]);
    plain.clip[s] = f.meter?.clip[s] ?? false;
    if (plain.clip[s]) plain.clips[s]++;
  }
  judgeSilence(f);
  judgePlayed(performance.now());
  for (const p of f.peaks) applyPeaks(p.lane, p.start, p.count, p.min, p.max, f.catchUp);
  if (f.scope) applyScope(f.scope);
  // The chain per slot (unit contract §2): its report on change and on a reset frame (absent: unchanged);
  // the units' meters into their plain mirror only, as the scope's columns (invariant 6). Only while the
  // row draws the chain (`chainShown`): otherwise the row is the fixed topology and a report is no state of it.
  if (chainShown()) {
    if (f.chains) applyChains(f.chains, f.seq);
    if (f.unitMeters) applyUnitMeters(f.unitMeters);
  }
  // After the frame's events: a reading in the frame that turned the tuner on is shown, one in the frame
  // that turned it off is not.
  if (f.tuner) applyTunerReading(f.tuner);
}

/** Slot `slot`'s input level in the last frame (linear), at least 1 if it carried a clip. */
function inputLevel(slot: number): number {
  return plain.clip[slot] ? Math.max(1, plain.level[slot]) : plain.level[slot];
}

// ── The mix and the modes this store keeps ────────────────────────────────────────────────────────

/** A lane's mix in the wire's shape (`LaneMix`): each effect's params exactly its defs' keys, the pan
 * only off the centre (as the engine writes it). */
function wireMix(volume: number, muted: boolean, dubFeedback: number, pan: number, states: readonly FxState[]): LaneMix {
  const wireFx = FX_META.map((meta, k) => ({
    bypassed: states[k].bypassed,
    params: Object.fromEntries(FX_PARAM_DEFS[meta.kind].map((def) => [def.key, states[k].params[def.key]])),
  }));
  return { volume, muted, dubFeedback, ...(pan === 0 ? {} : { pan }), fx: wireFx };
}

// ── The lane mix: the engine's, and what a mix control shows until the engine has it ──────────────────
//
// A lane's mix (volume, MUTE, DUB FEEDBACK, pan, the five effects) is the one the engine applied, written only
// from the feed: its `Mix` (sent whenever the applied mix changes: a command, COPY, CLEAR, a pedal's MUTE,
// a load) and a reset frame. Every reader reads it but a mix control, which shows its OVERLAY while one is
// set: a gesture (a drag, a held key, a select's change, a bypass press) writes the overlay from the value
// the control shows and sends the command. The overlay holds through the gesture whatever Mix arrives;
// after it, it holds until a Mix whose value equals it (both sides normalised, `sameMixValue`), the failed
// submission of its own latest command, or a cancel: the lane's `Cleared`, a `Copied` into it, an import's
// or recovery's load, a reset frame, the lane going EMPTY, the control's disposal. Only the UI writes these
// values (COPY, CLEAR, a load and a reset are the cancels), so an equal Mix is a safe acknowledgement and
// no timeout is needed. MUTE has no overlay: it sends the engine's toggle, as a pedal does, and shows the
// engine's mute.

/** A lane's mix as this store holds it: the wire's `LaneMix`, its effects as the FX drawer reads them. */
interface MixView {
  readonly volume: number;
  readonly muted: boolean;
  readonly dubFeedback: number;
  /** -1 (hard left) to 1 (hard right); a wire mix without one is centred (0). */
  readonly pan: number;
  readonly fx: readonly FxState[];
}

const defaultMix = (): MixView => ({ volume: 1, muted: false, dubFeedback: 1, pan: 0, fx: defaultFx() });

function sameMix(a: MixView, b: MixView): boolean {
  return (
    a.volume === b.volume &&
    a.muted === b.muted &&
    a.dubFeedback === b.dubFeedback &&
    a.pan === b.pan &&
    a.fx.every((s, k) => {
      const t = b.fx[k];
      const keys = Object.keys(s.params);
      return s.bypassed === t.bypassed && keys.length === Object.keys(t.params).length && keys.every((key) => s.params[key] === t.params[key]);
    })
  );
}

/** Each lane's mix as the engine applied it (the feed's). */
const mixes = Array.from({ length: ENGINE_LANES }, () => createSignal<MixView>(defaultMix(), { equals: sameMix }));

/** Take the engine's mix of `lane`: its own copy (an FX state is never shared with another lane's). */
function adoptMix(lane: number, mix: LaneMix | MixView): void {
  mixes[lane][1]({
    volume: mix.volume,
    muted: mix.muted,
    dubFeedback: mix.dubFeedback,
    pan: mix.pan ?? 0,
    fx: mix.fx.map((s) => ({ bypassed: s.bypassed, params: { ...s.params } })),
  });
  plain.muted[lane] = mix.muted;
}

/** A mix control's key among its lane's overlays: the volume, DUB FEEDBACK, the pan, effect `k`'s bypass
 * (`fx<k>`) or one of its params (`fx<k>.<param>`). */
export type MixKey = 'volume' | 'dubFeedback' | 'pan' | `fx${number}` | `fx${number}.${string}`;

/** A control's overlay: the value its last gesture asked for, and that write's revision. */
interface Overlay {
  readonly value: number | boolean;
  readonly rev: number;
}

type Overlays = Readonly<Partial<Record<MixKey, Overlay>>>;

const overlays = Array.from({ length: ENGINE_LANES }, () => createSignal<Overlays>({}));
/** Per lane, the controls whose gesture runs (a pointer down, a key held): no Mix ends their overlay. */
const holding = Array.from({ length: ENGINE_LANES }, () => new Set<MixKey>());
let overlayRev = 0;

/** The effect index of an `fx…` key and the param it names (none for its bypass). */
function fxKeyOf(key: MixKey): { k: number; param: string | null } | null {
  const m = /^fx(\d+)(?:\.(.+))?$/.exec(key);
  return m ? { k: Number(m[1]), param: m[2] ?? null } : null;
}

/** `key`'s value in `mix`. */
function mixValue(mix: MixView, key: MixKey): number | boolean {
  if (key === 'volume') return mix.volume;
  if (key === 'dubFeedback') return mix.dubFeedback;
  if (key === 'pan') return mix.pan;
  const at = fxKeyOf(key);
  const state = at ? mix.fx[at.k] : undefined;
  if (!at || !state) return NaN;
  return at.param === null ? state.bypassed : (state.params[at.param] ?? NaN);
}

/** The value a setter sends for `key`: the engine's clamp (a value that is no number: the volume and DUB
 * FEEDBACK at unity, the pan centred, an effect param refused, null), an integer param rounded. */
function clampMix(key: MixKey, v: number): number | null {
  if (key === 'volume') return Math.max(0, Math.min(1.5, Number.isFinite(v) ? v : 1));
  if (key === 'dubFeedback') return Math.max(0, Math.min(1, Number.isFinite(v) ? v : 1));
  if (key === 'pan') return Number.isFinite(v) ? Math.max(-1, Math.min(1, v)) + 0 : 0; // -0 as 0

  const at = fxKeyOf(key);
  const meta = at && FX_META[at.k];
  const def = meta && at.param !== null ? FX_PARAM_DEFS[meta.kind].find((d) => d.key === at.param) : undefined;
  if (!def || !Number.isFinite(v)) return null;
  const bounded = Math.max(def.min, Math.min(def.max, v));
  return def.integer ? Math.round(bounded) : bounded;
}

/** An overlay's value and a Mix's are one value: each through the setter's clamp, then as the engine's
 * f32 holds it (a Mix's numbers crossed as f32). */
function sameMixValue(key: MixKey, a: number | boolean, b: number | boolean): boolean {
  if (typeof a === 'boolean' || typeof b === 'boolean') return a === b;
  const norm = (v: number) => {
    const c = clampMix(key, v);
    return c === null ? NaN : Math.fround(c);
  };
  return norm(a) === norm(b);
}

/** What lane `i`'s control `key` shows: its overlay, else the engine's value. */
function shownMix(i: number, key: MixKey): number | boolean {
  const o = overlays[i][0]()[key];
  return o ? o.value : mixValue(mixes[i][0](), key);
}

/** Drop `key`'s overlay on lane `i`: only the one revision `rev` wrote, when given. */
function dropOverlay(i: number, key: MixKey, rev?: number): void {
  const cur = overlays[i][0]();
  const o = cur[key];
  if (!o || (rev !== undefined && o.rev !== rev)) return;
  const next = { ...cur };
  delete next[key];
  overlays[i][1](next);
}

/** A cancel: lane `lane`'s overlays go, and its controls show the engine's mix. */
function cancelOverlays(lane: number): void {
  if (Object.keys(overlays[lane][0]()).length > 0) overlays[lane][1]({});
}

/** A gesture on lane `i`'s control `key`: show `value` and send `command`. Its own failed submission
 * drops the overlay, unless a newer write replaced it. */
function writeMix(i: number, key: MixKey, value: number | boolean, command: EngineCommand): void {
  const rev = ++overlayRev;
  overlays[i][1]((cur) => ({ ...cur, [key]: { value, rev } }));
  // `took` false: the batch was not wholly taken (the native host pushes it command by command and stops
  // at the first refused, keeping the accepted prefix), so this command may still have reached the
  // engine. The overlay goes anyway: if the engine did take it, its Mix brings the value back.
  void sendEngine(command).then((took) => {
    if (!took) dropOverlay(i, key, rev);
  });
}

/** The engine's `Mix` for `lane`: it becomes the lane's mix, and ends each overlay it equals whose
 * gesture is over. */
function applyMix(lane: number, mix: LaneMix): void {
  adoptMix(lane, mix);
  const applied = mixes[lane][0]();
  const cur = overlays[lane][0]();
  const met = (Object.keys(cur) as MixKey[]).filter((key) => {
    const o = cur[key];
    return o !== undefined && !holding[lane].has(key) && sameMixValue(key, o.value, mixValue(applied, key));
  });
  if (met.length === 0) return;
  const next = { ...cur };
  for (const key of met) delete next[key];
  overlays[lane][1](next);
}

/** The mix controls' side of a gesture on lane `i`'s control `key`: it starts (`on`, a pointer down or a
 * key held) or ends. At its end an overlay the engine's mix already equals goes at once: its equal Mix
 * arrived while the gesture held it. */
function holdMix(i: number, key: MixKey, on: boolean): void {
  if (on) {
    holding[i].add(key);
    return;
  }
  holding[i].delete(key);
  const o = overlays[i][0]()[key];
  if (o && sameMixValue(key, o.value, mixValue(mixes[i][0](), key))) dropOverlay(i, key, o.rev);
}

/** Lane `i`'s control `key` was disposed: its gesture and overlay end with it. */
function dropMix(i: number, key: MixKey): void {
  holding[i].delete(key);
  dropOverlay(i, key);
}

/**
 * A reset frame: take over the settings the engine remembers (one missing from `settings` is at the
 * engine's default, which is the UI's) instead of pushing the UI's, so a WebView reload keeps a
 * playing session's mix and modes. A lane's mix from here stands only where the frame has no `Mix` for
 * the lane: its Mix events, applied after this, are the mix the engine last applied. The UI still sends what it persists and the engine lacks (the master
 * and click volumes, FADE's bars and the input sends on a first launch) and what it owns: the note
 * target and the slot gains, and on the page's first reset no live slot (`engineResync`; the frame's
 * `live` then shows what the engine applied).
 */
function adoptSettings(settings: readonly EngineCommand[]): void {
  setMasterMutedSignal(false);
  setMetronomeSignal(false);
  setLoopEndStopSignal(false);
  setFixedLengthSignal(false);
  setFixedBarsSignal(4);
  setRetakeSignal(false);
  setAutoRecordSignal(false);
  setAutoSensitivitySignal(AUTO_RECORD_DEFAULT_SENSITIVITY);
  // A lane's mix from the settings, for a lane the reset frame has no `Mix` for (its Mix events follow).
  const laneMixes = Array.from({ length: ENGINE_LANES }, () => ({ volume: 1, muted: false, dubFeedback: 1, pan: 0, fx: defaultFx() }));
  let masterKnown = false;
  let clickKnown = false;
  let fadeKnown = false;
  // The host keeps a known meter, including 4/4 after a SetMeter (`settings.rs`); its value comes on
  // the frame's `Transport`.
  let meterKnown = false;
  const sendsKnown = new Set<string>();
  const slotGains: [number | null, number | null] = [null, null];
  for (const c of settings) {
    if (typeof c === 'string') continue;
    if ('SetSlotGain' in c) {
      const [slot, gain] = c.SetSlotGain;
      if ((slot === 0 || slot === 1) && Number.isFinite(gain)) slotGains[slot] = gain;
    } else if ('SetMasterVolume' in c) {
      masterKnown = true;
      setMasterVolumeSignal(c.SetMasterVolume);
      writeStoredNumber(MASTER_KEY, c.SetMasterVolume);
    } else if ('SetClickVolume' in c) {
      clickKnown = true;
      setClickVolumeSignal(c.SetClickVolume);
      writeStoredNumber(CLICK_KEY, c.SetClickVolume);
    } else if ('SetInputSend' in c) {
      sendsKnown.add(c.SetInputSend[0]);
      adoptInputSend(c.SetInputSend[0], c.SetInputSend[1]);
    } else if ('SetInputSendParam' in c) {
      sendsKnown.add(c.SetInputSendParam[0]);
      adoptInputSendParam(c.SetInputSendParam[0], c.SetInputSendParam[1]);
    } else if ('SetMasterMute' in c) setMasterMutedSignal(c.SetMasterMute);
    else if ('SetMetronome' in c) setMetronomeSignal(c.SetMetronome);
    else if ('SetLoopEndStop' in c) setLoopEndStopSignal(c.SetLoopEndStop);
    else if ('SetFixedLength' in c) setFixedLengthSignal(c.SetFixedLength);
    else if ('SetFixedBars' in c) setFixedBarsSignal(c.SetFixedBars);
    else if ('SetMeter' in c) meterKnown = true;
    else if ('SetFadeBars' in c) {
      fadeKnown = true;
      adoptFadeBars(c.SetFadeBars);
    }
    else if ('SetRetake' in c) setRetakeSignal(c.SetRetake);
    else if ('SetAutoRecord' in c) setAutoRecordSignal(c.SetAutoRecord);
    else if ('SetAutoSensitivity' in c) setAutoSensitivitySignal(c.SetAutoSensitivity);
    else if ('SetVolume' in c) laneMixes[c.SetVolume[0]].volume = c.SetVolume[1];
    else if ('SetMute' in c) laneMixes[c.SetMute[0]].muted = c.SetMute[1];
    else if ('SetDubFeedback' in c) laneMixes[c.SetDubFeedback[0]].dubFeedback = c.SetDubFeedback[1];
    else if ('SetPan' in c) laneMixes[c.SetPan[0]].pan = c.SetPan[1];
    else if ('SetFxBypass' in c) {
      const [l, kind, bypassed] = c.SetFxBypass;
      const k = FX_META.findIndex((m) => m.kind === kind);
      laneMixes[l].fx[k].bypassed = bypassed;
    } else if ('SetFxParam' in c) {
      const [l, key, value] = c.SetFxParam;
      const k = FX_META.findIndex((m) => FX_PARAM_DEFS[m.kind].some((d) => d.key === key));
      laneMixes[l].fx[k].params[key] = value;
    }
    // The tempo and the selection arrive as events; the note target and the slots are the UI's.
  }
  laneMixes.forEach((m, i) => adoptMix(i, m));
  const lacking: EngineCommand[] = [];
  if (!masterKnown) lacking.push({ SetMasterVolume: masterVolume() });
  if (!clickKnown) lacking.push({ SetClickVolume: clickVolume() });
  if (!fadeKnown) lacking.push({ SetFadeBars: fadeBars() });
  const kept = storedMeter();
  meterAsked = !meterKnown && kept !== FOUR_FOUR;
  if (meterAsked) lacking.push({ SetMeter: [kept.num, kept.den] });
  // The input sends the engine lacks: values first, so a send that comes on comes on with them. In chain
  // mode every legacy send goes off instead, whatever the engine kept (unit contract §6: their values are
  // units now, `rig-record.ts`), and nothing of theirs is adopted or stored (`adoptInputSend`).
  resetSlotGains = slotGains;
  if (chainShown()) {
    for (const id of INPUT_SENDS) lacking.push({ SetInputSend: [id, false] });
  } else {
    for (const d of INPUT_SEND_PARAMS) {
      if (!sendsKnown.has(d.key)) lacking.push({ SetInputSendParam: [d.key, inputSendValues[d.key][0]()] });
    }
    for (const id of INPUT_SENDS) {
      if (!sendsKnown.has(id)) lacking.push({ SetInputSend: [id, inputSendOn[id][0]()] });
    }
  }
  const sent = sendEngine(...lacking);
  // D11: refused (or refused partly), the send-off alone goes again a short backoff apart until taken, this
  // engine's reset frame the latest and its device running, with no cap and one log line at 10 s
  // (`resendUntilTaken`); a later reset frame's own send-off takes over. Each resend is a batch of its own
  // (`sendEngineAlone`), so "taken" means those four, never a batch they shared with other commands. It covers a
  // DEV process whose earlier page ran legacy (the native rig's restore sends its own, D1). The other lacking
  // settings go again at the next reset frame, as ever.
  if (chainShown()) {
    const reset = plain.resets;
    const off = INPUT_SENDS.map((id): EngineCommand => ({ SetInputSend: [id, false] }));
    void sent.then((took) => took || resendUntilTaken("the legacy sends' send-off", () => sendEngineAlone(...off), () => plain.resets === reset && device() !== null));
  }
  engineResync(plain.resets === 1);
}

/** Each slot's gain as the latest reset frame's settings replay it (`SetSlotGain`), null where none. */
let resetSlotGains: [number | null, number | null] = [null, null];
/** The slot gains the engine kept, as the latest reset frame replayed them: in chain mode the fader shows
 * them (`instrument.ts` `engineResync`). */
export const reportedSlotGains = (): [number | null, number | null] => [...resetSlotGains];

const clampLane = (i: number) => Math.max(0, Math.min(ENGINE_LANES - 1, Math.trunc(i)));

/** The volume fader of lane `i` (0..1.5). */
function setVolume(i: number, v: number): void {
  const value = clampMix('volume', v) ?? 1;
  writeMix(i, 'volume', value, { SetVolume: [i, value] });
}

/** DUB FEEDBACK of lane `i`, clamped to 0..1 as the engine clamps it. */
function setDubFeedback(i: number, v: number): void {
  const value = clampMix('dubFeedback', v) ?? 1;
  writeMix(i, 'dubFeedback', value, { SetDubFeedback: [i, value] });
}

/** The pan of lane `i`, -1 (hard left) to 1 (hard right), clamped as the engine clamps it (a value that
 * is no number centres it). */
function setPan(i: number, v: number): void {
  const value = clampMix('pan', v) ?? 0;
  writeMix(i, 'pan', value, { SetPan: [i, value] });
}

function setFxBypass(i: number, fxIndex: number, bypassed: boolean): void {
  const meta = FX_META[fxIndex];
  if (!meta) return;
  writeMix(i, `fx${fxIndex}`, bypassed, { SetFxBypass: [i, meta.kind, bypassed] });
}

function setFxParam(i: number, fxIndex: number, key: string, value: number): void {
  const mixKey: MixKey = `fx${fxIndex}.${key}`;
  const applied = clampMix(mixKey, value);
  if (applied === null) return;
  writeMix(i, mixKey, applied, { SetFxParam: [i, key as FxParamId, applied] });
}

/**
 * The bars a later take records over a loop of `loopBars` whole bars when `requested` are asked for: the
 * engine's `later_take_bars` (`src-tauri/crates/lf-engine/src/grid.rs`). Up to the loop, the request (a
 * shorter take repeats across the loop); past it, a multiply: whole loops, floored, at most the largest
 * multiple within `maxBars`. No loop yet (`loopBars` 0): the request within [1, maxBars].
 */
export function laterTakeBars(requested: number, loopBars: number, maxBars: number): number {
  if (loopBars < 1) return clampBars(requested, maxBars);
  if (requested <= loopBars) return clampBars(requested, loopBars);
  return Math.min(Math.floor(requested / loopBars), Math.max(1, Math.floor(maxBars / loopBars))) * loopBars;
}

/** The longest FIXED take, as the engine's `next_take_max_bars` rules it: before a loop, the whole bars the
 * lane buffer holds at this tempo, meter and rate (at most `MAX_FIXED_BARS`); over one of whole bars, the
 * longest multiply of it within that; over one of no whole number of bars (a foreign import), its whole
 * bars. Reactive. */
function nextTakeMaxBars(): number {
  const master = masterFrames();
  const rate = engineSampleRate();
  const fpb = framesPerBar(bpm(), rate, meter().beats);
  if (master > 0 && master % fpb !== 0) return Math.min(MAX_FIXED_BARS, maxWholeBars(master, fpb));
  const bufferBars = Math.min(MAX_FIXED_BARS, maxWholeBars(Math.ceil(LANE_BUFFER_SECONDS * rate), fpb));
  return master > 0 ? laterTakeBars(MAX_FIXED_BARS, master / fpb, bufferBars) : bufferBars;
}

/** The bars the next FIXED take records, as the engine's `configure_end` bounds it with FIXED on and
 * RETAKE off (the take chain's case): FIXED's bars before a loop, a later take's over one. Reactive. */
function fixedTakeBars(): number {
  const master = masterFrames();
  if (master <= 0) return clampBars(fixedBars(), nextTakeMaxBars());
  const fpb = framesPerBar(bpm(), engineSampleRate(), meter().beats);
  const max = nextTakeMaxBars();
  return master % fpb === 0 ? laterTakeBars(fixedBars(), master / fpb, max) : clampBars(fixedBars(), max);
}

/** The take chain hands off only where FIXED's take fits the loop (the engine's `configure_end`): no
 * loop yet, or the take repeats across the loop, or is whole loops long. Reactive. */
function chainFits(): boolean {
  const master = masterFrames();
  if (master <= 0) return true;
  const take = fixedTakeBars() * framesPerBar(bpm(), engineSampleRate(), meter().beats);
  return take % master === 0 || master % take === 0;
}

/** The window a later take records, as the engine's `configure_end` bounds it: FIXED's bars as a later
 * take records them (past the loop, a multiply), the loop under RETAKE (it rolls at the loop's length)
 * or over a loop of no whole number of bars; 0 for a free take (E10), which runs until the press and
 * whose length the stop picks. */
function laterTakeFrames(): number {
  const master = plain.master;
  if (master <= 0 || retake()) return master;
  const fpb = framesPerBar(bpm(), engineSampleRate(), meter().beats);
  if (!fixedLength()) return master % fpb === 0 ? 0 : master;
  const max = nextTakeMaxBars();
  const bars = master % fpb === 0 ? laterTakeBars(fixedBars(), master / fpb, max) : clampBars(fixedBars(), max);
  return bars * fpb;
}

/** TRIM (F16): lane `i` keeps its first `bars` bars as heard, repeated across the loop; one UNDO gives
 * the loop back. The engine judges it and names a refusal on the feed. */
export function trimLane(i: number, bars: number): void {
  sendEngine({ Trim: [clampLane(i), Math.max(1, Math.round(bars))] });
}

/** FADE, the command bar's. The engine judges a press and names a refusal on the feed. */
export const engineFade = {
  /** FADE's length in bars (one of `FADE_BARS`). */
  bars: fadeBars,
  setBars: (n: number): void => {
    adoptFadeBars(n);
    sendEngine({ SetFadeBars: fadeBars() });
  },
  /** Every playing lane fades out over the bars and stops on the bar line; a second press stops them now. */
  fadeAll: (): void => void sendEngine({ Action: 'FadeAll' }),
  /** Some lane is fading. */
  fading: (): boolean => lanes.some(([track]) => track().fading),
};

/** DUB FEEDBACK per lane, the FX drawer's control: what it shows (`shownMix`) and its gesture. */
export const engineDubFeedback = {
  value: (i: number): number => shownMix(i, 'dubFeedback') as number,
  set: setDubFeedback,
};

/** The `looper` the UI reads (`audio.ts`). */
export const engineLooper = {
  trackCount: ENGINE_LANES as typeof ENGINE_LANES,
  recDub: async (i: number): Promise<void> => void sendEngine({ RecDub: i }),
  playStop: (i: number): void => void sendEngine({ PlayStop: i }),
  stop: (i: number): void => void sendEngine({ Stop: i }),
  undoLastOverdub: (i: number): void => void sendEngine({ Undo: i }),
  reverse: (i: number): void => void sendEngine({ Reverse: i }),
  copy: (i: number): void => void sendEngine({ Copy: i }),
  copyWide: (i: number): void => void sendEngine({ CopyWide: i }),
  clear: (i: number): void => void sendEngine({ Clear: i }),
  /** The take chain's mark on lane `i` (`SetChain`): the engine applies it only while the lane is EMPTY;
   * the key shows the feed's `chained`, never this send. */
  setChain: (i: number, on: boolean): void => void sendEngine({ SetChain: [clampLane(i), on] }),
  stopAll: (): void => void sendEngine('StopAll'),
  playAll: (): void => void sendEngine('PlayAll'),
  clearAll: (): void => void sendEngine('ClearAll'),
  loopEndStopEnabled: loopEndStop,
  /** END STOP's press: the engine's toggle (`toggleSetting`). The setters below are for scripts. */
  toggleLoopEndStop: (): void => toggleSetting('EndStop'),
  setLoopEndStopEnabled: (on: boolean): void => {
    setLoopEndStopSignal(on);
    sendEngine({ SetLoopEndStop: on });
  },
  retakeEnabled: retake,
  /** RETAKE's press: the engine's toggle, refused while a take records. */
  toggleRetake: (): void => toggleSetting('Retake'),
  setRetakeEnabled: (on: boolean): void => {
    setRetakeSignal(on);
    sendEngine({ SetRetake: on });
  },
  selectedTrack,
  selectTrack: (i: number): void => void sendEngine({ SelectTrack: clampLane(i) }),
  track: (i: number): Accessor<TrackView> => lanes[i][0],
  trackInfo: (i: number): TrackView => lanes[i][0](),
  /** Lane `i` waits behind a count-in the engine runs (reactive; the draw loop reads `countingValue`). */
  trackCounted: (i: number): boolean => counted[i][0](),
  /** Lane `i`'s take in flight has had a whole bar with an input live and no sound yet (`judgeSilence`). */
  takeUnheard: (i: number): boolean => unheard[i][0](),
  masterLengthFrames: masterFrames,
  /** MIC, reached here only by the native probes (the player sets a slot to Off and goes live): the
   * device input dry through a slot without a plugin, set outright and true once the host took it
   * (`setEngineInput`). */
  inputArmed: engineInputLive,
  setInput: setEngineInput,
  peaksInto,
  scopeInto,
  /** The live scope taps on or off (`SetScope`). Its one caller is `src/app.tsx`, the always mounted
   * owner, which asks for them while a look that draws the columns shows and turns them off again
   * (why there and not in the stage view: its comment). A remembered host setting, so a rebuilt
   * engine gets it back, while `adoptSettings` ignores it: the owner sends the state it wants after
   * the feed's first reset instead of trusting the engine's. */
  setScope: (on: boolean): Promise<boolean> => sendEngine({ SetScope: on }),
  /** The tuner is on, as the engine's `Tuner` said: the tuner overlay shows exactly while it is. Its press
   * is the `tunerToggle` action (`src/app/actions.ts`: N, the command bar's key, a learned pedal). */
  tunerOn,
  /** Close the tuner outright (`SetTuner(false)`): Escape and the tuner's own close. Two quick ones never
   * reopen it, as two presses would; the overlay closes on the engine's `Tuner`. */
  closeTuner: (): void => void sendEngine({ SetTuner: false }),
  /** The tuner's last reading, for its draw loop (`TunerReading`): no signal read. */
  tunerInto,
  phaseValue,
  /** The input level (linear; at least 1 while the last frame carried a clip): slot `slot`'s, else the
   * louder slot's (stage view and device probes). */
  levelValue: (slot?: 0 | 1): number => (slot === undefined ? Math.max(inputLevel(0), inputLevel(1)) : inputLevel(slot)),
  /** The command bar's record tap, independent of the raw input meters. */
  recordLevel: (): number => plain.recordLevel,
  /** Slot `slot`'s loudest input level (linear) since the last take, then 0 until a frame arrives: its
   * one reader is the slot card's meter, whose held peak must not miss a frame between two draws. */
  takePeak: (slot: 0 | 1): number => {
    const peak = plain.untaken[slot];
    plain.untaken[slot] = 0;
    return peak;
  },
  /** The frames that carried a clip on slot `slot`'s input so far: a change since the last read is a clip. */
  clipCount: (slot: 0 | 1): number => plain.clips[slot],
  stateOf: (i: number): TrackState => plain.state[i] ?? 'EMPTY',
  mutedOf: (i: number): boolean => plain.muted[i] ?? false,
  waitingOf: (i: number): boolean => plain.waiting[i] ?? false,
  /** A count-in runs (from its first beat's arrival), for the draw loop: no signal read. */
  countingValue: (): boolean => plain.counting,
  takeFramesValue: (i: number) => plain.takeFrames[i],
  recHeadFrac,
  recSpanFrames,
  /** When lane `i`'s take closed into the loop it plays (`Date.now()`'s clock), or 0; and the frame its
   * overdub began on. For the stage's Solid side: plain reads, current by the time the lane's state is. */
  closedAtMs: (i: number): number => plain.closedAt[i] ?? 0,
  dubStartFrame: (i: number): number => plain.dubStart[i] ?? 0,
  masterFramesValue: (): number => plain.master,
  /** The master grid's anchor (`lf_engine::Overview::grid`): loop position 0 plays at
   * `gridValue() + k * masterFramesValue()`. The draw loop places a frame-stamped scope column on the
   * loop with it, the way `phaseValue` places the playhead; no signal read. */
  gridValue: (): number => plain.clock.grid,
  /** The device frame heard now, whole: the draw loop judges a scope column's age by it (invariant 6: no signal read). */
  heardFrameValue: (): number => Math.round(heardFrame()),
  /** Lane `i`'s effects as the engine applied them. */
  fxState: (i: number): readonly FxState[] => mixes[i][0]().fx,
  setFxBypass,
  setFxParam,
  setVolume,
  setPan,
  /** MUTE's press: the engine's toggle, as a pedal's (the engine refuses it on an EMPTY lane). */
  toggleMute: (i: number): void => void sendEngine({ ActionOn: [i, 'Mute'] }),
  /** Mute lane `i` or not, outright: for scripts (the native probes), not a control. */
  setMute: (i: number, on: boolean): void => void sendEngine({ SetMute: [i, on] }),
  /** Lane `i`'s volume, mute and pan as the engine applied them. */
  trackVolume: (i: number): number => mixes[i][0]().volume,
  trackMuted: (i: number): boolean => mixes[i][0]().muted,
  trackPan: (i: number): number => mixes[i][0]().pan,
  /** What lane `i`'s mix control `key` shows (the volume, DUB FEEDBACK, the pan, an effect's param): its
   * gesture's overlay, else the engine's value. */
  mixShown: (i: number, key: 'volume' | 'dubFeedback' | 'pan' | `fx${number}.${string}`): number => shownMix(i, key) as number,
  /** What effect `k`'s bypass key on lane `i` shows, as `mixShown`. */
  fxBypassShown: (i: number, k: number): boolean => shownMix(i, `fx${k}`) as boolean,
  holdMix,
  dropMix,
  fixedLengthEnabled: fixedLength,
  /** FIXED's press: the engine's toggle, refused while a take records or RETAKE overrides it. */
  toggleFixedLength: (): void => toggleSetting('Fixed'),
  setFixedLengthEnabled: (on: boolean): void => {
    setFixedLengthSignal(on);
    sendEngine({ SetFixedLength: on });
  },
  fixedLengthBars: fixedBars,
  nextTakeMaxBars,
  fixedTakeBars,
  chainFits,
  setFixedLengthBars: (n: number): void => {
    const bars = Math.max(1, Math.min(MAX_FIXED_BARS, Math.round(n)));
    setFixedBarsSignal(bars);
    sendEngine({ SetFixedBars: bars });
  },
  autoRecordEnabled: autoRecord,
  /** AUTO REC's press: the engine's toggle, refused while a take records or once a loop locked the tempo. */
  toggleAutoRecord: (): void => toggleSetting('AutoRec'),
  setAutoRecordEnabled: (on: boolean): void => {
    setAutoRecordSignal(on);
    sendEngine({ SetAutoRecord: on });
  },
  autoRecordSensitivity: autoSensitivity,
  setAutoRecordSensitivity: (n: number): void => {
    const finite = Number.isFinite(n) ? n : autoSensitivity();
    const sensitivity = Math.max(1, Math.min(100, Math.round(finite)));
    setAutoSensitivitySignal(sensitivity);
    sendEngine({ SetAutoSensitivity: sensitivity });
  },
};

// ── Session: export, recovery and import (`src/session/session-source.ts`) ─────────────────────────

const FROM_SNAPSHOT = { Playing: 'PLAYING', Stopped: 'STOPPED', Overdubbing: 'OVERDUBBING' } as const;
const TO_LOAD = { PLAYING: 'Playing', STOPPED: 'Stopped' } as const;

/** The committed lanes: the engine's PCM (play order), each with its mix as the engine applied it where
 * the snapshot pinned the loops (the mix the wet master renders with); with `master`, the engine's wet
 * master too (or why it has none). A fader moved after the pin (the copy and the render take seconds)
 * changes neither. */
async function exportSnapshot(options: { master?: boolean } = {}): Promise<StemSnapshot> {
  // Do not attach a later take's label to an earlier pin while the engine copies the PCM.
  const tags = plain.state.map((_, i) => trackTags(i));
  const { header, pcm, master } = decodeSnapshot(await platform.engine.snapshot(options.master === true));
  return {
    ...(master ? { master } : {}),
    ...(header.masterError !== undefined ? { masterError: header.masterError } : {}),
    sampleRate: header.rate,
    masterLengthFrames: header.masterLengthFrames,
    bpm: header.bpm,
    meter: header.meter,
    tracks: header.tracks.map((t, k) => ({
      index: t.index,
      pcm: pcm[k],
      sounds: tags[t.index] === trackTags(t.index) ? tags[t.index] : undefined,
      volume: t.mix.volume,
      muted: t.mix.muted,
      reversed: t.reversed,
      fx: validateFxStates(t.mix.fx, `snapshot: track ${t.index + 1}`),
      dubFeedback: t.mix.dubFeedback,
      pan: t.mix.pan ?? 0,
      state: FROM_SNAPSHOT[t.state],
    })),
  };
}

/**
 * Load a session into an all-empty engine: the loops and each lane's mix go to the engine in one load
 * (which sets and locks the tempo, sets each lane's mix and starts the PLAYING lanes together, so the
 * first loaded sample plays at its saved level), then, once the engine took it, the mix to this store.
 * Checks the payload before sending anything; the engine checks again.
 */
async function loadSession(payload: LoadSessionPayload): Promise<void> {
  const rate = device()?.sampleRate;
  if (!rate) throw new Error('loadSession: no audio device is open');
  const { bpm, bars, masterLengthFrames: master, tracks } = payload;
  const timeSig = payload.meter ?? FOUR_FOUR;
  if (!Array.isArray(tracks) || tracks.length < 1) throw new Error('loadSession: payload has no tracks');
  if (!Number.isInteger(bpm) || bpm < 40 || bpm > 300) throw new Error(`loadSession: bpm must be an integer in 40..300, got ${bpm}`);
  if (!Number.isInteger(bars) || bars < 1) throw new Error(`loadSession: bars must be a positive integer, got ${bars}`);
  const expected = bars * framesPerBar(bpm, rate, timeSig.beats);
  if (master !== expected) {
    throw new Error(`loadSession: BPM, ${timeSig.num}/${timeSig.den} bars and masterLengthFrames disagree (expected ${expected}, got ${master})`);
  }
  const seen = new Set<number>();
  const loaded = tracks.map((t) => {
    if (!Number.isInteger(t.index) || t.index < 0 || t.index >= ENGINE_LANES) throw new Error(`loadSession: track index ${t.index} out of range`);
    if (seen.has(t.index)) throw new Error(`loadSession: duplicate track index ${t.index}`);
    seen.add(t.index);
    if (t.pcm.length !== 1 && t.pcm.length !== 2) throw new Error(`loadSession: track ${t.index + 1} has ${t.pcm.length} channels, expected 1 or 2`);
    for (const c of t.pcm) {
      if (c.length !== master) throw new Error(`loadSession: track ${t.index + 1} pcm is ${c.length} frames, expected ${master}`);
    }
    const state = t.state ?? 'PLAYING';
    if (state !== 'PLAYING' && state !== 'STOPPED') throw new Error(`loadSession: track ${t.index + 1} state must be PLAYING or STOPPED`);
    const states = validateFxStates(t.fx, `loadSession: track ${t.index + 1}`);
    // A session saved before DUB FEEDBACK sums, as it did; one saved before pan is centred.
    const pan = clampMix('pan', t.pan ?? 0) ?? 0;
    const mix = wireMix(Math.max(0, Math.min(1.5, t.volume)), t.muted, Math.max(0, Math.min(1, t.dubFeedback ?? 1)), pan, states);
    return { index: t.index, pcm: t.pcm, reversed: t.reversed, state, fx: states, mix };
  });
  const header: LoadHeader = {
    bpm,
    // A 4/4 header names no meter, as one from before meters.
    ...(timeSig === FOUR_FOUR ? {} : { meter: timeSig }),
    bars,
    masterLengthFrames: master,
    tracks: loaded.map((t) => ({ index: t.index, frames: master, channels: t.pcm.length === 1 ? 1 : 2, reversed: t.reversed, state: TO_LOAD[t.state], mix: t.mix })),
  };
  // A one-channel track goes as it is: the engine plays it on both sides.
  await platform.engine.loadSession(encodeSessionBytes(header, loaded.flatMap((t) => t.pcm)));
  loadTags(tracks);
  // The engine applied the mix with the loops, and each loaded lane's `Mix` shows it; a control's pending
  // gesture is over (a refused load changes nothing).
  for (let i = 0; i < ENGINE_LANES; i++) cancelOverlays(i);
}

/** The engine as export, recovery and import read and write it. */
export const engineSession: SessionSource = {
  trackCount: ENGINE_LANES,
  stateOf: (i) => plain.state[i] ?? 'EMPTY',
  trackInfo: (i) => lanes[i][0](),
  revision: (i) => plain.revision[i] ?? 0,
  takes: () => plain.takes,
  // A new engine since (a reset frame) voids it: its empty lanes are not the player's clear.
  clearToken: (): ClearToken | null => (plain.clear?.gen === plain.resets ? plain.clear : null),
  spendClear: (token) => {
    if (plain.clear === token) plain.clear = null;
  },
  trackVolume: (i) => mixes[i][0]().volume,
  trackMuted: (i) => mixes[i][0]().muted,
  trackDubFeedback: (i) => mixes[i][0]().dubFeedback,
  trackPan: (i) => mixes[i][0]().pan,
  fxState: (i) => mixes[i][0]().fx,
  masterFramesValue: () => plain.master,
  exportSnapshot,
  async loadSession(payload) {
    if (!plain.state.every((s) => s === 'EMPTY')) {
      throw new Error('loadSession: import never overwrites a session; clear all tracks first');
    }
    await loadSession(payload);
  },
  sampleRate: () => engineSampleRate(),
  masterLevel: () => (masterMuted() ? 0 : masterVolume()),
};

// ── clock and master ──────────────────────────────────────────────────────────────────────────────

const clampBpm = (n: number) => Math.max(40, Math.min(300, Math.round(n)));

/** SetBpm, unless the tempo is locked. The feed's Transport echoes the tempo the engine took: without a device
 * there is none, and the host would hold a tempo nobody sees for the engine that comes. */
function setBpm(n: number): void {
  if (bpmLocked() || !device() || !Number.isFinite(n)) return;
  const clamped = clampBpm(n);
  if (clamped !== bpm()) sendEngine({ SetBpm: clamped });
}

/** Send SetMeter unless the tempo (and meter) is locked or no device runs (`setBpm`). Only the feed's Transport
 * shows and keeps the meter the engine applied. */
function setMeter(m: TimeSignature): void {
  if (bpmLocked() || !device() || !TIME_SIGNATURES.includes(m) || m === meter()) return;
  sendEngine({ SetMeter: [m.num, m.den] });
}

// Tap tempo stays in the UI: it averages the taps and sends SetBpm.
const TAP_RESET_MS = 2000;
const TAP_MAX_HISTORY = 8;
let tapTimes: number[] = [];

function tap(now?: number): number {
  if (!device()) return bpm(); // nor does a tap count towards the tempo of a later one (`setBpm`)
  const t = now ?? performance.now();
  const last = tapTimes[tapTimes.length - 1];
  if (last !== undefined && t - last > TAP_RESET_MS) {
    tapTimes = [t];
    return bpm();
  }
  tapTimes = [...tapTimes, t].slice(-TAP_MAX_HISTORY);
  if (tapTimes.length >= 2) setBpm(60000 / averageInterval(tapTimes));
  return bpm();
}

/** The `clock` the UI reads (`audio.ts`). */
export const engineClock = {
  bpm,
  setBpm,
  tap,
  /** The engine's pulse runs whenever a device does. */
  running: (): boolean => device() !== null,
  bpmLocked,
  /** The meter and its picker: it locks with the tempo. TAP and BPM count its `beats`. */
  meter,
  setMeter,
  meters: TIME_SIGNATURES,
  /** The counted beat in the bar the engine last made heard (0 .. `meter().beats` - 1). */
  beat,
  countLeft,
  metronomeOn: metronome,
  /** CLICK's press: the engine's toggle (`toggleSetting`). `setMetronome` is for scripts. */
  toggleMetronome: (): void => toggleSetting('Click'),
  setMetronome: (on: boolean): void => {
    setMetronomeSignal(on);
    sendEngine({ SetMetronome: on });
  },
  clickVolume,
  setClickVolume: (v: number): void => {
    const clamped = Math.max(0, Math.min(1, v));
    setClickVolumeSignal(clamped);
    writeStoredNumber(CLICK_KEY, clamped);
    sendEngine({ SetClickVolume: clamped });
  },
};

/** The `master` the UI reads (`audio.ts`). */
export const engineMaster = {
  volume: masterVolume,
  setVolume: (v: number): void => {
    const clamped = Math.max(0, Math.min(1, v));
    setMasterVolumeSignal(clamped);
    writeStoredNumber(MASTER_KEY, clamped);
    sendEngine({ SetMasterVolume: clamped });
  },
  muted: masterMuted,
  setMuted: (on: boolean): void => {
    setMasterMutedSignal(on);
    sendEngine({ SetMasterMute: on });
  },
};

// ── The device ────────────────────────────────────────────────────────────────────────────────────

/** The device that runs, or null. */
export const engineDevice = device;

/** Reset frames the feed has delivered, 0 before its first. An owner whose command must not reach the
 * engine before the feed has said what the engine has waits for this: `adoptSettings` takes the
 * engine's remembered settings on that frame, and `verify/probes/engine-seam.mjs` holds the UI to
 * sending nothing ahead of it. `SetScope` is the one such owner (`src/app.tsx`). */
export const engineResets = feedResets;

// Why no device runs: the last failed open's error text, or the lost device's reason (the feed's
// `Lost`), until an open succeeds. While no device runs, the command-bar lamp, Audio Settings, the
// plugin slots and the rescan button say so instead of reading as "starting" or "no plugins".
const [openFailure, setOpenFailure] = createSignal<string | null>(null);

/** The last failed open's or lost device's reason, null once an open succeeded. Read it with
 * `engineDevice()`: a failed switch, or the owner reopening a lost device on its own, leaves a device
 * running with this still set. */
export const engineOpenFailure = openFailure;

/** The engine's rate, the UI's frame conversions read it: the running device's, else the one the engine
 * kept when its device stopped; 48 kHz until one runs (nothing is on the grid before then). */
export function engineSampleRate(): number {
  return device()?.sampleRate ?? engineRate();
}

/** A sample rate as the player reads it: "44.1 kHz". */
function kHz(rate: number): string {
  return `${rate / 1000} kHz`;
}

function deviceLabel(s: DeviceStatus): string {
  // An output-only device has no input name.
  return !s.inputOpen || s.inputName === s.outputName ? s.outputName : `${s.inputName} → ${s.outputName}`;
}

let openTail: Promise<unknown> = Promise.resolve();

/**
 * Hold every device open, switch and pick on the open queue (`serialize`: boot's `openEngineDevice`, Audio
 * Settings' reopen, an ASIO driver switch) until `until` settles, either way. Chain mode's boot holds them
 * on the native rig's open (`rig-recall.ts` `openRig`: its answer, its rejection or its timeout): on `present`
 * native seeds the slot levels and the send-off before it answers, so the first device replays them (SEAT-B).
 */
export function holdDeviceOpens(until: Promise<unknown>): void {
  const settled = until.then(
    () => undefined,
    () => undefined,
  );
  openTail = openTail.then(() => settled);
}

/** The saved picks that name a device. */
type DevicePicks = Pick<
  AudioDeviceSettings,
  'inputDeviceId' | 'inputChannel' | 'slotInputChannels' | 'outputDeviceId' | 'bufferFrames' | 'sampleRate' | 'asioEnabled'
>;

/** A device as this store asks for it: the request, and the picks that named it. */
interface DeviceChoice {
  request: DeviceRequest;
  picks: DevicePicks;
}

/** A device choice that runs. */
type Running = DeviceChoice & { status: DeviceStatus };

/** The device that runs, as this store opened it. A switch the player declines, one whose recovery save
 * fails, or one that fails to open puts its picks back. */
let opened: DeviceChoice | null = null;

/** `choice` with each slot's input pick `picks` (switched in place). */
function withSlotPicks(choice: DeviceChoice, picks: readonly [InputPick, InputPick]): DeviceChoice {
  const { backend, input, output, buffer, sampleRate } = choice.request;
  return {
    request: { backend, input, output, buffer, sampleRate, inputChannels: [picks[0], picks[1]] },
    picks: { ...choice.picks, slotInputChannels: [picks[0], picks[1]] },
  };
}

/** The device the saved picks name; `route`: on these JACK endpoints, whatever a System default would take now.
 * A side `route` leaves null is the saved pick's: a null request makes JACK choose, a microphone too. */
function picked(edit?: DeviceEdit, route?: KeptRoute): DeviceChoice {
  const s = { ...readAudioDeviceSettings(), ...edit };
  const asio = !jackHost && usingAsio();
  return {
    request: {
      backend: jackHost ? 'Jack' : asio ? 'Asio' : 'Wasapi',
      input: route?.input ?? (asio ? null : s.inputDeviceId || null),
      output: route?.output ?? (asio ? null : s.outputDeviceId || null),
      inputChannels: [s.slotInputChannels[0], s.slotInputChannels[1]],
      buffer: s.bufferFrames,
      sampleRate: jackHost ? null : s.sampleRate,
    },
    picks: {
      inputDeviceId: s.inputDeviceId,
      inputChannel: s.inputChannel,
      slotInputChannels: s.slotInputChannels,
      outputDeviceId: s.outputDeviceId,
      bufferFrames: s.bufferFrames,
      sampleRate: s.sampleRate,
      asioEnabled: s.asioEnabled,
    },
  };
}

/**
 * Open (or switch to) the device Audio Settings names: ASIO's cached driver when the ASIO tier is in
 * use, else the saved WASAPI endpoints; the saved channel, buffer and rate pick either way. Serialized, so rapid
 * picks land in order. Resolves null (and toasts) when the device did not open; the picks go back to
 * the device that runs.
 *
 * A device at another rate than the engine's while it holds audio is refused (`OpenError::RateChange`):
 * the loops cannot play there. The player confirms; declined, the picks go back to the device that runs
 * (which resolves); confirmed, the loops go to the recovery first (`switchDroppingLoops`).
 *
 * JACK, no device running because the last one was lost, or because a picked endpoint is not there at launch:
 * only an endpoint picked in `edit` moves the player (`openWhileGone`).
 */
export function openEngineDevice(edit?: DeviceEdit): Promise<DeviceStatus | null> {
  const moves = edit?.inputDeviceId !== undefined || edit?.outputDeviceId !== undefined;
  if (moves) returnWatch = null; // the player's own pick replaces the lost device, also before its turn comes
  // Resolve the patch inside the queue: a second gesture builds on the first only if it succeeded.
  return serialize(async () => {
    if (keptForTake()) return device();
    if (jackHost && lastRoute) {
      if (!device()) return openWhileGone(lastRoute, edit);
      if (!edit) return device(); // Retry audio: the wait's own open came first
    }
    if (!jackHost || opened || device()) return (await openPicked(undefined, edit)).status;
    const { inputDeviceId, outputDeviceId } = readAudioDeviceSettings();
    lastRoute = { input: inputDeviceId || null, output: outputDeviceId || null };
    if (jackPicksMissing()) return openWhileGone(lastRoute, edit);
    const { status, declined, gone } = await openPicked(undefined, edit, undefined, false, true);
    if (gone) return openWhileGone(lastRoute, edit);
    if (!status && !declined) awaitReturn(); // listed before its graph takes a client, or JACK is not up yet
    return status;
  });
}

/**
 * The launch, Retry audio (no `edit`) or a pick while the device on `ran` is gone. Nobody asked for a fallback:
 * it would open a microphone beside the speakers, move the player to another output and reset the slots' input
 * picks, because BleepLoop or the press came before the interface. So only `ran` opens, with the endpoints picked
 * in `edit` in their place; a side still gone keeps its pick, the edit is saved for the open that comes, and the
 * wait goes on (`awaitReturn`). Only a side left on System default moves on with a pick.
 */
async function openWhileGone(ran: KeptRoute, edit: DeviceEdit | undefined): Promise<DeviceStatus | null> {
  const moves = edit?.inputDeviceId !== undefined || edit?.outputDeviceId !== undefined;
  const route = { ...ran };
  let gone = await missingJackSides(ran);
  if (moves) {
    const s = { ...readAudioDeviceSettings(), ...edit };
    if (edit.inputDeviceId !== undefined || (gone.input && !s.inputDeviceId)) route.input = s.inputDeviceId || null;
    if (edit.outputDeviceId !== undefined || (gone.output && !s.outputDeviceId)) route.output = s.outputDeviceId || null;
    gone = await missingJackSides(route);
  }
  if (!gone.input && !gone.output) {
    const { status, declined } = await openPicked(undefined, edit, route);
    // The pick did not open: what it would have replaced still may. Nor did the launch's, listed a moment ago.
    if ((moves || !opened) && !status && !declined) awaitReturn();
    return status;
  }
  if (edit) commitDeviceEdit(edit);
  lastRoute = route;
  if (edit?.inputDeviceId !== undefined) ranWithoutInput = false;
  const names = [...new Set([gone.input && route.input, gone.output && route.output])].filter(Boolean);
  const [are, them] = names.length > 1 ? ['are', 'them'] : ['is', 'it'];
  const missing = `${names.join(' and ')} ${are} not connected.`;
  const picksUp = awaitReturn() ? ` and BleepLoop picks ${them} up` : '';
  const side = gone.input && gone.output ? 'device' : gone.input ? 'input' : 'output';
  notifyNote(
    `${missing} Connect ${them}${picksUp}, or pick another ${side}.`,
    edit && 'Your change is saved for when the device opens.',
    settingsAction('device'),
  );
  if (!opened) setOpenFailure(missing);
  return null;
}

/** JACK: the endpoints the next open is for, null for a System default: those that last ran (at launch the saved
 * picks), with one picked while they were gone in its place. */
let lastRoute: KeptRoute | null = null;
/** The device that last ran had no input: `lastRoute`'s null there is none, not a default. */
let ranWithoutInput = false;

/** Keep where `status` ran, which a wait already on follows. JACK names an endpoint by its id. */
function noteRoute(status: DeviceStatus): void {
  if (!jackHost) return;
  ranWithoutInput = !status.inputOpen;
  lastRoute = { input: status.inputOpen ? status.inputName : null, output: status.outputName };
  if (ranWithoutInput) returnWatch = null; // never waited for (`awaitReturn`)
}

/** The wait for a JACK device to come (its own token), null when there is none. */
let returnWatch: object | null = null;
const RETURN_POLL_MS = 1000;
/** After five minutes of polls the wait goes on, since the player was told BleepLoop picks the device up, but
 * slower, and what is listed and does not open is tried again only when it has been away. */
const RETURN_POLLS = 300;
const RETURN_SLOW_MS = 5000;
/** The longest pause between two failed opens, in polls. */
const RETURN_BACKOFF_MAX = 8;

/**
 * JACK, no device: list the devices every second and open the saved picks once the endpoints of `lastRoute`, and
 * no others, were listed twice in a row (an interface's two sides appear one by one). The open
 * takes its turn on the queue, so one the player starts goes first. PipeWire can list an endpoint well before
 * its graph takes a client, so a failed open only makes the next one wait longer (1, 2, 4, then 8 polls), and
 * failures that go on are told once. A device that runs ends the wait; so do an endpoint the player picks and an
 * answered rate change; Retry audio is left then.
 * False when there is nothing to wait for. A device that ran without an input is not waited for: JACK can
 * only be asked for a default input, not for none, so it could come back on a microphone nobody chose.
 */
function awaitReturn(): boolean {
  if (!jackHost || !lastRoute || ranWithoutInput || device()) return false;
  if (returnWatch) return true; // a `Lost` from the wait's own failed open keeps its count
  const watch = (returnWatch = {});
  const over = () => returnWatch !== watch;
  let route = lastRoute;
  let polls = 0;
  let listed = 0;
  let failedOpens = 0;
  let pause = 0;
  const reopen = () =>
    serialize(async () => {
      if (over() || device()) return;
      const { status, declined } = await openPicked(undefined, undefined, route, true);
      if (status) notifyInfo('Audio device back', deviceLabel(status));
      if (status || declined || over()) return;
      pause = Math.min(2 ** failedOpens++, RETURN_BACKOFF_MAX);
      if (failedOpens === 2) {
        notifyError('The audio device is back but does not open yet. BleepLoop keeps trying.', openFailure(), settingsAction('device'));
      }
    });
  const poll = async () => {
    if (over()) return;
    polls++;
    if (pause > 0) pause--;
    route = lastRoute ?? route; // a pick since
    const gone = await missingJackSides(route);
    listed = gone.input || gone.output || gone.all ? 0 : listed + 1;
    if (listed === 0) pause = 0;
    if (listed >= 2 && pause === 0 && (listed === 2 || polls < RETURN_POLLS) && !over()) await reopen();
    if (over()) return;
    setTimeout(() => void poll(), polls < RETURN_POLLS ? RETURN_POLL_MS : RETURN_SLOW_MS);
  };
  setTimeout(() => void poll(), RETURN_POLL_MS);
  return true;
}

/** A lane records, overdubs or waits to (a count-in, AUTO REC) on the device that runs: a reopen would end
 * the take, so Audio Settings disables what reopens it. Never without a device: a lost one, or one that has
 * not opened, must stay selectable whatever the lanes say. */
export const takeHoldsDevice = (): boolean => device() !== null && lanes.some(([info]) => capturing(info().state));

/**
 * Whether a change picked before a take now meets it: a driver's start or an open ahead of it on the queue
 * can take seconds, and a pedal starts a take meanwhile. The take keeps its device, the picks go back and a
 * note says so. Not for a page's first open: a page reloaded during a take joins the device that runs.
 */
function keptForTake(): boolean {
  if (!opened || !takeHoldsDevice()) return false;
  putBackPicks(picked());
  notifyNote('Audio device not changed', 'A take is recording. Pick the change again when it ends.', settingsAction('device'));
  return true;
}

/** Run `op` after every open queued before it (a failed one does not stop the queue). */
function serialize<T>(op: () => Promise<T>): Promise<T> {
  const run = openTail.then(op);
  openTail = run.catch(() => undefined);
  return run;
}

function openWithRecovery(request: DeviceRequest, force = false): Promise<DeviceStatus> {
  // The reply can come after the feed's word that its device died, and no later frame would correct it. The
  // loss may also be of the device this open replaced, so after one the host says what runs.
  async function publish<T extends DeviceStatus | null>(ask: () => Promise<T>): Promise<T> {
    let heard = losses;
    const status = await ask();
    let runs: DeviceStatus | null = status;
    while (heard !== losses) {
      heard = losses;
      runs = await platform.engine.status();
    }
    if (status) noteRoute(status); // it ran, if only for a moment: the player's pick stands
    setDevice(runs);
    if (status) setEngineRate(status.sampleRate);
    return status;
  }
  return autosave.withDeviceOpen(
    () => publish(() => platform.engine.open(request, force)),
    loadSession,
    force ? () => publish(() => platform.engine.status()) : undefined,
  );
}

/** `openEngineDevice`'s open, inside the queue. `declined`: the player kept the device that runs.
 * `restore` (a driver switch's) puts the driver that ran back when a recovery save fails. `route` as `picked`.
 * `quiet`: the caller tells of a failure (the log has each). `launch`: JACK's first open, which boot does not
 * hold for the device lists; JACK refuses an endpoint it lacks, and `gone` then says a saved one is not there,
 * with nothing told, logged or put back. `status` is null too when the device died before
 * the open was answered. */
async function openPicked(restore?: () => Promise<void>, edit?: DeviceEdit, route?: KeptRoute, quiet = false, launch = false): Promise<{ status: DeviceStatus | null; declined: boolean; gone?: boolean }> {
  const wanted = picked(edit, route);
  // Legacy callers already stored their picks. A pending edit has touched no preference, and neither has an open
  // on the last `route`: what differs from the device that ran is a pick made while it was gone.
  const rollback = () => { if (edit === undefined && !route) putBackPicks(wanted); };
  let asked = false;
  try {
    let runs: Running;
    try {
      runs = { ...wanted, status: await openWithRecovery(wanted.request) };
    } catch (err) {
      const refused = decodeOpenError(err);
      if (refused.type !== 'RateChange') throw err;
      const question =
        `${refused.device} runs at ${kHz(refused.to)}. Your loops were recorded at ${kHz(refused.from)} and ` +
        `cannot play there. They stay in recovery. To restore them, select a ${kHz(refused.from)} device in Audio Settings ` +
        `or restart BleepLoop at that rate.\n\nSwitch anyway?`;
      const yes = await confirm({ title: 'Sample rate change', body: question, yes: 'Switch', no: 'Cancel' });
      asked = true;
      returnWatch = null; // answered either way: the wait would only ask again
      if (!yes) {
        rollback();
        return { status: device(), declined: true };
      }
      runs = await switchDroppingLoops(wanted, rollback, restore);
    }
    if (edit && runs.request === wanted.request) commitDeviceEdit(edit);
    if (device()) setOpenFailure(null);
    opened = { request: runs.request, picks: runs.picks };
    return { status: device(), declined: false };
  } catch (err) {
    if (launch && !asked) {
      await missingJackSides({ input: null, output: null }); // reads the lists `jackPicksMissing` asks
      if (jackPicksMissing()) return { status: null, declined: false, gone: true };
    }
    console.error('[engine] device open failed', err);
    if (!quiet || asked) notifyError('Could not open the audio device. Pick another.', err, settingsAction('device'));
    setOpenFailure(errorText(err));
    // The device that ran keeps running, or the owner reopens it (`Owner::open`,
    // `src-tauri/src/engine_io/owner.rs`): its picks go back, saved and shown.
    rollback();
    return { status: null, declined: false };
  }
}

/** An open's error as one short line (the toast keeps the whole text). */
function errorText(err: unknown): string {
  const text = (err instanceof Error ? err.message : String(err)).split('\n')[0].trim();
  return text.length > 120 ? `${text.slice(0, 119)}…` : text || 'unknown error';
}

/**
 * Switch the ASIO driver live ('' = automatic): the host's device owner closes a device running on
 * ASIO (nothing may hold the driver while it is replaced), drops the cached driver, starts this one and
 * opens the device again on it; then the saved picks open. A driver that does not start leaves ASIO off,
 * so the picks open on WASAPI and Audio Settings says why. A refused switch reopens what ran. A switch
 * the player declines because the new driver runs at another rate, or whose recovery save fails, goes
 * back to the driver that ran.
 */
export function switchEngineAsioDriver(driver: string): Promise<DeviceStatus | null> {
  return serialize(async () => {
    if (keptForTake()) return device();
    const previous = readAudioDeviceSettings().asioDriver;
    const switchBack = async () => {
      try {
        await switchAsioDriver(previous);
      } catch (err) {
        console.error('[engine] ASIO driver switch back failed', err);
        notifyError('Could not switch back to the previous ASIO driver. Pick a driver.', err, settingsAction('device'));
      }
    };
    try {
      await autosave.flushPendingClear();
      await switchAsioDriver(driver);
    } catch (err) {
      console.error('[engine] ASIO driver switch failed', err);
      notifyError('Could not switch the ASIO driver. Pick it again, or another one.', err);
      return (await openPicked()).status;
    }
    if (previous === driver) return (await openPicked()).status;
    const reopened = await openPicked(switchBack);
    if (!reopened.declined) return reopened.status;
    await switchBack();
    return (await openPicked()).status;
  });
}

/**
 * Save the picks of the device that runs again (a declined or failed switch to `tried`): Audio Settings
 * shows them. Only while the saved picks are still the ones `tried` read: a pick made while it ran (a
 * select stays live meanwhile) is the player's latest, and the open it queued reads it.
 */
function putBackPicks(tried: DeviceChoice): void {
  if (!opened || JSON.stringify(picked().picks) !== JSON.stringify(tried.picks)) return;
  const { bufferFrames, sampleRate, asioEnabled, slotInputChannels: slots, ...ids } = opened.picks;
  writeAudioDeviceSettings(ids);
  saveSlotInputChannels(slots);
  void setBufferSize(bufferFrames);
  void setSampleRatePick(sampleRate);
  void setAsioEnabled(asioEnabled);
}

/**
 * The player confirmed a switch that drops the loops from the engine. The device stops first, so a take
 * or layer in flight punches out and commits (STATUS E3); the recovery saves the engine's snapshot, read
 * now, whatever the lanes here still show (the commit's feed frame may not be in yet); only then does
 * the switch go ahead, forced. A save that fails reopens the device that ran instead, so the switch never
 * loses loops the recovery does not hold; a driver switch's `restore` first puts the driver that ran back,
 * or its request would open on the new driver and be refused again. Resolves with the device that runs,
 * as it was asked for.
 */
async function switchDroppingLoops(wanted: DeviceChoice, rollback: () => void, restore?: () => Promise<void>): Promise<Running> {
  await platform.engine.close();
  try {
    await autosave.saveNow();
  } catch (err) {
    console.error('[engine] the recovery save before a rate change failed', err);
    notifyError('Could not switch the audio device. Try again, or export the loops first.', 'The loops could not be saved to recovery first, so they stay here.');
    if (!opened) throw err;
    // On JACK a channel picked while the device was gone is saved but not in what last opened.
    const ran = jackHost ? withSlotPicks(opened, slotInputChannels()) : opened;
    rollback();
    await restore?.();
    return { ...ran, status: await openWithRecovery(ran.request) };
  }
  return { ...wanted, status: await openWithRecovery(wanted.request, true) };
}

// Share output: the master mirrored to a Windows render device while the engine runs on ASIO. The pick
// is saved and sent again at each launch; a lost endpoint forgets it.
const [share, setShareSignal] = createSignal(readAudioDeviceSettings().shareDeviceId);

/** Share output's endpoint ('' = off). */
export const engineShare = share;

function forgetShare(): void {
  setShareSignal('');
  writeAudioDeviceSettings({ shareDeviceId: '' });
}

// Share picks reach the engine one at a time, in the order picked, so the last pick is the one that
// runs; a failure clears the pick only while no newer one is waiting, or a slow pick's failure would
// wipe the player's newer one.
let shareTail: Promise<void> = Promise.resolve();
let sharePicks = 0;

/** Mirror the master to `id` ('' = off), and keep the pick for the next launch. */
export function setEngineShare(id: string): Promise<void> {
  const pick = ++sharePicks;
  setShareSignal(id);
  writeAudioDeviceSettings({ shareDeviceId: id });
  shareTail = shareTail
    .then(() => platform.engine.setShare(id || null))
    .catch((err: unknown) => {
      if (pick === sharePicks) forgetShare();
      console.error('[engine] share output failed', err);
      notifyError('Could not start Share output. Pick its device again.', err);
    });
  return shareTail;
}

/** Send the saved Share pick to the engine (boot, once a device runs). */
export function restoreEngineShare(): void {
  if (share()) void setEngineShare(share());
}

/** Each slot's input pick (null = auto, a channel or `[left, right]`, 0-based; `audio-devices.ts` keeps it). */
export const engineSlotInputChannels = slotInputChannels;

/**
 * Switch slot `slot`'s input pick (null = auto) without reopening the device, and keep the pick for
 * the next open. On the open queue, so a switch never races an open: an open asked before it runs on
 * the old pick and the switch then applies in place; one asked after it reads the new pick. A pick
 * the running device refuses puts the previous pick back.
 */
export function setEngineSlotInputChannel(slot: 0 | 1, pick: InputPick): Promise<void> {
  return serialize(async () => {
    const before = slotInputChannels()[slot];
    saveSlotInputChannels(withAt(slotInputChannels(), slot, pick));
    if (!device()) return; // the next open takes it
    try {
      await platform.engine.setSlotInputChannel(slot, pick);
      if (opened) opened = withSlotPicks(opened, slotInputChannels());
    } catch (err) {
      saveSlotInputChannels(withAt(slotInputChannels(), slot, before));
      console.error('[engine] input channel switch failed', err);
      notifyError('Could not switch the input channel. Pick it again.', err);
    }
  });
}

/** Both slots' capture channel at once (the native loopback probe's pick, `src/debug/engine-loopback.ts`). */
export function setEngineInputChannel(channel: string): void {
  for (const slot of [0, 1] as const) void setEngineSlotInputChannel(slot, channel === '' ? null : Number(channel));
}

/** Subscribe to the feed; its first frame is a reset (`adoptSettings`). Returns the unsubscribe. */
export function startEngineStore(): () => void {
  return platform.engine.subscribe(applyFrame);
}
