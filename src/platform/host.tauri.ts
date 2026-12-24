import { Channel, invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  AppUpdate,
  AppUpdates,
  AsioDeviceInfo,
  AsioStatusReport,
  AudioInputDevice,
  AudioOutputDevice,
  ChainHost,
  EngineHost,
  ExportFiles,
  InputHost,
  LogFolder,
  MidiHost,
  Platform,
  PluginDescriptor,
  PluginFolders,
  PluginHost,
  PluginInfo,
  PluginParamDesc,
  PluginSlot,
  RigHost,
  ToneImport,
  UpdateProgress,
} from './host';
import { decodeRigAnswer, FULL_CHAIN_CAPS, JACK_CHAIN_CAPS, offersBuiltin, rigNoticeReader } from './host';
import { decodeDeviceStatus, decodeFeedFrame, isUnitCommand, type PluginRef, type UnitId } from './engine-wire';
import { decodeDropped, decodeEpoch, decodeImportReport, decodeMidiEvent } from './midi-wire';
// notify.ts is a ROOT-level module (src/notify.ts), not an app layer, so importing it from a platform/
// file is boundary-clean: verify/guards/boundary.mjs's leak regex flags only the app layers above platform/. It's the one user-visible error surface, imported here so a native transport failure below
// reaches the user (not just console.error → the release log).
import { notifyError } from '../notify';

/**
 * Bridge Tauri's async `listen()` (→ Promise<UnlistenFn>) to the synchronous `() => void` unsubscribe
 * the PluginHost API exposes: register in the background, and return a fn that unlistens once the
 * promise resolves — or, if called before resolution, flags so the listener is torn down on arrival.
 */
function subscribe<T>(event: string, handler: (payload: T) => void): () => void {
  let unlisten: UnlistenFn | null = null;
  let cancelled = false;
  void listen<T>(event, (e) => handler(e.payload)).then((u) => {
    if (cancelled) u();
    else unlisten = u;
  });
  return () => {
    cancelled = true;
    unlisten?.();
    unlisten = null;
  };
}

