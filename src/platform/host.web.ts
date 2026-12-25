/**
 * Browser implementation of the capability boundary. Zero Tauri/Rust dependency.
 * This is what `pnpm dev` runs against.
 */
import type { AppUpdate, AppUpdates, EngineHost, ExportFiles, InputHost, LogFolder, MidiHost, Platform, PluginHost, RigAnswer, RigHost, RigNotice, RigStatus, UpdateProgress } from './host';
import { decodeRigAnswer, rigNoticeReader } from './host.ts'; // explicit .ts: Node guards import this file
import {
  ENGINE_LANES,
  FOUR_FOUR,
  decodeFeedFrame,
  decodeLoadSession,
  encodeSessionBytes,
  splitSessionBytes,
  type DeviceRequest,
  type DeviceStatus,
  type EngineCommand,
  type EngineEvent,
  type EngineToggle,
  type FeedFrame,
  type FxParamId,
  type InputPick,
  type ReadPick,
  type LaneInfo,
  type LaneMix,
  type LaneState,
  type LoadHeader,
  type Refusal,
  type SnapshotHeader,
  type SnapshotTrack,
  type StereoPcm,
} from './engine-wire.ts'; // explicit .ts: Node guards import this file
import { decodeInputItem, decodeMidiEvent, type Dropped, type ImportReport, type InputEvent, type InputItem, type MidiEvent } from './midi-wire.ts';
import { CANNED_PLUGINS, createChainFake, type ChainFake } from './chain-fake.ts';

const NO_NATIVE_HOST =
  'Native VST host is unavailable in the browser build. Use the built-in synths.';

const webPluginHost: PluginHost = {
  available: false,
  /** A probe's `window.__lfPluginLibrary`, when set, says it (true: the JACK chain's shell, a library with no
   * slot host; false: none); else the library comes with a native host (a probe that stands in for one flips
   * `available` above). */
  get library() {
    const set = (globalThis as { __lfPluginLibrary?: unknown }).__lfPluginLibrary;
    return set === undefined ? this.available : set === true;
  },
  async init() {
    /* no-op — no native host in the browser build */
  },
  async scanPlugins() {
    // The chain fake's canned plugins feed the picker when a probe's init script asks for them
    // (`window.__lfChainFake`, with the engine fake on); otherwise the browser build lists none. A probe's
    // `window.__lfPluginScanFails = n` makes the next n scans fail (a boot scan that failed).
    const fails = globalThis as { __lfPluginScanFails?: number };
    if ((fails.__lfPluginScanFails ?? 0) > 0) {
      fails.__lfPluginScanFails = (fails.__lfPluginScanFails ?? 0) - 1;
      throw new Error('The fake plugin scan failed (__lfPluginScanFails)');
    }
    return chainPluginsOn() ? CANNED_PLUGINS.map((p) => ({ ...p.descriptor })) : [];
  },
  async scanPluginPaths() {
    return [];
  },
  async pluginFolders() {
    return { builtin: [], user: [], unsupported: [], failed: [] };
  },
  async addPluginFolder() {
    return null; // no native folder dialog in the browser build
  },
  async removePluginFolder() {
    return { builtin: [], user: [], unsupported: [], failed: [] };
  },
  async loadPlugin(_slot, _path, _id, _toneToken) {
    throw new Error(NO_NATIVE_HOST);
  },
  async unloadPlugin() {
    /* no-op */
  },
  async listLoaded() {
    return []; // no native host in the browser build
  },
  async openEditor() {
    throw new Error(NO_NATIVE_HOST);
  },
  async closeEditor() {
    /* no-op */
  },
  async setParameter() {
    /* no-op */
  },
  async listParams() {
    return [];
  },
  onParamChanged() {
    return () => {};
  },
  onParamsChanged() {
    return () => {};
  },
  onEditorClosed() {
    return () => {};
  },
  async takeTone() {
    return null; // no plugin loads in the browser build, so none keeps a tone
  },
  async importTone() {
    throw new Error(NO_NATIVE_HOST);
  },
  async forgetTone() {
    throw new Error(NO_NATIVE_HOST);
  },
  async listInputDevices() {
    return [];
  },
  async listOutputDevices() {
    return [];
  },
  async asioStatus() {
    return { status: 'not-compiled' as const, detail: '' };
  },
  async asioProbe() {
    return { status: 'not-compiled' as const, detail: '' };
  },
  async asioSwitch() {
    return { status: 'not-compiled' as const, detail: '' };
  },
  async asioDrivers() {
    return [];
  },
  async asioDeviceInfo() {
    return null;
  },
};

const NO_LOG_FILE = 'The browser build writes no log file.';

// Keep this below `webPluginHost`: probes that stand in for the native host flip the FIRST
// `available: false` in this file, which must stay the plugin host's.
const webLogFolder: LogFolder = {
  available: false,
  async path() {
    throw new Error(NO_LOG_FILE);
  },
  async open() {
    throw new Error(NO_LOG_FILE);
  },
};

/** A DEV probe's scripted export save (`verify/probes/export-context.mjs`), set as `window.__lfExportFake`. */
interface ExportScript {
  /** Every `save()`'s filename, in order. */
  calls: string[];
  /** Set: `save()` waits for it to settle (a file still on its way to the disk). */
  hold?: Promise<void>;
  /** Set: `save()` rejects with it, after the hold, and delivers nothing. */
  fail?: string;
  /** Set: what `save()` answers instead of the filename (where a native save landed). */
  landed?: string;
}

/** Read when asked, never at module load: Node guards import this file without Vite's env. */
function exportScript(): ExportScript | null {
  if (!import.meta.env.DEV) return null;
  return (globalThis as { __lfExportFake?: ExportScript }).__lfExportFake ?? null;
}