/** Encode a plugin identity as ASCII JSON (\u-escaped) for a tone-import request header. */
function asciiPluginHeader({ format, path, id }: PluginRef): string {
  return JSON.stringify({ format, path, id }).replace(
    /[\u007f-\uffff]/g,
    (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, '0')}`,
  );
}

/**
 * Native CLAP, VST3 and VST2 host over Tauri IPC. Each method maps to a `plugin_*` command in Rust.
 * `window`/`app` command args are injected by Tauri — JS passes only the domain args. Audio never
 * crosses as PCM here: a plugin plays inside the engine's callback. Every request that changes a slot
 * (load, unload, a parameter, the editor) carries this document's `frontendEpoch` (`host_init`), so the
 * host refuses one this page sent before a reload replaced it (`src-tauri/src/engine_io/plugins.rs`).
 */
let frontendEpoch = 0;

function requireEpoch(): number {
  if (frontendEpoch === 0) throw new Error('plugin host not initialized');
  return frontendEpoch;
}

/** Present before the app loads in the Linux JACK shell. A browser on Linux still uses its own platform. */
export const jackHost = '__LF_JACK__' in globalThis;

/** Windows DEV opt-in, read once per page. JACK follows the marker its host injects in every build unless
 * `BLEEPLOOP_TEST_CHAIN=0` keeps the legacy one-plugin seats. */
function readWindowsChain(): boolean {
  if (jackHost || !import.meta.env.DEV) return false;
  try {
    return typeof localStorage !== 'undefined' && localStorage.getItem('lf.chainNative') === '1';
  } catch {
    return false;
  }
}

const windowsChain = readWindowsChain();
const jackChain = jackHost && '__LF_TEST_CHAIN__' in globalThis;
const chainNative = windowsChain || jackChain;

const tauriPluginHost: PluginHost = {
  available: !jackChain,
  library: true,
  async init() {
    frontendEpoch = await invoke<number>('host_init');
  },
  scanPlugins(force = false) {
    return invoke<PluginDescriptor[]>('plugin_scan', { force });
  },
  scanPluginPaths(paths) {
    return invoke<PluginDescriptor[]>('plugin_scan_paths', { paths });
  },
  pluginFolders() {
    return invoke<PluginFolders>('plugin_folders');
  },
  addPluginFolder() {
    return invoke<PluginFolders | null>('plugin_folder_add');
  },
  removePluginFolder(path) {
    return invoke<PluginFolders>('plugin_folder_remove', { path });
  },
  loadPlugin(slot, path, id, toneToken) {
    if (frontendEpoch === 0) throw new Error('plugin host not initialized');
    return invoke<PluginInfo>('plugin_load', { slot, path, id, frontendEpoch, toneToken: toneToken ?? null });
  },
  async unloadPlugin(slot) {
    await invoke('plugin_unload', { slot, frontendEpoch });
  },
  listLoaded() {
    return invoke<PluginInfo[]>('plugin_list_loaded');
  },
  async openEditor(slot) {
    await invoke('plugin_open_editor', { slot, frontendEpoch });
  },
  async closeEditor(slot) {
    await invoke('plugin_close_editor', { slot, frontendEpoch });
  },
  async setParameter(slot, paramId, value) {
    await invoke('plugin_set_param', { slot, paramId, value, frontendEpoch });
  },
  listParams(slot) {
    return invoke<PluginParamDesc[]>('plugin_list_params', { slot });
  },
  onParamChanged(cb) {
    return subscribe<{ slot: PluginSlot; id: number; value: number }>('plugin:param-changed', cb);
  },
  onParamsChanged(cb) {
    return subscribe<PluginSlot>('plugin:params-changed', (slot) => cb(slot));
  },
  onEditorClosed(cb) {
    return subscribe<PluginSlot>('plugin:editor-closed', (slot) => cb(slot));
  },
  // A tone moves as raw bytes both ways, in one body: it is 16 MiB at most (`host/tone.rs`).
  async takeTone(slot) {
    const bytes = await invoke<ArrayBuffer>('plugin_tone_take', { slot });
    return bytes.byteLength > 0 ? new Uint8Array(bytes) : null;
  },
  importTone(slot, bytes, plugin, named) {
    const headers: Record<string, string> = { slot: String(slot), plugin: asciiPluginHeader(plugin) };
    if (named) headers.named = '1';
    return invoke<ToneImport>('plugin_tone_import', bytes, { headers });
  },
  async forgetTone(slot, reloadToken) {
    await invoke('plugin_tone_forget', { slot, token: reloadToken });
  },
  listInputDevices() {
    return invoke<AudioInputDevice[]>('plugin_list_input_devices');
  },
  listOutputDevices() {
    return invoke<AudioOutputDevice[]>('plugin_list_output_devices');
  },
  asioDeviceInfo() {
    return invoke<AsioDeviceInfo | null>('plugin_asio_device_info');
  },
  asioStatus() {
    return invoke<AsioStatusReport>('plugin_asio_status');
  },
  asioProbe(explicit, driver) {
    return invoke<AsioStatusReport>('plugin_asio_probe', { explicit, driver: driver || null });
  },
  asioSwitch(driver) {
    return invoke<AsioStatusReport>('plugin_asio_switch', { driver: driver || null });
  },
  asioDrivers() {
    return invoke<string[]>('plugin_asio_drivers');
  },
};

// The native feed has one subscriber; replacing it retires this document's previous one too.
let stopEngineFeed: (() => void) | null = null;

function retireFeedChannel(channel: Channel<unknown> | null): void {
  if (channel === null) return;
  // Read against @tauri-apps/api 2.11.1: Channel's private cleanupCallback does this,
  // but an index gap prevents its end message from reaching that cleanup.
  const internals = (window as Window & {
    __TAURI_INTERNALS__?: { unregisterCallback?: (id: number) => void };
  }).__TAURI_INTERNALS__;
  internals?.unregisterCallback?.(channel.id);
}

/** One `engine_load_session` call's bytes, and the most `engine_snapshot_part` answers (`PART_BYTES` in
 * `src-tauri/src/session_parts.rs`, with why). */
const SESSION_PART_BYTES = 4 * 1024 * 1024;

/**
 * The native engine over Tauri IPC: each method maps to an `engine_*` command in Rust
 * (`src-tauri/src/engine_io`); the feed arrives on a Tauri Channel. Payloads: `engine-wire.ts`.
 */
const tauriEngineHost: EngineHost = {
  available: true,
  async open(request, force = false) {
    return decodeDeviceStatus(await invoke<unknown>('engine_open', { request, force }));
  },
  async close() {
    await invoke('engine_close');
  },
  async status() {
    const status = await invoke<unknown>('engine_status');
    return status == null ? null : decodeDeviceStatus(status);
  },
  async setSlotInputChannel(slot, pick) {
    await invoke('engine_set_slot_input_channel', { slot, channel: pick });
  },
  async setShare(endpoint) {
    await invoke('engine_set_share', { endpoint });
  },
  // The session moves as raw bytes both ways: a JSON number array of a minute of five lanes would be
  // tens of megabytes of text. In parts, each awaited before the next, so no body is large
  // (`src-tauri/src/session_parts.rs`, which lets go of a transfer that stops halfway).
  async snapshot(master) {
    const { id, total } = await invoke<{ id: number; total: number }>('engine_snapshot', { master });
    const bytes = new Uint8Array(total);
    for (let offset = 0; offset < total; ) {
      const part = new Uint8Array(await invoke<ArrayBuffer>('engine_snapshot_part', { id, offset }));
      if (part.byteLength === 0) throw new Error('A part of the snapshot came back empty.');
      bytes.set(part, offset); // throws for a part past the end
      offset += part.byteLength;
    }
    return bytes.buffer;
  },
  async loadSession(bytes) {
    const total = bytes.byteLength;
    let id: number | null = null;
    for (let offset = 0; offset === 0 || id !== null; offset += SESSION_PART_BYTES) {
      const part = bytes.slice(offset, offset + SESSION_PART_BYTES);
      const headers: Record<string, string> = { offset: String(offset), total: String(total) };
      if (id !== null) headers.id = String(id);
      // The id the next part carries, or null: the engine has the session.
      id = await invoke<number | null>('engine_load_session', part, { headers });
    }
  },
  subscribe(onFrame) {
    stopEngineFeed?.();
    let live = true;
    let reported = false;
    let generation = 0;
    let newest: number | null = null;
    let ackTimer: ReturnType<typeof setTimeout> | null = null;
    let subscribing = false;
    let liveChannel: Channel<unknown> | null = null;

    const ack = () => {
      if (!live) return;
      const gen = generation;
      void invoke<boolean>('engine_feed_ack', { seq: newest }).then((stuck) => {
        if (live && gen === generation && stuck && !subscribing) connect();
      }).catch(() => {
        // The next frame's timer or heartbeat retries a failed ack.
      });
    };

    const connect = () => {
      // Retire the old handler and every pending ack answer before the replacement subscribes.
      const gen = ++generation;
      retireFeedChannel(liveChannel);
      newest = null;
      if (ackTimer !== null) clearTimeout(ackTimer);
      ackTimer = null;
      subscribing = true;
      const channel = new Channel<unknown>();
      liveChannel = channel;
      channel.onmessage = (raw) => {
        if (!live || gen !== generation) return;
        // Even a rejected frame was handed on by this channel: it must not fill the native window.
        if (typeof raw === 'object' && raw !== null && 'seq' in raw && typeof raw.seq === 'number' && Number.isSafeInteger(raw.seq) && raw.seq >= 0) {
          newest = raw.seq;
        }
        if (ackTimer === null) {
          ackTimer = setTimeout(() => {
            ackTimer = null;
            if (live && gen === generation) ack();
          }, 100);
        }
        try {
          onFrame(decodeFeedFrame(raw));
        } catch (err) {
          // One report per subscription: a wire drift would otherwise log 60 times a second.
          if (reported) return;
          reported = true;
          console.error('[host.tauri] engine feed frame rejected', err);
          notifyError('Could not read an update from the audio engine. Restart BleepLoop if the screen stops following it.', err);
        }
      };
      void invoke('engine_feed', { channel }).catch((err: unknown) => {
        retireFeedChannel(channel);
        if (liveChannel === channel) liveChannel = null;
        if (!live || gen !== generation) return;
        console.error('[host.tauri] engine feed subscribe failed', err);
        notifyError('Could not reach the audio engine. Restart BleepLoop.', err);
      }).finally(() => {
        if (gen === generation) subscribing = false;
      });
    };
    const heartbeat = setInterval(ack, 1000);
    const unsubscribe = () => {
      if (!live) return;
      live = false;
      generation++;
      retireFeedChannel(liveChannel);
      liveChannel = null;
      if (ackTimer !== null) clearTimeout(ackTimer);
      clearInterval(heartbeat);
      if (stopEngineFeed === unsubscribe) stopEngineFeed = null;
    };
    stopEngineFeed = unsubscribe;
    connect();
    return unsubscribe;
  },
};

/**
 * Native MIDI over Tauri IPC: each method maps to a `midi_*` command in Rust (`src-tauri/src/engine_io`);
 * the events arrive on a Tauri Channel, which a reload's subscription replaces natively. Payloads:
 * `midi-wire.ts`.
 */
const tauriMidi: MidiHost = {
  subscribe(onEvent) {
    const channel = new Channel<unknown>();
    let live = true;
    let reported = false;
    channel.onmessage = (raw) => {
      if (!live) return;
      try {
        onEvent(decodeMidiEvent(raw));
      } catch (err) {
        // One report per subscription, as the feed's.
        if (reported) return;
        reported = true;
        console.error('[host.tauri] MIDI event rejected', err);
        notifyError('Could not read an update from MIDI. Restart BleepLoop if MIDI stops responding.', err);
      }
    };
    // The page's age: a newer page's subscribe wins over an older page's late one, whatever the order
    // the two calls reach native code in. On Windows under the DEV flag `lf.chainNative` the page subscribes through
    // `midi_subscribe_chain` (DEV builds only, beside the `chain_*` commands), which turns native MIDI's
    // chain mode on for this epoch in the same step, so a learned IN FX pedal switches its built-in units
    // (`Toggle.Units`) from the first event on; a plain subscribe (always so in a release build) turns it off.
    const command = windowsChain ? 'midi_subscribe_chain' : 'midi_subscribe';
    const epoch = invoke<unknown>(command, { channel, origin: performance.timeOrigin }).then(decodeEpoch);
    epoch.catch((err: unknown) => {
      console.error('[host.tauri] MIDI subscribe failed', err);
      notifyError('Could not reach MIDI. Restart BleepLoop to get it back.', err);
    });
    return {
      epoch,
      stop() {
        live = false;
      },
    };
  },
  learn(epoch, action, target) {
    return invoke<boolean>('midi_learn', { epoch, action, target });
  },
  cancelLearn(epoch) {
    return invoke<boolean>('midi_cancel_learn', { epoch });
  },
  forget(epoch, revision, index) {
    return invoke<boolean>('midi_forget', { epoch, revision, index });
  },
  setMomentary(epoch, revision, index, on) {
    return invoke<boolean>('midi_set_momentary', { epoch, revision, index, on });
  },
  setHold(epoch, revision, index, on) {
    return invoke<boolean>('midi_set_hold', { epoch, revision, index, on });
  },
  assign(epoch, revision, index, portId) {
    return invoke<boolean>('midi_assign', { epoch, revision, index, portId });
  },
  async importLegacy(epoch, json) {
    if (jackHost) return null; // Hardware MIDI bindings are Windows-only.
    const report = await invoke<unknown>('midi_import_legacy', { epoch, json });
    return report === null ? null : decodeImportReport(report);
  },
};

/** The outbox's batches over Tauri IPC (`input_send`, synchronous on the main thread natively). */
const tauriInput: InputHost = {
  async send(epoch, items) {
    // Unit contract §2: unit commands reach `input_send` only with the chain host on. The outbox also
    // drops them when the chain host is off (`src/platform/index.ts` `enqueueEngine`).
    if (!chainNative && items.some((item) => 'engine' in item && isUnitCommand(item.engine))) throw new Error(NO_CHAIN);
    return decodeDropped(await invoke<unknown>('input_send', { epoch, items }));
  },
};

/** One `export_save_part` call's bytes: an export reaches ~691 MB at 48 kHz, more than one body should. */
const EXPORT_PART_BYTES = 8 * 1024 * 1024;

/** The export over Tauri IPC, in parts, each awaited before the next (`src-tauri/src/export_save.rs`). */
const tauriExports: ExportFiles = {
  async save(bytes, filename) {
    const total = bytes.byteLength;
    for (let offset = 0; ; offset += EXPORT_PART_BYTES) {
      const part = bytes.slice(offset, offset + EXPORT_PART_BYTES);
      const headers = { name: filename, offset: String(offset), total: String(total) };
      const landed = await invoke<string | null>('export_save_part', part, { headers });
      if (offset + part.byteLength < total) continue;
      if (landed === null) throw new Error('The last part of the export was not answered with its file.');
      return landed;
    }
  },
};

/** The release log's folder over Tauri IPC: `app_log_dir` / `app_open_log_dir` in `lib.rs`. */
const tauriLogFolder: LogFolder = {
  available: true,
  path() {
    return invoke<string>('app_log_dir');
  },
  async open() {
    await invoke('app_open_log_dir');
  },
};

/** The updater over Tauri IPC: `app_update_check` / `app_update_download` / `app_update_install` in `update.rs`. A `tauri dev`
 * build never checks: its version is the next release's, and the probes launch it many times. On Linux only a
 * release running from its AppImage checks (its marker: `lib.rs`), the one file an update can replace. */
const tauriUpdates: AppUpdates = {
  available: !import.meta.env.DEV && (!jackHost || '__LF_APPIMAGE__' in globalThis),
  check() {
    return invoke<AppUpdate | null>('app_update_check');
  },
  async download() {
    await invoke('app_update_download');
  },
  async install() {
    await invoke('app_update_install');
  },
  onProgress(cb) {
    // `update.rs` serializes its `Progress` enum with `tag = "stage"`, so the payload IS the union.
    void listen<UpdateProgress>('lf://update-progress', (event) => cb(event.payload));
  },
};

const NO_CHAIN = 'The native chain host is off (enable lf.chainNative in DEV; on JACK, BLEEPLOOP_TEST_CHAIN=0 turns it off).';
const noChain = async (): Promise<never> => {
  throw new Error(NO_CHAIN);
};

// Tauri does not guarantee two async commands start in the order sent, so structural calls on one
// slot run one after another (mirroring `chain-fake.ts`'s `onSlot`).
const chainSlotTails: [Promise<unknown>, Promise<unknown>] = [Promise.resolve(), Promise.resolve()];
const chainUnitSlots = new Map<UnitId, PluginSlot>();
function onChainSlot<T>(slot: PluginSlot, op: () => Promise<T>): Promise<T> {
  const run = chainSlotTails[slot].then(op);
  chainSlotTails[slot] = run.catch(() => {});
  return run;
}
function onChainUnit<T>(unit: UnitId, op: () => Promise<T>): Promise<T> {
  const slot = chainUnitSlots.get(unit);
  return slot === undefined ? op() : onChainSlot(slot, op);
}

/** Keyed on the shell, not on the chain's availability: the UI draws the same chain controls either way. */
const chainCaps = jackHost ? JACK_CHAIN_CAPS : FULL_CHAIN_CAPS;

const noChainEditor = { openEditor: noChain, closeEditor: noChain, onEditorClosed: () => () => {} };
const noChainParams = { listParams: noChain, setParameter: noChain, onParamChanged: () => () => {}, onParamsChanged: () => () => {} };
const noChainTones = { reload: noChain, importTone: noChain, forgetTone: noChain };
const noChainTake = { takeTone: noChain };

/** The chain per slot over Tauri IPC (unit contract §2); a call `chainCaps` leaves out answers `noChain`. */
const tauriChainHost: ChainHost = chainNative
  ? {
      available: true,
      caps: chainCaps,
      async add(slot, unit, spec, at, toneToken) {
        const offered = spec.kind === 'plugin' ? chainCaps.pluginFormats.includes(spec.plugin.format) : offersBuiltin(chainCaps, spec.kind);
        if (!offered) throw new Error('On Linux a slot takes the built-ins and CLAP or VST3 plugins.');
        const frontendEpoch = requireEpoch();
        return onChainSlot(slot, async () => {
          const res = await invoke<'seated' | 'waiting'>('chain_add', {
            slot,
            unit,
            spec,
            at,
            toneToken: toneToken ?? null,
            frontendEpoch,
          });
          chainUnitSlots.set(unit, slot);
          return res;
        });
      },
      async remove(unit) {
        const frontendEpoch = requireEpoch();
        const slot = chainUnitSlots.get(unit);
        return onChainUnit(unit, async () => {
          await invoke('chain_remove', { unit, frontendEpoch });
          if (slot !== undefined && chainUnitSlots.get(unit) === slot) chainUnitSlots.delete(unit);
        });
      },
      async recall(slot, units) {
        const frontendEpoch = requireEpoch();
        return onChainSlot(slot, async () => {
          await invoke('chain_recall', { slot, units, frontendEpoch });
          for (const [unit, at] of chainUnitSlots) if (at === slot) chainUnitSlots.delete(unit);
          for (const { id } of units) chainUnitSlots.set(id, slot);
        });
      },
      async reload(unit, plugin, since, toneToken) {
        const frontendEpoch = requireEpoch();
        return onChainUnit(unit, () =>
          invoke<'reloaded' | 'moved' | 'failed'>('chain_reload', {
            unit,
            plugin,
            since,
            toneToken,
            frontendEpoch,
          }),
        );
      },
      async move(unit, to) {
        const frontendEpoch = requireEpoch();
        return onChainUnit(unit, async () => {
          await invoke('chain_move', { unit, to, frontendEpoch });
        });
      },
      async openEditor(unit) {
        await invoke('chain_open_editor', { unit, frontendEpoch: requireEpoch() });
      },
      async closeEditor(unit) {
        await invoke('chain_close_editor', { unit, frontendEpoch: requireEpoch() });
      },
      onEditorClosed(cb) {
        return subscribe<{ unit: UnitId }>('chain:editor-closed', ({ unit }) => cb(unit));
      },
      async listParams(unit) {
        return invoke<PluginParamDesc[]>('chain_list_params', { unit, frontendEpoch: requireEpoch() });
      },
      async setParameter(unit, paramId, value) {
        await invoke('chain_set_param', { unit, paramId, value, frontendEpoch: requireEpoch() });
      },
      onParamChanged(cb) {
        return subscribe<{ unit: UnitId; id: number; value: number }>('chain:param-changed', cb);
      },
      onParamsChanged(cb) {
        return subscribe<{ unit: UnitId }>('chain:params-changed', ({ unit }) => cb(unit));
      },
      async takeTone(unit) {
        const bytes = await invoke<ArrayBuffer>('chain_tone_take', { unit, frontendEpoch: requireEpoch() });
        return bytes.byteLength > 0 ? new Uint8Array(bytes) : null;
      },
      async importTone(slot, bytes, plugin, unit, named) {
        const headers: Record<string, string> = {
          slot: String(slot),
          plugin: asciiPluginHeader(plugin),
          epoch: String(requireEpoch()),
        };
        if (unit !== undefined) headers.unit = String(unit);
        if (named) headers.named = '1';
        return invoke<{ token: number | null; name: string; matches: UnitId[] }>('chain_tone_import', bytes, { headers });
      },
      async forgetTone(token) {
        await invoke('chain_tone_forget', { token, frontendEpoch: requireEpoch() });
      },
      ...(chainCaps.editor ? {} : noChainEditor),
      ...(chainCaps.params ? {} : noChainParams),
      ...(chainCaps.tones ? {} : noChainTones),
      ...(chainCaps.exportTones ? {} : noChainTake),
    }
  : {
      available: false,
      caps: chainCaps,
      add: noChain,
      remove: noChain,
      recall: noChain,
      move: noChain,
      ...noChainEditor,
      ...noChainParams,
      ...noChainTones,
      ...noChainTake,
    };

const NO_RIG = 'The native rig record is off (enable lf.chainNative in DEV; on JACK, BLEEPLOOP_TEST_CHAIN=0 turns it off).';

/** The event native tells every page a restore notice with (`src-tauri/src/engine_io/rig/host.rs` `RIG_NOTICE`). */
const RIG_NOTICE = 'rig:notice';

/**
 * Chain mode's rig record over Tauri IPC (`rig_open`, `rig_import`, `rig_seen`, the `rig:notice` event), on
 * Windows and on the JACK chain profile alike. The import carries this document's epoch (`host_init`), so a
 * replaced page's import is refused (`'stale'`). `onNotice` resolves once `listen()` registered the listener.
 */
const tauriRig: RigHost = chainNative
  ? {
      available: true,
      async open() {
        return decodeRigAnswer(await invoke<unknown>('rig_open'), 'open');
      },
      async import(text) {
        return decodeRigAnswer(await invoke<unknown>('rig_import', { text, frontendEpoch: requireEpoch() }), 'import');
      },
      async seen(id) {
        await invoke('rig_seen', { id });
      },
      onNotice(cb) {
        const read = rigNoticeReader(cb);
        return listen<unknown>(RIG_NOTICE, (e) => read(e.payload));
      },
    }
  : {
      available: false,
      open: () => Promise.reject(new Error(NO_RIG)),
      import: () => Promise.reject(new Error(NO_RIG)),
      seen: () => Promise.reject(new Error(NO_RIG)),
      onNotice: () => Promise.reject(new Error(NO_RIG)),
    };

/**
 * Tauri platform: the native CLAP/VST3/VST2 `pluginHost`, the native `engine`, its `chain` and `rig` (DEV with
 * `lf.chainNative`), native `midi` and `input`,
 * the export's save (`exports`), the release log's folder (`logs`) and the updater (`updates`).
 */
export const tauriPlatform: Platform = {
  kind: 'tauri',
  pluginHost: tauriPluginHost,
  engine: tauriEngineHost,
  chain: tauriChainHost,
  rig: tauriRig,
  midi: tauriMidi,
  input: tauriInput,
  exports: tauriExports,
  logs: tauriLogFolder,
  updates: tauriUpdates,
};

// ── Close guard: Rust vetoes CloseRequested and forwards it as an event ────────────────────────

/**
 * Fires when the OS close button was pressed and Rust vetoed it. The app decides (a jam in progress
 * warrants a confirm) and calls `tauriConfirmClose` to actually close. Registered once for the app's
 * lifetime — the window closing IS the teardown, so no unlisten is kept.
 */
export function tauriOnCloseRequested(cb: () => void): void {
  void listen('lf://close-requested', () => cb());
}

/** Allow the close and close the window (the Rust side flips its guard and calls `window.close()`). */
export function tauriConfirmClose(): Promise<void> {
  return invoke('app_confirm_close');
}

// ── DEV diagnostics (Tauri only; reported to `tauri dev` stdout — no Playwright into WebView2) ────

/**
 * One-shot DEV startup diagnostic: report WebView2-internal facts to the Rust side (printed to
 * `tauri dev` stdout) so headless verification can read them — there is no Playwright into
 * WebView2. Best-effort; never throws into app startup. Informational only — it does NOT load any
 * plugin (the plugin-picker UI drives load/editor/param).
 */
export async function reportTauriDiagnostics(): Promise<void> {
  const report: Record<string, unknown> = {
    host: 'tauri',
    secureContext: self.isSecureContext === true,
    userAgent: navigator.userAgent,
  };
  void runBenchStalls();
  await emitDiag(report);
}

/**
 * DEV: the MIDI latency benchmark's UI stalls (`src-tauri/src/engine_io/midi_bench.rs`; how to run it:
 * `docs/VERIFY.md` § MIDI latency benchmark). When the benchmark asks for them, the page first measures
 * its clock's offset to the Rust side over a few round trips, then keeps the main thread busy for `ms`
 * every `everyMs` and reports each window in `performance.now()` time, which Rust places through that
 * offset (no IPC delay moves a window). Stops once the benchmark has ended. Nothing runs when no
 * benchmark asked.
 */
async function runBenchStalls(): Promise<void> {
  if (!import.meta.env.DEV) return;
  let plan: { everyMs: number; ms: number } | null;
  try {
    plan = await invoke<{ everyMs: number; ms: number } | null>('midi_bench_stall_plan');
    if (!plan) return;
    const samples: [number, number, number][] = [];
    for (let i = 0; i < 20; i++) {
      const sent = performance.now();
      const rust = await invoke<number>('midi_bench_clock');
      samples.push([sent, rust, performance.now()]);
    }
    if (!(await invoke<unknown>('midi_bench_clock_sync', { samples }))) return;
  } catch {
    return;
  }
  const { everyMs, ms } = plan;
  const timer = setInterval(() => {
    const start = performance.now();
    while (performance.now() - start < ms) {
      // A long main-thread task, on purpose: what a UI event waits behind.
    }
    invoke<boolean>('midi_bench_stall', { startMs: start, endMs: performance.now() })
      .then((more) => {
        if (!more) clearInterval(timer);
      })
      .catch(() => clearInterval(timer));
  }, everyMs);
}

/**
 * DEV: end the host process at once (`debug_abort`: `std::process::abort`, as a plugin crashing the host
 * would), for the storage-kill probe (`src/debug/storage-kill.ts`). `setAt` is the page's `Date.now()` at
 * the write it measures; Rust prints the lag. Resolves never when it works; rejects in a release build.
 */
export function tauriDebugAbort(setAt: number): Promise<void> {
  return invoke('debug_abort', { setAt });
}

async function emitDiag(report: Record<string, unknown>): Promise<void> {
  try {
    await invoke('diag', { report: JSON.stringify(report) });
  } catch {
    /* diag is best-effort — never block startup */
  }
}