function download(bytes: Uint8Array<ArrayBuffer>, filename: string): void {
  const blob = new Blob([bytes], { type: 'application/zip' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  // Revoke on the next tick so the click's navigation has consumed the URL.
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** The browser rig's save: an `<a download>`, which says nothing of the file's fate. */
const webExports: ExportFiles = {
  async save(bytes, filename) {
    const script = exportScript();
    script?.calls.push(filename);
    if (script?.hold) await script.hold;
    if (script?.fail) throw new Error(script.fail);
    download(bytes, filename);
    return script?.landed ?? filename;
  },
};

/** A DEV probe's scripted updater (`verify/probes/app-update.mjs`), set by an init script as
 * `window.__lfUpdateFake` before the app loads. */
interface UpdateScript {
  /** What `check()` answers. */
  update: AppUpdate | null;
  /** Every `download()` and `install()` call, in order: `'download'`, `'install'`. */
  calls: string[];
  /** Set: `download()` rejects with it. */
  failDownload?: string;
  /** Set: `download()` waits for it to settle (a download still on its way). */
  downloadHold?: Promise<void>;
  /** Set: `install()` rejects with it. */
  failInstall?: string;
  /** Run as `install()` is called, before it answers: a probe reads what the app did before it. */
  onInstall?: () => unknown;
  /**
   * Set: `install()` never settles, as the native one does not once the installer runs. The probe
   * drives the read-out through `report` meanwhile.
   */
  hold?: boolean;
  /** Set by the fake once the app subscribes: the probe calls it to play a stage. */
  report?: (progress: UpdateProgress) => void;
}

/** Read when asked, never at module load: Node guards import this file without Vite's env. */
function updateScript(): UpdateScript | null {
  if (!import.meta.env.DEV) return null;
  return (globalThis as { __lfUpdateFake?: UpdateScript }).__lfUpdateFake ?? null;
}

/** The browser build has no updater; a DEV probe's script stands in for one. */
const webUpdates: AppUpdates = {
  get available() {
    return updateScript() !== null;
  },
  async check() {
    return updateScript()?.update ?? null;
  },
  async download() {
    const script = updateScript();
    if (!script) throw new Error('The browser build has no updater.');
    script.calls.push('download');
    if (script.downloadHold) await script.downloadHold;
    if (script.failDownload) throw new Error(script.failDownload);
  },
  async install() {
    const script = updateScript();
    if (!script) throw new Error('The browser build has no updater.');
    script.calls.push('install');
    await script.onInstall?.();
    if (script.failInstall) throw new Error(script.failInstall);
    // The native install returns only on failure: the installer quits the app. A scripted hold lets a
    // probe watch the read-out instead of racing the resolve.
    if (script.hold) await new Promise<never>(() => {});
  },
  onProgress(cb) {
    const script = updateScript();
    if (script) script.report = cb;
  },
};

/** The web engine fake (below) plus what a probe reads and scripts through `__lf.native`. */
export interface EngineFake extends EngineHost {
  /** Every engine command sent (`InputHost.send`'s engine items), in order, batches flattened. */
  readonly sent: EngineCommand[];
  /** Every request `open()` received, and whether it was forced. */
  readonly opened: DeviceRequest[];
  readonly forced: boolean[];
  /**
   * A probe-scripted refusal: while set, `open()` without `force` rejects with it as the native owner
   * refuses a switch to another rate while the engine holds audio (`OpenError::RateChange`). The rate
   * `open()` answers is `window.__lfEngineFakeRate` (48 kHz unless an init script or a probe sets it).
   */
  refusal: { device: string; from: number; to: number } | null;
  /** What `snapshot()` answers (a probe sets it; null answers an empty engine). An `open()` at another
   * rate empties it: the engine built there holds no loops, whatever the feed still shows. A track without its
   * `mix` gets the lane's as the fake's commands and events left it (`fakeMixes`), read when asked; a
   * probe that scripts one keeps it. Asked with the master, the fake adds its stand-in (`fakeMaster`) to
   * these stems, or `masterError` when set. */
  snapshotBytes: ArrayBuffer | null;
  /** A probe-scripted master render failure: while set, a snapshot asked with the master carries this
   * error instead of one, as the engine's does when its render fails. */
  masterError: string | null;
  /** Every `snapshot()`'s `master` flag, in order: an export asks for the master, a recovery never. */
  readonly snapshots: boolean[];
  /** A probe-scripted render in progress: while set, `snapshot()` reads its answer when asked and hands
   * it back once this settles, as the engine's snapshot returns only after its master render. */
  snapshotHold: Promise<void> | null;
  /** Every session `loadSession()` received. */
  readonly loadedSessions: Uint8Array[];
  /** Every Share endpoint `setShare()` received. */
  readonly shares: (string | null)[];
  /** Every pick `setSlotInputChannel()` took, in order: [slot, pick] (unit contract §7's shape). */
  readonly slotInputChannels: [number, InputPick][];
  /** The fake device's four canned inputs (unit contract §10), channel 0 first: a pick past them is refused. */
  readonly inputs: readonly string[];
  /** The chain per slot (`chain-fake.ts`): its `ChainHost`, its record and its probe seams. */
  readonly chain: ChainFake;
  /** The native rig record's handover (`RigHost`), scripted: on with the chain fake when an init script sets
   * `window.__lfRigFake`. */
  readonly rig: RigFake;
  /**
   * Probe seam, the engine's report: while set, the `Mix` each application owes waits (applied, not yet
   * reported), queued in order, one per changed lane per application (a lane going A, B, A owes three);
   * cleared, the queue is reported in order. A reset frame drops it.
   */
  holdEcho: boolean;
  /** Probe seam, the engine's application: while set, the commands a batch carries wait unapplied (and
   * unreported); cleared, they apply in order and their `Mix` follows. */
  holdApply: boolean;
  /** Probe seam, with `holdApply` set: apply the first command it holds, as the engine applies one block's
   * worth, and report it as clearing the hold would. False when none is held.
   * @public */
  applyNextHeld(): boolean;
  /** Probe seam: while set, a batch that carries a mix command is refused (`InputHost.send` rejects, as a
   * host that could not take it): its commands are recorded in `sent`, and nothing in it applies. */
  refuseMix: boolean;
  /**
   * Decode `raw` as a feed frame (the real decoder) and hand it to the subscribers, as the native feed
   * would. Only probes call it, through `__lf.native`. A frame's waveform `peaks`, its `scope` columns
   * and its `tuner` reading pass straight through, so a probe scripts what the looper, the stage view and
   * the tuner draw; the frames the fake makes itself (a lane's `Mix`, a toggle's or the tuner's answer)
   * carry none of them.
   * @public
   */
  emit(raw: unknown): void;
  /** Every input event the UI sent (`InputHost.send`'s input items: notes by owner, blurs, note targets,
   * panics, SYNTH picks), in order, batches flattened. Recorded only while the fake engine is on, as `sent`.
   * Only a pick is applied (to the chain, as the router's `SetUnitParam`); the rest are recorded. */
  readonly inputSent: InputEvent[];
  /** Every `InputHost.send` call as it came (a refused one too): its epoch and its items, in order. */
  readonly batches: { epoch: number; items: InputItem[] }[];
  /** Probe seam: the next this many `InputHost.send` calls reject, as a batch lost on its way (only
   * `batches` has it; nothing in it applies). */
  failSends: number;
  /** Probe seam: while set, a batch `InputHost.send` takes is recorded and applied at once and answered
   * once this settles, as a call whose answer is still on its way (the outbox sends nothing else
   * meanwhile). */
  sendHold: Promise<void> | null;
  /** Probe seam: while set, every batch `InputHost.send` takes answers it, as native MIDI does when it
   * dropped some of the batch (a press with no device running); the batch is recorded and applied. As
   * native: `noDevice` and `rebuilding` only answer a batch carrying a press (a note-on, a looper press),
   * and under `full` or `stale` a SYNTH pick is not applied (the router refused it). */
  dropped: Dropped | null;
  /** Every native MIDI call (`MidiHost`), in order: its method's name and arguments, the page's epoch
   * first, e.g. `['learn', 1, 'recDub', null]` or `['forget', 1, revision, index]`; `['subscribe']`. */
  readonly midiCalls: [string, ...unknown[]][];
  /** Probe seam: while set, every native MIDI call but `subscribe` is recorded at once and answers once
   * this settles, as a call still on its way (one that never settles: the UI gives up on it in time). */
  midiHold: Promise<void> | null;
  /** Probe seam: what an edit by index (`forget`, `setMomentary`, `setHold`, `assign`) answers: false
   * stands for native MIDI refusing an edit made against an older list. */
  editAnswer: boolean;
  /**
   * Decode `raw` as a native MIDI event (its Rust serde JSON, the real decoder) and hand it to the
   * subscriber, as the native channel would. The fake answers `learn` and `cancelLearn` with a
   * `learning` event and nothing else on its own: no router, no learn (native MIDI's are Rust-tested).
   * Only probes call it, through `__lf.native`.
   * @public
   */
  midiEmit(raw: unknown): void;
}

/** A `RigHost` call's name, for the fake's seams (`listen`: `onNotice`'s subscription, never in `calls`). */
type RigCall = 'open' | 'import' | 'seen';
type RigSeam = RigCall | 'listen';

/**
 * The native rig record's handover, scripted (`RigHost`; natively `src-tauri/crates/lf-rig`). It stands for
 * the process's record as `rig_open` reports it: `status`, the `volumes` it answers with `present` and the
 * `notice` every open answers until `seen(id)` clears it. An import while `absent` is stored: the status goes
 * `present` and the volumes are the imported record's (no gesture in the settings memory); while a record
 * exists it answers `present` and stores nothing, as native. Every call but `onNotice`'s subscription is
 * recorded in `calls` as it comes; `listening` counts the subscriptions that stand. Its seams: `refuse` (a call
 * of that name rejects with the reason, `'stale'` the replaced page's import; `listen`: the subscription),
 * `hold` (a call of that name waits until `release(name)`), `reply` (an `open` or `import` answers this raw
 * reply instead, its state unchanged: a native answer of any shape), `raise(notice)` (the restore raises a
 * notice as native's rig thread does after its open answered: it becomes the `notice` every later open and
 * import answer, and every standing subscription gets it as a `rig:notice` payload). Every answer goes through
 * the page's strict reading (`decodeRigAnswer`, a payload `rigNoticeReader`), as Tauri's does. Seeded from `window.__lfRigFake` (an init script's
 * `{ available?, status?, volumes?, notice?, refuse?, hold?, reply? }`, `hold` a list of names) at its first use; a page reload
 * starts it again, so a probe hands the state on through that script. Nothing else changes with it: no
 * restore, no adds (those are the native host's, CP2-CP3's Rust tests).
 */
export interface RigFake extends RigHost {
  status: RigStatus;
  volumes: [number, number] | null;
  notice: RigNotice | null;
  refuse: Partial<Record<RigSeam, string>>;
  readonly calls: [RigCall, ...unknown[]][];
  /** How many `onNotice` subscriptions stand. */
  readonly listening: number;
  /** Let the held calls of `name` answer, and the later ones go through. */
  release(name: RigSeam): void;
  /** The restore raises `notice` (the doc above). */
  raise(notice: RigNotice): void;
}

interface RigScript {
  /** The rig host available without the chain fake (a probe proving a page's own gate); default: chain mode's. */
  available?: boolean;
  status?: RigStatus;
  volumes?: [number, number] | null;
  notice?: RigNotice | null;
  refuse?: Partial<Record<RigSeam, string>>;
  hold?: RigSeam[];
  reply?: { open?: unknown; import?: unknown };
}

const rigScript = (): RigScript | null => {
  const script = (globalThis as { __lfRigFake?: unknown }).__lfRigFake;
  return typeof script === 'object' && script !== null ? (script as RigScript) : null;
};

let rigFakeMade: RigFake | null = null;
/** The rig fake, made on first use as the chain fake is (never at module load: the production bundle check). */
function rigFake(): RigFake {
  if (rigFakeMade) return rigFakeMade;
  const script = rigScript() ?? {};
  const holds = new Map<RigSeam, { done: Promise<void>; go: () => void }>();
  for (const name of script.hold ?? []) {
    let go!: () => void;
    holds.set(name, { done: new Promise<void>((resolve) => (go = resolve)), go });
  }
  const gate = async (name: RigSeam): Promise<void> => {
    await holds.get(name)?.done;
    const why = fake.refuse[name];
    if (why !== undefined) throw why;
  };
  const call = async (name: RigCall, args: unknown[]): Promise<void> => {
    fake.calls.push([name, ...args]);
    await gate(name);
  };
  const listeners = new Set<(raw: unknown) => void>();
  const copy = (notice: RigNotice): RigNotice => ({ ...notice, forgotten: [...notice.forgotten] });
  const answer = (): RigAnswer => ({
    status: fake.status,
    volumes: fake.status === 'present' ? fake.volumes : null,
    notice: fake.notice && copy(fake.notice),
  });
  const fake: RigFake = {
    get available() {
      const live = rigScript();
      return live !== null && (live.available ?? chainPluginsOn());
    },
    status: script.status ?? 'absent',
    volumes: script.volumes ?? null,
    notice: script.notice ?? null,
    refuse: { ...script.refuse },
    calls: [],
    release(name) {
      holds.get(name)?.go();
      holds.delete(name);
    },
    async open() {
      await call('open', []);
      return decodeRigAnswer(script.reply && 'open' in script.reply ? script.reply.open : answer(), 'open');
    },
    async import(text) {
      await call('import', [text]);
      if (script.reply && 'import' in script.reply) return decodeRigAnswer(script.reply.import, 'import');
      if (fake.status === 'absent') {
        const record = JSON.parse(text) as { slots: { volume: number }[] };
        fake.status = 'present';
        fake.volumes = [record.slots[0].volume, record.slots[1].volume];
      }
      return decodeRigAnswer(answer(), 'import');
    },
    async seen(id) {
      await call('seen', [id]);
      if (fake.notice?.id === id) fake.notice = null;
    },
    get listening() {
      return listeners.size;
    },
    async onNotice(cb) {
      await gate('listen');
      const read = rigNoticeReader(cb);
      listeners.add(read);
      return () => void listeners.delete(read);
    },
    raise(notice) {
      fake.notice = copy(notice);
      for (const read of listeners) read(copy(notice));
    },
  };
  rigFakeMade = fake;
  return fake;
}

const NO_ENGINE = 'The native engine is unavailable in the browser build.';

/**
 * A fresh or cleared lane's mix, as the engine's (`LaneMix::default`): unity, unmuted, a plain sum, every
 * effect bypassed at its defaults (the defaults of `FX_PARAM_DEFS`, `src/ui/state/fx-metadata.ts`, which
 * this file may not import; the engine-wire guard holds them equal).
 */
export function defaultLaneMix(): LaneMix {
  return {
    volume: 1,
    muted: false,
    dubFeedback: 1,
    fx: [
      { bypassed: true, params: { cutoff: 1200, q: 2 } },
      { bypassed: true, params: { semitones: 0 } },
      { bypassed: true, params: { rate: 1 } },
      { bypassed: true, params: { time: 1, feedback: 0.4, mix: 0.3 } },
      { bypassed: true, params: { amount: 0.3 } },
    ],
  };
}

const FX_ORDER = ['filter', 'pitch', 'stutter', 'delay', 'reverb'] as const;
const copyMix = (m: LaneMix): LaneMix => ({ ...m, fx: m.fx.map((f) => ({ bypassed: f.bypassed, params: { ...f.params } })) });

/**
 * Each FX param's range as the engine applies it (`lf_engine::dsp::fx::FX_PARAM_DEFS`): clamped, and an
 * `integer` one rounded half up. The UI's `FX_PARAM_DEFS` holds the same; the engine-wire guard holds
 * them equal.
 */
export const FX_PARAM_RANGES: Readonly<Record<string, { min: number; max: number; integer: boolean }>> = {
  cutoff: { min: 120, max: 14000, integer: false },
  q: { min: 0.1, max: 14, integer: false },
  semitones: { min: -12, max: 12, integer: true },
  rate: { min: 0, max: 3, integer: true },
  time: { min: 0, max: 3, integer: true },
  feedback: { min: 0, max: 0.95, integer: false },
  mix: { min: 0, max: 1, integer: false },
  amount: { min: 0, max: 1, integer: false },
};

const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));

/** Each lane's mix as the fake engine holds it: what the commands sent and the events emitted set, as
 * the engine applies them (a reset frame's settings, a mix command, CLEAR, COPY, a pedal's MUTE). */
const fakeMixes: LaneMix[] = /* @__PURE__ */ Array.from({ length: ENGINE_LANES }, defaultLaneMix);
/** Per source lane, the mix its last COPY command latched: the engine copies the source's mix when the
 * COPY applies, and its Copied comes only when the PCM job ends. A COPY the engine drops (no EMPTY lane)
 * leaves its latch to the next one. `Action` COPY acts on the engine's selected lane, which the fake
 * does not know: its Copied takes the source's mix then. */
const copyLatches: (LaneMix | null)[] = /* @__PURE__ */ Array.from({ length: ENGINE_LANES }, () => null);

function applyMixCommand(c: EngineCommand): void {
  if (typeof c !== 'object') return;
  const at = (lane: number) => fakeMixes[lane] as LaneMix | undefined;
  if ('SetVolume' in c) {
    const m = at(c.SetVolume[0]);
    const v = c.SetVolume[1];
    if (m) m.volume = Number.isFinite(v) ? clamp(v, 0, 1.5) : 0;
  } else if ('SetMute' in c) {
    const m = at(c.SetMute[0]);
    if (m) m.muted = c.SetMute[1];
  } else if ('SetDubFeedback' in c) {
    const m = at(c.SetDubFeedback[0]);
    const v = c.SetDubFeedback[1];
    if (m) m.dubFeedback = Number.isFinite(v) ? clamp(v, 0, 1) : 1;
  } else if ('SetPan' in c) {
    const m = at(c.SetPan[0]);
    const v = c.SetPan[1];
    const pan = Number.isFinite(v) ? clamp(v, -1, 1) : 0;
    // As the engine's mix carries it: the pan only off the centre.
    if (m && pan !== 0) m.pan = pan;
    else if (m) delete m.pan;
  } else if ('SetFxBypass' in c) {
    const [lane, kind, bypassed] = c.SetFxBypass;
    const fx = at(lane)?.fx[FX_ORDER.indexOf(kind)];
    if (fx) fx.bypassed = bypassed;
  } else if ('SetFxParam' in c) {
    const [lane, key, value] = c.SetFxParam;
    const fx = at(lane)?.fx.find((f) => key in f.params);
    const range = FX_PARAM_RANGES[key];
    if (!fx || !range || !Number.isFinite(value)) return;
    fx.params[key] = clamp(range.integer ? Math.round(value) : value, range.min, range.max);
  } else if ('Copy' in c) {
    if (fakeMixes[c.Copy]) copyLatches[c.Copy] = copyMix(fakeMixes[c.Copy]);
  } else if ('ActionOn' in c && c.ActionOn[1] === 'Copy') {
    const lane = c.ActionOn[0];
    if (fakeMixes[lane]) copyLatches[lane] = copyMix(fakeMixes[lane]);
  } else if ('ActionOn' in c && c.ActionOn[1] === 'Mute') {
    // MUTE's toggle (the engine's refuses an EMPTY lane, which the fake does not know).
    const m = at(c.ActionOn[0]);
    if (m) m.muted = !m.muted;
  }
}

/** The commands `applyMixCommand` changes a lane's mix or a COPY latch with. */
const MIX_COMMANDS = ['SetVolume', 'SetMute', 'SetDubFeedback', 'SetPan', 'SetFxBypass', 'SetFxParam'] as const;
const isMixCommand = (c: EngineCommand): boolean =>
  typeof c === 'object' && (MIX_COMMANDS.some((k) => k in c) || ('ActionOn' in c && c.ActionOn[1] === 'Mute'));

function applyMixFrame(frame: Pick<FeedFrame, 'reset' | 'settings' | 'events'>): void {
  if (frame.reset) {
    fakeMixes.forEach((_, i) => (fakeMixes[i] = defaultLaneMix()));
    copyLatches.fill(null);
    frame.settings?.forEach(applyMixCommand);
  }
  for (const ev of frame.events) {
    if (ev.type === 'Cleared') fakeMixes[ev.lane] = defaultLaneMix();
    else if (ev.type === 'Copied') {
      fakeMixes[ev.to] = { ...(copyLatches[ev.from] ?? copyMix(fakeMixes[ev.from])), dubFeedback: ev.feedback };
      copyLatches[ev.from] = null;
    } else if (ev.type === 'Muted') fakeMixes[ev.lane].muted = ev.on;
    // A scripted report (a stale or foreign one): the UI last heard it, and the fake reports its own mix
    // again when that differs (`echoChanges`).
    else if (ev.type === 'Mix' && reported[ev.lane]) reported[ev.lane] = copyMix(ev.mix);
  }
  // A reset frame reports every lane's mix as it leaves it: what an engine before it owed is gone.
  if (frame.reset) {
    echoQueue.length = 0;
    fakeMixes.forEach((m, i) => (reported[i] = copyMix(m)));
  }
}

// ── The fake's `Mix`: each change of a lane's mix reported once, as the engine's feed does ─────────────

/** Each lane's mix as the fake last reported it. */
const reported: LaneMix[] = /* @__PURE__ */ Array.from({ length: ENGINE_LANES }, defaultLaneMix);
/** The reports owed, in the order the changes were applied: each a copy of its lane's mix as that
 * application left it. */
const echoQueue: { readonly lane: number; readonly mix: LaneMix }[] = [];
let echoScheduled = false;
let echoHeld = false;
let applyHeld = false;
/** The commands `holdApply` keeps unapplied, in order. */
const heldCommands: EngineCommand[] = [];
/** The last meter a frame carried: a report repeats its level (a frame without one reads the input
 * silent), never its clip, which the engine's feed reports once, in the frame after it happened. */
let lastMeter: FeedFrame['meter'] = null;

const sameLaneMix = (a: LaneMix, b: LaneMix): boolean => JSON.stringify(a) === JSON.stringify(b);

/** The last report lane `lane` owes, else the last one it gave. */
function lastOwed(lane: number): LaneMix {
  for (let i = echoQueue.length - 1; i >= 0; i--) if (echoQueue[i].lane === lane) return echoQueue[i].mix;
  return reported[lane];
}

/** After one application (a batch, a load, a scripted frame, the held commands' release): owe a report
 * for each lane whose mix now differs from the last one owed (or reported), and give them a microtask
 * later: never inside the call that changed the mix. Changes within one application coalesce into one
 * report per lane; separate applications queue separate reports (a lane going A, B, A owes three). */
function echoChanges(): void {
  fakeMixes.forEach((m, lane) => {
    if (!sameLaneMix(m, lastOwed(lane))) echoQueue.push({ lane, mix: copyMix(m) });
  });
  if (echoScheduled || echoHeld || echoQueue.length === 0) return;
  echoScheduled = true;
  queueMicrotask(() => {
    echoScheduled = false;
    if (!echoHeld) flushEchoes();
  });
}

/** Report each owed lane mix, in order, that differs from the last reported: one frame per report. */
function flushEchoes(): void {
  const owed = echoQueue.splice(0);
  for (const { lane, mix } of owed) {
    if (sameLaneMix(mix, reported[lane])) continue;
    reported[lane] = mix;
    const frame: FeedFrame = {
      seq: 0,
      reset: false,
      catchUp: false,
      events: [{ type: 'Mix', frame: 0, lane, mix: copyMix(mix) }],
      device: [],
      anchor: null,
      meter: lastMeter,
      peaks: [],
      scope: null,
      tuner: null,
    };
    for (const onFrame of engineSubscribers) onFrame(frame);
  }
}

// ── The fake's toggles: CLICK, END STOP, FIXED, RETAKE, AUTO REC, each input send and GO LIVE, as the engine owns them ──

/** Each toggled setting as the fake holds it, by `toggleKey`: a setter sets it, a toggle switches it. A
 * slot's GO LIVE is held in `fakeLive` instead. */
const fakeToggles = new Map<string, boolean>();
const toggleKey = (t: EngineToggle): string =>
  typeof t === 'string' ? t : 'Send' in t ? `Send:${t.Send}` : 'Units' in t ? `Units:${t.Units}` : `Live:${t.Live}`;
const toggleValue = (t: EngineToggle): boolean =>
  typeof t === 'object' && 'Live' in t ? fakeLive[t.Live] : (fakeToggles.get(toggleKey(t)) ?? false);
function setToggleValue(t: EngineToggle, on: boolean): void {
  if (typeof t === 'object' && 'Live' in t) setFakeLive(t.Live, on);
  else fakeToggles.set(toggleKey(t), on);
}
/** What the fake knows of the looper for the toggles' gate, as the scripted frames left it: each lane's
 * state, the master, the tempo's lock, the selected lane (a refusal's lane: the scripted `Selected`, not
 * a `SelectTrack` the UI sent, which the fake does not answer); and the tempo and meter the chain's ECHO
 * meters run at (the last scripted `Transport`; 120 at first, a reset without one keeps the tempo in 4/4). */
const gateView = {
  states: /* @__PURE__ */ Array.from({ length: ENGINE_LANES }, (): LaneState => 'Empty'),
  /** Each lane's last scripted `LaneInfo` (an EMPTY lane's until one), which a `SetChain` echoes with its
   * `chained` changed. */
  lanes: /* @__PURE__ */ Array.from({ length: ENGINE_LANES }, (): LaneInfo => emptyLaneInfo()),
  master: 0,
  locked: false,
  selected: 0,
  bpm: 120,
  meter: FOUR_FOUR,
};

function emptyLaneInfo(): LaneInfo {
  return { state: 'Empty', length: 0, armed: false, autoArmed: false, canUndo: false, canReverse: false, reversed: false, stopAt: null, fading: false, retakePass: 0, clearArmed: false, chained: false, next: false };
}

/** The take chain's mark (`SetChain`), as the engine applies it: only on a lane the scripted frames
 * left EMPTY, answered by that lane's `Lane` (its last scripted info with `chained` changed) a microtask
 * later, in the toggles' frame; a mark that changes nothing is not answered. The handoff is the engine's
 * (`tests/take_chain.rs`): a probe scripts a running chain. */
function applyChainCommand(c: EngineCommand): void {
  if (typeof c !== 'object' || !('SetChain' in c)) return;
  const [lane, on] = c.SetChain;
  const info = gateView.lanes[lane];
  if (!info || info.state !== 'Empty' || info.chained === on) return;
  gateView.lanes[lane] = { ...info, chained: on };
  toggleAnswers.push({ type: 'Lane', frame: 0, lane, info: { ...gateView.lanes[lane] } });
  scheduleToggleAnswers();
}

/** The setters that set a toggled setting outright: the setting and the value. */
function setterToggle(c: EngineCommand): [EngineToggle, boolean] | null {
  if (typeof c !== 'object') return null;
  if ('SetMetronome' in c) return ['Click', c.SetMetronome];
  if ('SetLoopEndStop' in c) return ['EndStop', c.SetLoopEndStop];
  if ('SetFixedLength' in c) return ['Fixed', c.SetFixedLength];
  if ('SetRetake' in c) return ['Retake', c.SetRetake];
  if ('SetAutoRecord' in c) return ['AutoRec', c.SetAutoRecord];
  if ('SetInputSend' in c) return [{ Send: c.SetInputSend[0] }, c.SetInputSend[1]];
  if ('SetSlotLive' in c) return [{ Live: c.SetSlotLive[0] as 0 | 1 }, c.SetSlotLive[1]];
  return null;
}

/** A lane records or overdubs, as the scripted frames show it: the fake's stand-in for a take existing. */
const capturing = (): boolean => gateView.states.some((s) => s === 'Recording' || s === 'Overdubbing');

/** The engine's `Looper::toggle_gate`: FIXED, RETAKE and AUTO REC not while a lane records or overdubs,
 * FIXED not under RETAKE over a loop, AUTO REC not once the tempo is locked. */
function toggleRefusal(key: string): Refusal | null {
  if (key === 'Fixed' && capturing()) return 'FixedCapturing';
  if (key === 'Fixed' && fakeToggles.get('Retake') === true && gateView.master > 0) return 'FixedRetake';
  if (key === 'Retake' && capturing()) return 'RetakeCapturing';
  if (key === 'AutoRec' && capturing()) return 'AutoRecCapturing';
  if (key === 'AutoRec' && gateView.locked) return 'AutoRecLocked';
  return null;
}

/** What the fake answers on the feed for the toggles it applied, a microtask later (`flushToggles`). */
const toggleAnswers: EngineEvent[] = [];
let togglesScheduled = false;

/** Apply `c` to the fake's toggles as the engine does, each applied command answered once: a setter
 * sets one and is answered by `Toggled` (changed or not); a toggle (`{Action:{Toggle}}`, or `ActionOn`
 * with its lane ignored) is judged and switched, answered by `Toggled` or by `Refused` on the selected
 * lane. */
function applyToggleCommand(c: EngineCommand): void {
  const set = setterToggle(c);
  const action = set || typeof c !== 'object' ? null : 'Action' in c ? c.Action : 'ActionOn' in c ? c.ActionOn[1] : null;
  if (set) {
    setToggleValue(set[0], set[1]);
    toggleAnswers.push({ type: 'Toggled', frame: 0, toggle: set[0], on: set[1] });
  } else if (action === null || typeof action !== 'object' || !('Toggle' in action)) {
    return;
  } else {
    const reason = toggleRefusal(toggleKey(action.Toggle));
    if (reason) toggleAnswers.push({ type: 'Refused', frame: 0, lane: gateView.selected, reason });
    else {
      const on = !toggleValue(action.Toggle);
      setToggleValue(action.Toggle, on);
      toggleAnswers.push({ type: 'Toggled', frame: 0, toggle: action.Toggle, on });
    }
  }
  scheduleToggleAnswers();
}

function scheduleToggleAnswers(): void {
  if (togglesScheduled) return;
  togglesScheduled = true;
  queueMicrotask(flushToggles);
}

// ── The fake's tuner: on or off, as the engine owns it (not a toggle: the engine closes it on its own) ──

/** The tuner as the fake holds it. A scripted frame's `Tuner` event sets it; a reset frame turns it off
 * before its events (a reset carries `Tuner` while the engine's tuner is on). */
let fakeTuner = false;

/** Apply `c` to the fake's tuner as the engine does: the press (`{Action:'Tuner'}`, or `ActionOn` with its
 * lane ignored) switches it, refused with `TunerCapturing` on the selected lane on the way on while a lane
 * captures; `SetTuner` sets it (`true` while a lane captures leaves it off, unrefused). A change is
 * answered by `Tuner`, a microtask later, in the toggles' frame (`flushToggles`); `SetTuner` to the value
 * it has is not answered. */
function applyTunerCommand(c: EngineCommand): void {
  if (typeof c !== 'object') return;
  let on: boolean;
  if ('SetTuner' in c) on = c.SetTuner && !capturing();
  else if (('Action' in c ? c.Action : 'ActionOn' in c ? c.ActionOn[1] : null) !== 'Tuner') return;
  else if (!fakeTuner && capturing()) {
    toggleAnswers.push({ type: 'Refused', frame: 0, lane: gateView.selected, reason: 'TunerCapturing' });
    scheduleToggleAnswers();
    return;
  } else on = !fakeTuner;
  if (on === fakeTuner) return;
  fakeTuner = on;
  toggleAnswers.push({ type: 'Tuner', frame: 0, on });
  scheduleToggleAnswers();
}

/** Hand the toggles' answers to the UI, one frame: never inside the call that sent the toggle. */
function flushToggles(): void {
  togglesScheduled = false;
  const events = toggleAnswers.splice(0);
  if (events.length === 0) return;
  const frame: FeedFrame = { seq: 0, reset: false, catchUp: false, events, device: [], anchor: null, meter: lastMeter, peaks: [], scope: null, tuner: null };
  for (const onFrame of engineSubscribers) onFrame(frame);
}

/** A scripted frame's looper state and toggles, for the gate: a reset starts from an empty looper and
 * the settings it carries. */
function applyToggleFrame(frame: Pick<FeedFrame, 'reset' | 'settings' | 'events'>): void {
  if (frame.reset) {
    gateView.states.fill('Empty');
    gateView.lanes.forEach((_, i) => (gateView.lanes[i] = emptyLaneInfo()));
    gateView.master = 0;
    gateView.locked = false;
    gateView.selected = 0;
    // a reset without a Transport keeps the tempo in 4/4, as the UI's store does (`engine-store.ts`)
    gateView.meter = FOUR_FOUR;
    fakeToggles.clear();
    fakeTuner = false;
    frame.settings?.forEach(applyToggleCommand);
  }
  for (const ev of frame.events) {
    if (ev.type === 'Lane') {
      gateView.states[ev.lane] = ev.info.state;
      gateView.lanes[ev.lane] = { ...ev.info };
    } else if (ev.type === 'Transport') {
      gateView.master = ev.master;
      gateView.locked = ev.locked;
      gateView.bpm = ev.bpm;
      gateView.meter = ev.meter;
    } else if (ev.type === 'Selected') gateView.selected = ev.lane;
    else if (ev.type === 'Toggled' && !(typeof ev.toggle === 'object' && 'Live' in ev.toggle)) fakeToggles.set(toggleKey(ev.toggle), ev.on);
    else if (ev.type === 'Tuner') fakeTuner = ev.on;
  }
}

/** A command as the fake applies it: the chain's (`chain-fake.ts`), a lane's mix, the toggles (GO LIVE's
 * included), the tuner and the take chain's mark. */
function applyCommand(c: EngineCommand): void {
  if (chainFake().command(c)) return;
  applyMixCommand(c);
  applyToggleCommand(c);
  applyTunerCommand(c);
  applyChainCommand(c);
}

// ── The fake's GO LIVE: each slot's live flag, as the engine's overview holds it ──────────────────────

/** Each slot's live flag as the fake applied it (`SetSlotLive`, a `Live` toggle); a scripted frame's
 * `live` sets it too. */
const fakeLive: [boolean, boolean] = [false, false];
let liveScheduled = false;

/** Set slot `slot`'s live flag as the engine does; a change is answered on the feed's `live`, a microtask
 * later (never inside the call that sent it), as the engine's feed sends it when it changed. */
function setFakeLive(slot: 0 | 1, on: boolean): void {
  if (fakeLive[slot] === on) return;
  fakeLive[slot] = on;
  if (liveScheduled) return;
  liveScheduled = true;
  queueMicrotask(() => {
    liveScheduled = false;
    const frame: FeedFrame = { seq: 0, reset: false, catchUp: false, events: [], device: [], anchor: null, meter: lastMeter, live: [fakeLive[0], fakeLive[1]], peaks: [], scope: null, tuner: null };
    for (const onFrame of engineSubscribers) onFrame(frame);
  });
}

/** A load sets each loaded lane's mix whole, as the engine clamps it (over a mix sent to the EMPTY
 * lane before). */
function applyMixLoad(header: LoadHeader): void {
  for (const { index: lane, mix } of header.tracks) {
    if (!fakeMixes[lane]) continue;
    fakeMixes[lane] = defaultLaneMix();
    applyMixCommand({ SetVolume: [lane, mix.volume] });
    applyMixCommand({ SetMute: [lane, mix.muted] });
    applyMixCommand({ SetDubFeedback: [lane, mix.dubFeedback] });
    applyMixCommand({ SetPan: [lane, mix.pan ?? 0] });
    mix.fx.forEach((f, k) => {
      applyMixCommand({ SetFxBypass: [lane, FX_ORDER[k], f.bypassed] });
      for (const [key, value] of Object.entries(f.params)) applyMixCommand({ SetFxParam: [lane, key as FxParamId, value] });
    });
  }
}

/** The fake's per-lane mix model, for the engine-wire guard (Node cannot reach `webEngineFake.send`).
 * @public */
export const fakeMixModel = {
  command: applyMixCommand,
  frame: applyMixFrame,
  load: applyMixLoad,
  lane: (i: number): LaneMix => copyMix(fakeMixes[i]),
};

/**
 * The fake's stand-in for the engine's wet master: the stems summed dry under each track's volume, pan
 * (the engine's pan law, each side its own gain) and mute (its snapshot mix) and the master volume and
 * mute the UI last sent (`sent`, as the engine host keeps them). NOT the engine's
 * sound (no FX, no reverb, no OTT, no limiter); it only lets the browser tier's
 * export run, so no probe may claim to test the master's sound with it.
 */
/** The engine's pan law (`pan_gains`), `panGains` in `src/session/wav.ts`: the platform may not import the
 * session layer, so the fake keeps its own copy; `verify/probes/engine-session.mjs` holds the stand-in
 * master to `panGains`. */
function fakePanGains(p: number): [number, number] {
  if (p === 0) return [1, 1];
  if (p >= 1) return [0, Math.SQRT2];
  if (p <= -1) return [Math.SQRT2, 0];
  const t = ((p + 1) * Math.PI) / 4;
  return [Math.SQRT2 * Math.cos(t), Math.SQRT2 * Math.sin(t)];
}

function fakeMaster(header: SnapshotHeader, pcm: readonly Float32Array[], sent: readonly EngineCommand[]): StereoPcm {
  let master = 1;
  let masterMuted = false;
  for (const c of sent) {
    if (typeof c !== 'object') continue;
    if ('SetMasterVolume' in c) master = c.SetMasterVolume;
    else if ('SetMasterMute' in c) masterMuted = c.SetMasterMute;
  }
  const out: StereoPcm = { left: new Float32Array(header.masterLengthFrames), right: new Float32Array(header.masterLengthFrames) };
  // `pcm` holds each track's channels in order: a one-channel track on both sides.
  let at = 0;
  for (const t of header.tracks) {
    const channels = t.channels ?? 1;
    const sides = [pcm[at], pcm[at + channels - 1]];
    at += channels;
    if (masterMuted || t.mix.muted) continue;
    const pan = fakePanGains(t.mix.pan ?? 0);
    [out.left, out.right].forEach((side, c) => {
      const gain = t.mix.volume * pan[c] * master;
      sides[c].forEach((x, i) => (side[i] += gain * x));
    });
  }
  return out;
}

/** What the fake's `snapshot(master)` answers, read from its state when asked: the probe's scripted
 * stems, each track with its mix. */
function snapshotAnswer(master: boolean): ArrayBuffer {
  if (!webEngineFake.snapshotBytes) return encodeSessionBytes({ engine: 0, rate: fakeRate(), masterLengthFrames: 0, bpm: 120, meter: FOUR_FOUR, tracks: [] }, []).buffer;
  const { header, pcm } = splitSessionBytes(webEngineFake.snapshotBytes.slice(0));
  const scripted = header as Omit<SnapshotHeader, 'tracks'> & { tracks: (Omit<SnapshotTrack, 'mix'> & { mix?: LaneMix })[] };
  const stems: SnapshotHeader = { ...scripted, tracks: scripted.tracks.map((t) => ({ ...t, mix: t.mix ?? copyMix(fakeMixes[t.index]) })) };
  if (!master) return encodeSessionBytes(stems, pcm).buffer;
  if (webEngineFake.masterError !== null) return encodeSessionBytes({ ...stems, masterError: webEngineFake.masterError }, pcm).buffer;
  return encodeSessionBytes({ ...stems, master: { frames: stems.masterLengthFrames } }, pcm, fakeMaster(stems, pcm, webEngineFake.sent)).buffer;
}

/** Forced on only by a DEV probe's init script (`verify/probes/engine-seam.mjs`), before the app loads.
 * Read when asked, never at module load: Node guards import this file without Vite's env. */
function engineForced(): boolean {
  return import.meta.env.DEV && (globalThis as { __lfEngineFake?: unknown }).__lfEngineFake === true;
}

const engineSubscribers = new Set<(frame: FeedFrame) => void>();
let fakeStatus: DeviceStatus | null = null;
/** The rate the fake's engine was built at, kept while its device is closed; null before the first open. */
let builtRate: number | null = null;
const fakeRate = () => (globalThis as { __lfEngineFakeRate?: number }).__lfEngineFakeRate ?? 48000;

// ── The fake's native MIDI and input: recorded, never run but a SYNTH pick ─────────────────────────────

const midiCalls: [string, ...unknown[]][] = [];
const inputSent: InputEvent[] = [];
const batches: { epoch: number; items: InputItem[] }[] = [];
let midiSubscriber: ((event: MidiEvent) => void) | null = null;
/** The last input epoch the fake's subscribe answered. */
let fakeEpoch = 0;
/** The learn the fake was asked for, for its `learning` answers and `cancelLearn`'s. */
let fakeLearning: { action: string; target: number | null } | null = null;

/** Hand `raw` (the Rust serde JSON) to the subscriber a microtask later, as the native channel would. */
function emitMidi(raw: unknown): void {
  const event = decodeMidiEvent(raw);
  queueMicrotask(() => midiSubscriber?.(event));
}

/**
 * Pre-boot probe seams, read when the boot reaches them (an init script sets them before the app loads):
 * `__lfMidiSubscribeHold`, a promise the subscribe's epoch waits for (input queued meanwhile waits with it),
 * `__lfMidiImportAnswer`, what the boot's `importLegacy` answers (`'fail'`: it rejects), and `__lfLoadHold`, a
 * promise a `loadSession`'s answer waits for (the startup restore's load, recorded at once).
 */
const preBoot = () =>
  globalThis as { __lfMidiSubscribeHold?: Promise<void>; __lfMidiImportAnswer?: ImportReport | 'fail'; __lfLoadHold?: Promise<void> };

/** Record a native MIDI call at once; its answer waits for `midiHold` while a probe holds it. */
async function midiCall<T>(call: [string, ...unknown[]], answer: () => T): Promise<T> {
  midiCalls.push(call);
  const hold = webEngineFake.midiHold;
  if (hold) await hold;
  return answer();
}

const webMidi: MidiHost = {
  subscribe(onEvent) {
    midiCalls.push(['subscribe']);
    midiSubscriber = onEvent;
    const epoch = ++fakeEpoch;
    const hold = preBoot().__lfMidiSubscribeHold;
    return {
      epoch: hold ? hold.then(() => epoch) : Promise.resolve(epoch),
      stop() {
        if (midiSubscriber === onEvent) midiSubscriber = null;
      },
    };
  },
  learn(epoch, action, target) {
    return midiCall(['learn', epoch, action, target], () => {
      fakeLearning = { action, target };
      emitMidi({ learning: { learning: fakeLearning } });
      return true;
    });
  },
  cancelLearn(epoch) {
    return midiCall(['cancelLearn', epoch], () => {
      const was = fakeLearning !== null;
      fakeLearning = null;
      emitMidi({ learning: { learning: null } });
      return was;
    });
  },
  forget(epoch, revision, index) {
    return midiCall(['forget', epoch, revision, index], () => webEngineFake.editAnswer);
  },
  setMomentary(epoch, revision, index, momentary) {
    return midiCall(['setMomentary', epoch, revision, index, momentary], () => webEngineFake.editAnswer);
  },
  setHold(epoch, revision, index, hold) {
    return midiCall(['setHold', epoch, revision, index, hold], () => webEngineFake.editAnswer);
  },
  assign(epoch, revision, index, portId) {
    return midiCall(['assign', epoch, revision, index, portId], () => webEngineFake.editAnswer);
  },
  importLegacy(epoch, json) {
    return midiCall(['importLegacy', epoch, json], () => {
      const scripted = preBoot().__lfMidiImportAnswer;
      if (scripted === 'fail') throw new Error('The fake refused the import (__lfMidiImportAnswer)');
      return scripted ?? { already: false, unreadable: null, imported: [], blocked: [], rejected: [], skipped: [] };
    });
  },
};

const webInput: InputHost = {
  async send(epoch, items) {
    if (!engineForced()) throw new Error(NO_ENGINE);
    const read = items.map(decodeInputItem);
    batches.push({ epoch, items: read });
    if (webEngineFake.failSends > 0) {
      webEngineFake.failSends--;
      throw new Error('The fake lost the batch (failSends)');
    }
    const commands = read.flatMap((item) => ('engine' in item ? [item.engine] : []));
    // As native MIDI refuses a router command sent as an engine command, the whole batch with it
    // (`midi/mod.rs` `ui_commands`): a SYNTH's pick goes only through `pickSynth` (unit contract §4).
    const routerOnly = commands.find((c) => typeof c === 'object' && 'SetUnitParam' in c && c.SetUnitParam[1] === 'instrument');
    if (routerOnly) throw new Error(`${JSON.stringify(routerOnly)} goes through the note router, not as an engine command`);
    if (webEngineFake.refuseMix && commands.some(isMixCommand)) {
      // It reached the host, which ran none of it.
      webEngineFake.sent.push(...commands);
      throw new Error('The fake engine refused the batch (refuseMix)');
    }
    // As native MIDI answers: no device running (or a rebuild) drops only a press, so a batch without one
    // answers nothing dropped; no room, or a replaced page, refuses a pick too.
    const scripted = webEngineFake.dropped;
    const answer = (scripted === 'noDevice' || scripted === 'rebuilding') && !read.some(pressItem) ? null : scripted;
    const pickRefused = answer === 'full' || answer === 'stale';
    for (const item of read) {
      if ('engine' in item) runCommand(item.engine);
      else {
        inputSent.push(item.input);
        // The router's pick reaches the engine as the unit's `instrument` param (its releases and its
        // target are the router's, which the fake does not run); it is no command the UI sent (`sent`).
        if (typeof item.input === 'object' && 'pickSynth' in item.input && !pickRefused) {
          const { unit, instrument } = item.input.pickSynth;
          const command: EngineCommand = { SetUnitParam: [unit, 'instrument', instrument] };
          if (applyHeld) heldCommands.push(command);
          else applyCommand(command);
        }
      }
    }
    echoChanges();
    const hold = webEngineFake.sendHold;
    if (hold) await hold;
    return answer;
  },
};

/** What native MIDI drops while no device runs (`index.ts` `press`): a note-on, or a looper press (an
 * engine command that sets no setting). */
const pressItem = (item: InputItem): boolean =>
  'engine' in item
    ? !(typeof item.engine === 'object' && Object.keys(item.engine)[0].startsWith('Set'))
    : typeof item.input === 'object' && 'note' in item.input && item.input.note.on;

/** One engine command, as the fake takes it: recorded, then applied, or held while `holdApply` is set. */
function runCommand(command: EngineCommand): void {
  webEngineFake.sent.push(command);
  if (applyHeld) heldCommands.push(command);
  else applyCommand(command);
}

/** The fake device's four canned inputs (unit contract §10); the pick shape is §7's. */
const FAKE_INPUTS: readonly string[] = ['Fake input 1', 'Fake input 2', 'Fake input 3', 'Fake input 4'];
/** A pick the fake's four inputs lack, either side of a pair. */
const lacksPick = (pick: Exclude<InputPick, null>): boolean =>
  (Array.isArray(pick) ? pick : [pick]).some((c) => !Number.isSafeInteger(c) || c < 0 || c >= FAKE_INPUTS.length);

/** The chain per slot, modelled (`chain-fake.ts`): its frames go to the feed's subscribers. Made on first
 * use, never at module load: made at module scope, even under a `@__PURE__` annotation, it shipped this
 * file and the chain fake in the production bundle (measured on 5bae0142; `vite.config.ts` `no-engine-fake`). */
let chainFakeMade: ReturnType<typeof createChainFake> | null = null;
function chainFake(): ReturnType<typeof createChainFake> {
  chainFakeMade ??= createChainFake({
    // The chain answers only when a probe asks for it (`__lfChainFake`): a probe that forces the engine
    // fake alone drives the row as the native build draws it today (`available` false, the fixed topology).
    forced: () => chainPluginsOn(),
    capturing: () => capturing(),
    deliver: (frame) => {
      for (const onFrame of engineSubscribers) onFrame(frame);
    },
    meter: () => lastMeter,
    tempo: () => ({ bpm: gateView.bpm, ...gateView.meter }),
  });
  return chainFakeMade;
}

/** The canned plugins feed the picker: asked by a probe's init script, with the engine fake on. */
const chainPluginsOn = (): boolean => engineForced() && (globalThis as { __lfChainFake?: unknown }).__lfChainFake === true;

/**
 * The engine host's browser stand-in: the browser build has no engine (`available` false) unless a DEV
 * probe forces this fake on. Forced on, it answers `open()` with a canned device, records every batch in `sent` and hands a
 * probe-scripted frame from `emit()` to the subscribers. Not a second looper: what it answers by itself is
 * a lane's mix, reported as the engine's `Mix` once it changes (a mix command, a scripted COPY, CLEAR or
 * MUTE, a load), a toggle (`{Action:{Toggle}}`), switched or refused as the engine's gate would on the
 * looper the scripted frames show, answered by `Toggled` or `Refused`, the tuner (`{Action:'Tuner'}`,
 * `SetTuner`), answered by `Tuner` or `Refused` (`applyTunerCommand`), the take chain's mark (`SetChain`),
 * answered by the lane's `Lane` (`applyChainCommand`), and the chain per slot, modelled
 * whole (`chain-fake.ts`: the platform's `chain`, the unit commands, the OTT's and the ECHO's meters); every other state
 * a probe asserts on is scripted.
 */
export const webEngineFake: EngineFake = {
  get available() {
    return engineForced();
  },
  sent: [],
  opened: [],
  forced: [],
  refusal: null,
  snapshotBytes: null,
  masterError: null,
  snapshots: [],
  snapshotHold: null,
  loadedSessions: [],
  shares: [],
  slotInputChannels: [],
  get holdEcho() {
    return echoHeld;
  },
  set holdEcho(on: boolean) {
    echoHeld = on;
    if (!on) echoChanges();
  },
  get holdApply() {
    return applyHeld;
  },
  set holdApply(on: boolean) {
    applyHeld = on;
    if (on) return;
    heldCommands.splice(0).forEach(applyCommand);
    echoChanges();
  },
  applyNextHeld() {
    const next = heldCommands.shift();
    if (next === undefined) return false;
    applyCommand(next);
    echoChanges();
    return true;
  },
  refuseMix: false,
  async open(request, force = false) {
    if (!engineForced()) throw new Error(NO_ENGINE);
    webEngineFake.opened.push(request);
    webEngineFake.forced.push(force);
    if (webEngineFake.refusal && !force) throw { RateChange: { ...webEngineFake.refusal } };
    // Emptied before the open answers, as native does: a save polled before the probe's next frame must not
    // read the departed engine's loops and count them as held by the new one.
    if (builtRate !== null && builtRate !== fakeRate()) webEngineFake.snapshotBytes = null;
    builtRate = fakeRate();
    // Auto (null) reads input 2, as the engine picks it; so does a pick the fake's inputs lack, either
    // side of a pair (the engine opens it as auto).
    const picks = request.inputChannels.map((p) => (p === null || lacksPick(p) ? 1 : Array.isArray(p) ? ([p[0], p[1]] as [number, number]) : p));
    fakeStatus = {
      backend: request.backend,
      sampleRate: fakeRate(),
      block: request.buffer ?? 256,
      inputName: 'Fake input',
      outputName: 'Fake output',
      alignFrames: 0,
      inputFrames: 0,
      inputOpen: true,
      inputChannels: [picks[0], picks[1]],
      inputRequests: [request.inputChannels[0], request.inputChannels[1]],
    };
    return fakeStatus;
  },
  async close() {
    fakeStatus = null;
  },
  async status() {
    return fakeStatus;
  },
  async setSlotInputChannel(slot, pick) {
    if (!engineForced()) throw new Error(NO_ENGINE);
    // As native: no device open, no pick (`EngineHost::set_slot_input_channel`).
    if (!fakeStatus) throw new Error('no audio device is open');
    if (slot !== 0 && slot !== 1) throw new Error(`slot ${slot} does not exist`);
    if (pick !== null && lacksPick(pick)) throw new Error(`The device lacks input ${JSON.stringify(pick)}`);
    const taken: InputPick = Array.isArray(pick) ? [pick[0], pick[1]] : pick;
    webEngineFake.slotInputChannels.push([slot, taken]);
    if (fakeStatus.inputChannels) {
      const reads = fakeStatus.inputChannels.slice() as [ReadPick, ReadPick];
      reads[slot] = taken ?? 1;
      fakeStatus = { ...fakeStatus, inputChannels: reads };
    }
    if (fakeStatus.inputRequests) {
      const requests = fakeStatus.inputRequests.slice() as [InputPick, InputPick];
      requests[slot] = taken;
      fakeStatus = { ...fakeStatus, inputRequests: requests };
    }
  },
  inputs: FAKE_INPUTS,
  get chain() {
    return chainFake();
  },
  get rig() {
    return rigFake();
  },
  async setShare(endpoint) {
    if (!engineForced()) throw new Error(NO_ENGINE);
    webEngineFake.shares.push(endpoint);
  },
  async snapshot(master) {
    if (!engineForced()) throw new Error(NO_ENGINE);
    webEngineFake.snapshots.push(master);
    const answer = snapshotAnswer(master);
    const hold = webEngineFake.snapshotHold;
    if (hold) await hold;
    return answer;
  },
  async loadSession(bytes) {
    if (!engineForced()) throw new Error(NO_ENGINE);
    webEngineFake.loadedSessions.push(bytes.slice());
    const hold = preBoot().__lfLoadHold;
    if (hold) await hold;
    // The engine refuses a header it cannot read, and sets each lane's mix with its loop.
    applyMixLoad(decodeLoadSession(bytes.slice().buffer).header);
    echoChanges();
  },
  subscribe(onFrame) {
    engineSubscribers.add(onFrame);
    return () => engineSubscribers.delete(onFrame);
  },
  inputSent,
  batches,
  failSends: 0,
  sendHold: null,
  dropped: null,
  midiCalls,
  midiHold: null,
  editAnswer: true,
  midiEmit: emitMidi,
  emit(raw) {
    const frame = decodeFeedFrame(raw);
    applyMixFrame(frame);
    applyToggleFrame(frame);
    if (frame.live) [fakeLive[0], fakeLive[1]] = frame.live;
    if (frame.meter) {
      const [a, b] = frame.meter.peak;
      lastMeter = { peak: [[a[0], a[1]], [b[0], b[1]]], clip: [false, false], record: frame.meter.record };
    }
    chainFake().scripted(frame);
    for (const onFrame of engineSubscribers) onFrame(frame);
    // A scripted COPY, CLEAR or pedal MUTE changed a lane's mix: its report follows, as the engine's.
    echoChanges();
    // A scripted lane that stopped capturing releases the chain's held edits.
    chainFake().judge();
  },
};

export const webPlatform: Platform = {
  kind: 'web',
  pluginHost: webPluginHost,
  engine: webEngineFake,
  get chain() {
    return chainFake().host;
  },
  get rig() {
    return rigFake();
  },
  exports: webExports,
  logs: webLogFolder,
  updates: webUpdates,
  midi: webMidi,
  input: webInput,
};
