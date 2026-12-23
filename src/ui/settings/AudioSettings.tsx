import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount, type JSX } from 'solid-js';
import { availablePlugins, scanning } from '../state/instrument';
import {
  asioAvailable,
  asioDeviceInfo,
  asioDrivers,
  asioEnabled,
  asioOffered,
  asioRetryable,
  asioStatus,
  probeAsio,
  usingAsio,
  bufferFrames,
  sampleRatePick,
  inputDevices,
  lastDeviceEdit,
  type DeviceEdit,
  outputDevices,
  refreshAndPruneDevices,
  refreshAsioDrivers,
  saveSlotInputChannels,
  setAsioEnabled,
  setBufferSize,
  setSampleRatePick,
} from '../state/audio-devices';
import {
  anyPortOpen,
  assign,
  awaitingRelease,
  bindings,
  cancelLearn,
  forget,
  learn,
  learning,
  ports,
  portsSummary,
  setHold,
  setMomentary,
} from '../state/midi';
import {
  addPluginFolder,
  pluginFolders,
  pluginFoldersBusy,
  pluginsPageShown,
  refreshPluginFolders,
  removePluginFolder,
} from '../state/plugin-folders';
import { ACTION_LABELS, isLaneAction, type ActionId, type Target } from '../../app/actions';
import { jackHost, platform, type ListedBinding, type MidiBinding } from '../../platform';
import {
  BUFFER_FRAMES_OPTIONS,
  DEFAULT_BUFFER_FRAMES,
  asioBufferChoice,
  defaultSlotInputChannels,
  rateChoice,
  readAudioDeviceSettings,
  writeAudioDeviceSettings,
  type BufferFrames,
  type SampleRate,
} from '../state/audio-settings';
import { looper, sampleRate } from '../state/audio';
import {
  engineDevice,
  engineOpenFailure,
  engineShare,
  openEngineDevice,
  setEngineShare,
  switchEngineAsioDriver,
  takeHoldsDevice,
} from '../state/engine-store';
import { sharesInterface } from './share-target';
import { SETTINGS_PAGE_LABELS, type SettingsPage } from '../../settings-opener';
import './audio-settings.css';

/**
 * Global Audio Settings popover: the engine's input and output device, Share output, the buffer size,
 * the sample rate, the ASIO low-latency tier and its driver, the MIDI learn row, the plugin folders and
 * the diagnostics, all GLOBAL last-used preferences (the folder list is the native host's to keep). Mounted
 * inside a `<Show>` in app.tsx, so it re-reads persisted state each time it opens (persisted localStorage
 * is the source of truth; these local signals mirror it).
 *
 * Four pages behind a rail, in the order a jam needs them: DEVICE (ASIO, driver, buffer, rate, the
 * round trip they give, the Windows devices and Share), MIDI PEDALS, PLUGINS, DIAGNOSTICS. The page is the
 * opener's (`page`, app.tsx): the gear opens DEVICE. Every page stays mounted, the others `hidden`, so
 * each tab's aria-controls names a live panel and a page's state survives a look at another.
 *
 * A device, buffer, rate or driver pick reopens the engine's device at once (a rate the loops were not
 * recorded at asks first: `openEngineDevice`); the input channel is each slot's own pick (the slot
 * header, `src/ui/instrument/SlotControls.tsx`); the ASIO driver row switches the driver live, and the
 * Buffer and Sample rate selects offer only the sizes and rates that driver takes. A reopen ends a take,
 * so while one is in flight every control that reopens the device is disabled and a line says why
 * (`takeHoldsDevice`); Share, which switches in place, stays live.
 */

/** Which pages this platform exposes, including through links from outside the panel. */
export function settingsPageAvailable(id: SettingsPage): boolean {
  if (id === 'midi') return !jackHost;
  if (id === 'plugins') return pluginsPageShown(jackHost, platform.pluginHost);
  return true;
}

/** The panel's pages, in the rail's order. */
const PAGES = (['device', 'midi', 'plugins', 'diagnostics'] as const).filter(settingsPageAvailable).map((id) => ({ id, label: SETTINGS_PAGE_LABELS[id] }));

/** A rail lamp, the lane LED's vocabulary (the FX pill's socket): unlit, lit warm-white while the page's
 * thing works, amber (the command bar lamp's warning) while it needs the player. */
type Lamp = 'off' | 'lit' | 'warn';

/** One page: a tab panel, hidden while another shows. A page with no control of its own (`readOnly`:
 * DIAGNOSTICS) is a Tab stop itself, as Help's panels are, so Tab from its rail tab lands on it instead
 * of leaving the panel; a click on it is blurred again (`src/app/transport-keys.ts`). */
function Page(props: { id: SettingsPage; shown: SettingsPage; readOnly?: boolean; children: JSX.Element }) {
  if (!settingsPageAvailable(props.id)) return null;
  return (
    <div
      class="audio-settings__page"
      id={`lf-settings-${props.id}`}
      role="tabpanel"
      aria-labelledby={`lf-settings-tab-${props.id}`}
      tabindex={props.readOnly ? 0 : undefined}
      hidden={props.shown !== props.id}
    >
      {props.children}
    </div>
  );
}

/** "2 PEDALS", "1 PLUGIN", "NONE": a rail count. */
const count = (n: number, one: string, many: string): string => (n === 0 ? 'none' : `${n} ${n === 1 ? one : many}`);

/** What the last scan found and did not load, as PLUGINS lists it: the failed bundles first (a rescan
 * may bring them back), then the ones this build cannot host, each row with its kind word. */
const notLoaded = () => [
  ...pluginFolders().failed.map((p) => ({ ...p, kind: 'failed' })),
  ...pluginFolders().unsupported.map((p) => ({ ...p, kind: 'unsupported' })),
];

/** Processing-block duration, not an input-to-output latency estimate. */
function bufferMs(frames: number, rate = sampleRate()): string {
  return `~${((frames / rate) * 1000).toFixed(1)} ms/block`;
}

/** A rate as the Sample rate select names it: "44.1 kHz", "48 kHz". */
const kHz = (hz: number): string => `${hz / 1000} kHz`;

/** Reopen the engine's device on the saved picks, then `synced`: a switch the player declines puts back
 * the picks of the device that runs. */
function reopenEngine(synced: () => void, edit?: DeviceEdit): void {
  if (platform.engine.available) void openEngineDevice(edit).then(synced);
}

const ACTION_IDS = Object.keys(ACTION_LABELS) as ActionId[];
const LANE_ACTION_IDS = ACTION_IDS.filter(isLaneAction);
const GLOBAL_ACTION_IDS = ACTION_IDS.filter((id) => !isLaneAction(id));

/** A learned message as the bindings list shows it: "CC 64 · ch 1". */
function midiSource(b: MidiBinding): string {
  return `${b.kind === 'cc' ? 'CC' : 'note'} ${b.number} · ch ${b.channel + 1}`;
}

/** A binding's action as the list names it: "Play / stop · Track 2" for a lane action on a named track. */
function bindingAction(b: MidiBinding): string {
  return b.target === null ? ACTION_LABELS[b.action] : `${ACTION_LABELS[b.action]} · Track ${b.target + 1}`;
}

/** Why a stored binding does not run now, or null when it does (native MIDI's `BindingState`; a live one
 * whose port is here but not open runs nothing either). */
function notLive(l: ListedBinding): string | null {
  switch (l.state) {
    case 'live': {
      const port = ports().find((p) => p.id === l.binding.portId);
      if (!port || port.state === 'open') return null;
      return port.state === 'busy' ? `${l.displayName} is held by another program` : `${l.displayName} is not open`;
    }
    case 'blocked':
      return l.blocked ?? `waits for ${l.displayName}`;
    case 'noPort':
      return `${l.displayName} is not connected`;
    case 'severalPorts':
      return `several connected ports are named ${l.displayName}`;
    case 'severalAbsent':
      return `another missing port is named ${l.displayName}`;
  }
}

/** The player picks the port for a binding no port can be found for alone: one waiting for the player
 * (blocked), one whose name several ports carry, or one no present port answers to (its port may be away,
 * or carry another name than the one stored: a Web MIDI name WinMM spells otherwise). Unassigned, the last
 * runs once a port of its name is here, with no pick. */
const ASSIGNABLE: readonly ListedBinding['state'][] = ['blocked', 'noPort', 'severalPorts', 'severalAbsent'];

/** Why LEARN cannot listen, or null when it can (a port is open). */
function learnBlocked(): string | null {
  if (anyPortOpen()) return null;
  return ports().some((p) => p.state === 'busy') ? 'The MIDI input is held by another program' : 'No MIDI input is open';
}

export function AudioSettings(props: { page: SettingsPage; onPage: (page: SettingsPage) => void }) {
  const persisted = readAudioDeviceSettings();
  const [selectedDevice, setSelectedDevice] = createSignal(persisted.inputDeviceId);
  const [selectedOutput, setSelectedOutput] = createSignal(persisted.outputDeviceId);
  const [selectedDriver, setSelectedDriver] = createSignal(persisted.asioDriver);
  // The action the MIDI learn row binds to. A learn still listening when the panel closes is cancelled,
  // so a later pedal press cannot bind out of sight.
  const [learnPick, setLearnPick] = createSignal<ActionId>(ACTION_IDS[0]);
  const [learnTarget, setLearnTarget] = createSignal<Target>(null);
  onCleanup(cancelLearn);
  // A learn listening on the MIDI page is out of sight on another page too: leaving the page cancels it.
  createEffect(
    on(
      () => props.page,
      (page) => {
        if (page !== 'midi') cancelLearn();
      },
      { defer: true },
    ),
  );

  const tabEls: Partial<Record<SettingsPage, HTMLButtonElement>> = {};
  const onTabKey = (e: KeyboardEvent) => {
    const at = PAGES.findIndex((p) => p.id === props.page);
    const to = { ArrowUp: at - 1, ArrowDown: at + 1, Home: 0, End: PAGES.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    const next = PAGES[(to + PAGES.length) % PAGES.length].id;
    props.onPage(next);
    tabEls[next]?.focus();
  };

  // What the device side runs, in one word: DEVICE's rail state, DIAGNOSTICS' while no device runs and
  // the ASIO row's, so one state reads one way wherever it shows.
  const deviceState = (): { lamp: Lamp; word: string } => {
    const d = engineDevice();
    if (d) return { lamp: 'lit', word: d.backend.toUpperCase() };
    if (engineOpenFailure()) return { lamp: 'warn', word: 'no device' };
    return { lamp: 'off', word: platform.engine.available ? 'starting' : 'no engine' };
  };

  // The rail's lamp and word for each page.
  const railState: Record<SettingsPage, () => { lamp: Lamp; word: string }> = {
    device: deviceState,
    midi: () => {
      const list = bindings();
      // Amber only for a binding that waits for the player's pick; one whose port is away just waits.
      const waits = list.some((l) => l.state === 'blocked' || l.state === 'severalPorts' || l.state === 'severalAbsent');
      return { lamp: waits ? 'warn' : anyPortOpen() ? 'lit' : 'off', word: count(list.length, 'pedal', 'pedals') };
    },
    plugins: () => {
      if (!platform.pluginHost.library) return { lamp: 'off', word: 'off' };
      if (scanning()) return { lamp: 'off', word: 'scanning' };
      const n = availablePlugins().length;
      return { lamp: n > 0 ? 'lit' : 'off', word: count(n, 'plugin', 'plugins') };
    },
    // The command bar lamp (app.tsx `systemWarn`), which watches the device alone: its word claims
    // audio only, and the other pages' lamps stay their own.
    diagnostics: () => (engineDevice() ? { lamp: 'lit', word: 'audio ok' } : deviceState()),
  };

  // The DEVICE page's round trip: what the driver reports for the device that runs (input plus output
  // latency, `DeviceStatus.alignFrames`), in ms, then frames and backend. A driver that reports none
  // (the browser rig's 0) says so.
  const roundTripReported = () => (engineDevice()?.alignFrames ?? 0) > 0;
  const roundTrip = () => {
    const d = engineDevice();
    if (!d) return 'no device';
    const backend = d.backend.toUpperCase();
    if (d.alignFrames <= 0) return `not reported · ${backend}`;
    return `${((d.alignFrames / d.sampleRate) * 1000).toFixed(1)} ms · ${d.alignFrames} frames · ${backend}`;
  };
  // The ASIO row's state word: what the box does (on, off), then what runs: the driver while the device
  // runs on ASIO, WASAPI while a device runs on it, else the rail's word for no device. A driver that
  // started, or failed, runs nothing until a device opens.
  const asioWord = () => {
    const on = asioEnabled();
    const running = engineDevice();
    const state = on ? 'on' : 'off';
    if (running?.backend === 'Asio') return `${state} · ${running.outputName}`;
    if (on && asioStatus().status === 'probing') return 'on · starting driver…';
    return `${state} · ${running ? 'WASAPI runs' : deviceState().word}`;
  };
  const engineReadout = () => {
    const d = engineDevice();
    if (!d) return engineOpenFailure() ? `no device open: ${engineOpenFailure()}` : 'no device open';
    const input = d.inputOpen ? d.inputName : 'no input';
    return `${d.backend.toUpperCase()} · ${input} → ${d.outputName} · ${d.block} frames · ${d.alignFrames} frames round trip`;
  };

  const defaultEndpoint = (side: 'input' | 'output') => {
    if (usingAsio()) return asioDeviceInfo()?.name ?? 'Default ASIO driver';
    const running = engineDevice();
    if (!jackHost || !running || (side === 'input' ? selectedDevice() : selectedOutput())) return 'System default';
    const name = side === 'output' ? running.outputName : running.inputOpen ? running.inputName : 'no input';
    return `System default (${name})`;
  };

  const syncPicks = () => {
    const s = readAudioDeviceSettings();
    setSelectedDevice(s.inputDeviceId);
    setSelectedOutput(s.outputDeviceId);
    setSelectedDriver(s.asioDriver);
  };

  // A switch can finish after the original panel closed and a new one mounted.
  createEffect(on(lastDeviceEdit, syncPicks, { defer: true }));

  // Under ASIO: only the sizes the driver takes, showing the one it runs at (`asioBufferChoice`);
  // JACK keeps the request (including server default) separate from the running graph quantum.
  const bufferChoice = createMemo(() => {
    const saved = bufferFrames();
    if (jackHost) return { options: [...BUFFER_FRAMES_OPTIONS], shown: saved, fixed: false };
    const frames = saved ?? DEFAULT_BUFFER_FRAMES;
    if (!usingAsio()) return { options: [...BUFFER_FRAMES_OPTIONS], shown: frames, fixed: false };
    const info = asioDeviceInfo();
    const range = info?.bufferMin != null && info.bufferMax != null ? { min: info.bufferMin, max: info.bufferMax } : null;
    const running = engineDevice();
    return asioBufferChoice(frames, range, running?.backend === 'Asio' ? running.block : null);
  });

  const shownBuffer = () => String(bufferChoice().shown ?? '');
  const bufferReadout = () => {
    const running = engineDevice();
    if (!running) return 'no device';
    if (jackHost) return `${running.block} frames · ${bufferMs(running.block, running.sampleRate)}`;
    return bufferMs(bufferChoice().shown ?? running.block);
  };

  // What runs, or with no device running the saved preference: under ASIO the rates the driver runs,
  // under WASAPI the endpoint's own alone (`rateChoice`). A fallback the owner made on its own (ASIO
  // lost, WASAPI runs) shows WASAPI's; the saved pick stays for the next ASIO open.
  const rateOnAsio = () => {
    const running = engineDevice();
    return running ? running.backend === 'Asio' : usingAsio();
  };
  const rates = createMemo(() =>
    rateChoice(sampleRatePick(), rateOnAsio() ? (asioDeviceInfo()?.sampleRates ?? []) : [], engineDevice()?.sampleRate ?? null),
  );
  const rateValue = (rate: SampleRate | null) => (rate === null ? '' : String(rate));
  // "Device (48 kHz)" while the device's own rate runs; "Device" while none runs or a pick does.
  const deviceRateLabel = () => {
    const running = engineDevice();
    return running && rates().shown === null ? `Device (${kHz(running.sampleRate)})` : 'Device';
  };

  // The driver picker: the installed drivers, plus a saved pick that is no longer installed (the probe
  // took the automatic choice instead).
  const driverOptions = () => {
    const names = asioDrivers();
    const saved = selectedDriver();
    return saved && !names.includes(saved) ? [...names, saved] : names;
  };

  // The Share device's name when ASIO runs and it looks like the ASIO interface; null otherwise.
  const shareOnAsioInterface = createMemo(() => {
    if (!usingAsio()) return null;
    const name = outputDevices().find((d) => d.id === engineShare())?.name;
    return name && sharesInterface(asioDeviceInfo()?.name ?? '', name) ? name : null;
  });

  // The host's list of plugins it cannot host comes from the last scan: read the folders again each
  // time a scan ends (an add or remove is followed by one; so is the command bar's rescan).
  createEffect(
    on(scanning, (now, was) => {
      if (was && !now) void refreshPluginFolders();
    }),
  );

  onMount(async () => {
    void refreshPluginFolders();
    // Refresh the device lists + prune any persisted id no longer present (shared with the startup
    // prune), then re-sync the local signals from the pruned persisted settings — catches a device
    // unplugged since this popover last opened. No-op in the web build.
    await refreshAndPruneDevices();
    syncPicks();
    if (asioOffered()) await refreshAsioDrivers();
  });

  return (
    <div class="audio-settings" role="group" aria-label="Audio Settings">
      {/* The rail: one tab a page, each with its state lamp and word, so the four answers read before a
          click. The tabs pattern as Help's: Tab reaches the selected tab only, then the page's controls;
          the arrows (wrapping), Home and End pick and focus a page. */}
      <div class="audio-settings__rail">
        <div class="audio-settings__title">Audio Settings</div>
        <div class="audio-settings__tabs" role="tablist" aria-label="Audio Settings pages" aria-orientation="vertical">
          <For each={PAGES}>
            {(p) => {
              const s = () => railState[p.id]();
              return (
                <button
                  type="button"
                  role="tab"
                  ref={(el) => (tabEls[p.id] = el)}
                  id={`lf-settings-tab-${p.id}`}
                  class="audio-settings__tab"
                  aria-selected={props.page === p.id}
                  aria-controls={`lf-settings-${p.id}`}
                  aria-label={p.label}
                  aria-describedby={`lf-settings-state-${p.id}`}
                  tabindex={props.page === p.id ? 0 : -1}
                  onClick={() => props.onPage(p.id)}
                  onKeyDown={onTabKey}
                >
                  <i class="audio-settings__lamp" classList={{ 'is-lit': s().lamp === 'lit', 'is-warn': s().lamp === 'warn' }} aria-hidden="true" />
                  <span class="audio-settings__tab-name">{p.label}</span>
                  <span class="audio-settings__tab-state" id={`lf-settings-state-${p.id}`}>
                    {s().word}
                  </span>
                </button>
              );
            }}
          </For>
        </div>
      </div>

      {/* DEVICE: the first move of every jam. The driver side (ASIO, its driver, buffer, rate) and the
          round trip those picks give, then the Windows devices and Share. */}
      <Page id="device" shown={props.page}>
        <Show when={takeHoldsDevice()}>
          <div class="audio-settings__hint audio-settings__hint--flush" role="status">
            A take is recording: stop it to change the device or its settings.
          </div>
        </Show>
        {/* The ASIO row shows the toggle whenever the binary can do ASIO; the driver itself is contacted
            only by the startup probe (saved preference on) or by turning the toggle on / Retry. The
            status line under it says why ASIO is not in use (`AsioStartupStatus` in host.ts). */}
        <Show when={!jackHost}>
          <div
            class="audio-settings__row audio-settings__row--toggle"
            classList={{ 'audio-settings__row--disabled': !asioOffered() }}
          >
            <span class="audio-settings__label">ASIO®</span>
            <Show
              when={asioOffered()}
              fallback={
                <span class="audio-settings__soon">
                  {asioStatus().status === 'disabled-by-flag' ? 'off for this launch (--disable-asio)' : 'unavailable'}
                </span>
              }
            >
              <label class="audio-settings__toggle">
                <input
                  type="checkbox"
                  checked={asioEnabled()}
                  disabled={asioStatus().status === 'probing' || takeHoldsDevice()}
                  onChange={(e) => {
                    const checkbox = e.currentTarget;
                    void setAsioEnabled(checkbox.checked).then(() => {
                      checkbox.checked = asioEnabled();
                      reopenEngine(syncPicks);
                    });
                  }}
                  aria-label="Use ASIO low-latency audio"
                />
                <span class="audio-settings__toggle-text">{asioWord()}</span>
              </label>
            </Show>
          </div>
        </Show>
        {/* The ASIO driver: picking one switches live — the device closes, the driver
            starts, the device reopens (`switchEngineAsioDriver`). Automatic names the driver it took. */}
        <Show when={asioOffered() && asioEnabled()}>
          <div class="audio-settings__row" title="The ASIO driver the engine opens. Automatic takes the first one that starts.">
            <span class="audio-settings__label">driver</span>
            <select
              class="audio-settings__select"
              value={selectedDriver()}
              disabled={asioStatus().status === 'probing' || asioStatus().status === 'timed-out' || takeHoldsDevice()}
              onChange={(e) => {
                const v = e.currentTarget.value;
                setSelectedDriver(v);
                void switchEngineAsioDriver(v).then(syncPicks);
              }}
              aria-label="ASIO driver"
            >
              <option value="" selected={selectedDriver() === ''}>
                {selectedDriver() === '' && asioDeviceInfo() ? `Automatic (${asioDeviceInfo()?.name})` : 'Automatic'}
              </option>
              <For each={driverOptions()}>
                {(name) => (
                  <option value={name} selected={name === selectedDriver()}>
                    {asioDrivers().length === 0 || asioDrivers().includes(name) ? name : `${name} (not installed)`}
                  </option>
                )}
              </For>
            </select>
          </div>
        </Show>
        <Show when={asioOffered() && asioEnabled() && !asioAvailable() && asioStatus().status !== 'probing'}>
          <div class="audio-settings__hint audio-settings__hint--asio" role="status">
            <span>
              {asioStatus().status === 'blocked'
                ? 'The previous ASIO start did not complete, so it was skipped this time.'
                : asioStatus().status === 'timed-out'
                  ? asioStatus().detail
                  : asioStatus().status === 'failed'
                    ? `ASIO could not start: ${asioStatus().detail}.`
                    : 'ASIO has not been started yet.'}
            </span>
            <Show when={asioRetryable()}>
              <button
                type="button"
                class="audio-settings__btn"
                disabled={takeHoldsDevice()}
                onClick={() =>
                  void probeAsio(true).then((report) => {
                    // The device runs on WASAPI meanwhile: a driver that starts takes over at once.
                    if (report.status === 'ready') reopenEngine(syncPicks);
                  })
                }
                aria-label="Retry starting the ASIO driver"
              >
                RETRY ASIO
              </button>
            </Show>
          </div>
        </Show>

        <div class="audio-settings__row">
          <span class="audio-settings__label">buffer</span>
          <select
            class="audio-settings__select"
            classList={{ 'audio-settings__select--fixed': bufferChoice().options.length === 1 }}
            disabled={bufferChoice().options.length === 1 || takeHoldsDevice()}
            value={shownBuffer()}
            onChange={(e) => {
              const select = e.currentTarget;
              const v = jackHost && select.value === '' ? null : Number(select.value);
              // A size outside the list is the driver's own, shown because it runs: nothing to save.
              if (v !== null && !(BUFFER_FRAMES_OPTIONS as readonly number[]).includes(v)) {
                select.value = shownBuffer();
                return;
              }
              if (jackHost) {
                select.value = shownBuffer();
                reopenEngine(syncPicks, { bufferFrames: v as BufferFrames | null });
                return;
              }
              void setBufferSize(v as BufferFrames).then(() => {
                select.value = shownBuffer();
                reopenEngine(syncPicks);
              });
            }}
            aria-label="Buffer size in frames"
          >
            <Show when={jackHost}><option value="" selected={bufferChoice().shown === null}>Server default</option></Show>
            <For each={bufferChoice().options}>
              {(f) => <option value={String(f)} selected={f === bufferChoice().shown}>{f} frames</option>}
            </For>
          </select>
          <span class="audio-settings__readout">{bufferReadout()}</span>
        </div>
        <div class="audio-settings__hint audio-settings__hint--info" role="note">
          {jackHost
            ? 'A frame count requests that buffer size for the shared JACK graph. Server default follows the graph.'
            : bufferChoice().fixed
              ? "Set by the driver: change it in the driver's control panel."
              : 'Frames per device callback: smaller is lower latency, larger is safer.'}
        </div>

        <div class="audio-settings__row">
          <span class="audio-settings__label">sample rate</span>
          <select
            class="audio-settings__select"
            classList={{ 'audio-settings__select--fixed': rates().options.length === 1 }}
            disabled={rates().options.length === 1 || takeHoldsDevice()}
            value={rateValue(rates().shown)}
            onChange={(e) => {
              const select = e.currentTarget;
              const rate = select.value === '' ? null : (Number(select.value) as SampleRate);
              void setSampleRatePick(rate).then(() => {
                select.value = rateValue(rates().shown);
                reopenEngine(syncPicks);
              });
            }}
            aria-label="Sample rate"
          >
            <For each={rates().options}>
              {(rate) => (
                <option value={rateValue(rate)} selected={rate === rates().shown}>
                  {rate === null ? deviceRateLabel() : kHz(rate)}
                </option>
              )}
            </For>
          </select>
        </div>
        <div class="audio-settings__hint audio-settings__hint--info" role="note">
          {!rates().fixed
            ? "The engine's rate. Loops recorded at one rate wait in recovery at another."
            : rateOnAsio()
              ? "Set by the driver: change it in the driver's control panel."
              : jackHost
                ? "Set by the JACK server."
                : "Set by Windows: change it in the device's Sound settings, or use ASIO to pick one here."}
        </div>

        {/* The result of the picks above, read as the rest of the panel reads: a label and a mono value. */}
        <div class="audio-settings__row audio-settings__row--readout" title="The round trip the driver reports for the device that runs: input plus output latency">
          <span class="audio-settings__label">round trip</span>
          <span class="audio-settings__readout audio-settings__readout--value" classList={{ 'is-none': !roundTripReported() }}>
            {roundTrip()}
          </span>
        </div>

        <div class="audio-settings__sub">{jackHost ? 'JACK devices' : 'Windows devices'}</div>
        <div class="audio-settings__row">
          <span class="audio-settings__label">input</span>
          <select
            class="audio-settings__select"
            value={usingAsio() ? '' : selectedDevice()}
            disabled={usingAsio() || takeHoldsDevice()}
            onChange={(e) => {
              const v = e.currentTarget.value;
              if (jackHost) {
                e.currentTarget.value = selectedDevice();
                reopenEngine(syncPicks, { inputDeviceId: v, inputChannel: '', slotInputChannels: defaultSlotInputChannels() });
                return;
              }
              setSelectedDevice(v);
              writeAudioDeviceSettings({ inputDeviceId: v, inputChannel: '' });
              // The slots' picks to the install's default too (a declined switch puts them back).
              saveSlotInputChannels(defaultSlotInputChannels());
              reopenEngine(syncPicks);
            }}
            aria-label="Audio input device"
          >
            <option value="">{defaultEndpoint('input')}</option>
            <Show when={jackHost && selectedDevice() && !inputDevices().some((d) => d.id === selectedDevice())}>
              <option value={selectedDevice()} selected>{selectedDevice()} (unavailable)</option>
            </Show>
            <For each={inputDevices()}>
              {(d) => <option value={d.id} selected={!usingAsio() && d.id === selectedDevice()}>{d.name}</option>}
            </For>
          </select>
        </div>

        <div class="audio-settings__row">
          <span class="audio-settings__label">output</span>
          <select
            class="audio-settings__select"
            value={usingAsio() ? '' : selectedOutput()}
            disabled={usingAsio() || takeHoldsDevice()}
            onChange={(e) => {
              const v = e.currentTarget.value;
              if (jackHost) {
                e.currentTarget.value = selectedOutput();
                reopenEngine(syncPicks, { outputDeviceId: v });
                return;
              }
              setSelectedOutput(v);
              writeAudioDeviceSettings({ outputDeviceId: v });
              reopenEngine(syncPicks);
            }}
            aria-label="Output device"
          >
            <option value="">{defaultEndpoint('output')}</option>
            <Show when={jackHost && selectedOutput() && !outputDevices().some((d) => d.id === selectedOutput())}>
              <option value={selectedOutput()} selected>{selectedOutput()} (unavailable)</option>
            </Show>
            <For each={outputDevices()}>
              {(d) => <option value={d.id} selected={!usingAsio() && d.id === selectedOutput()}>{d.name}</option>}
            </For>
          </select>
        </div>

        <Show when={jackHost && !engineDevice() && engineOpenFailure()}>
          <div class="audio-settings__hint" role="status">
            {engineOpenFailure()}
            <button
              type="button"
              class="audio-settings__btn"
              onClick={async () => {
                await refreshAndPruneDevices();
                reopenEngine(syncPicks);
              }}
            >
              Retry audio
            </button>
          </div>
        </Show>
        <Show when={usingAsio()}>
          <div class="audio-settings__hint audio-settings__hint--info" role="note">ASIO drives both input and output. Turn ASIO off to pick Windows devices.</div>
        </Show>
        {/* Share output: the master without the click (the engine's Share mix) mirrored to a Windows
            device for OBS, a browser or a call, while the engine runs on ASIO. A device that goes away
            turns it off with a toast. */}
        <Show when={!jackHost}>
          <div class="audio-settings__row" title="Mirror the master, without the click, to another Windows device while ASIO runs">
            <span class="audio-settings__label">share</span>
            <select
              class="audio-settings__select"
              value={engineShare()}
              onChange={(e) => {
                const select = e.currentTarget;
                void setEngineShare(select.value).then(() => {
                  select.value = engineShare();
                });
              }}
              aria-label="Share output device"
            >
              <option value="">Off</option>
              <For each={outputDevices()}>
                {(d) => <option value={d.id} selected={d.id === engineShare()}>{d.name}</option>}
              </For>
            </select>
          </div>
          <div class="audio-settings__hint audio-settings__hint--info" role="note">
            Mirrors the master, without the click, to that device while ASIO runs: capture that device in OBS
            or the call. Pick one you don't listen on, such as a virtual cable: on the interface in your ears,
            you hear everything twice. On WASAPI, capture BleepLoop's own output instead: it carries the click.
          </div>
        </Show>
        {/* F22's other half: the Share pick looks like the interface ASIO plays on (`sharesInterface`, a
            brand/model-word match: it cannot see the hardware). A caution in the amber note, never a
            block: the pick stays. */}
        <Show when={shareOnAsioInterface()}>
          {(name) => (
            <div class="audio-settings__hint" role="note">
              {name()} looks like the interface ASIO plays on: if you listen there, you will hear the master
              twice. Pick a virtual cable or a device you don't listen on.
            </div>
          )}
        </Show>

      </Page>

      {/* MIDI PEDALS: the second move. */}
      <Page id="midi" shown={props.page}>
        {/* The MIDI inputs as native MIDI sees them, where the pedal is learned: LEARN listens on the open
            ones only. */}
        <div class="audio-settings__row">
          <span class="audio-settings__label">inputs</span>
          <span class="audio-settings__value">{portsSummary()}</span>
        </div>
        {/* MIDI learn: pick an action (a track action also its track), LEARN, and the next CC or note-on from
            any port runs it from then on (a second click or Esc cancels; with no open port LEARN says why
            it waits). A learned message never reaches the play path. Learn, the bindings, their store and
            the momentary/latching read are native MIDI's (`state/midi.ts` asks it); each line can switch the
            kind, a momentary REC/DUB pedal can HOLD, one from the previous version says so, and a line that
            does not run says why; one no port can be found for alone is assigned to a port picked here. */}
        <div class="audio-settings__row" title="A MIDI footswitch or key runs this action">
          <span class="audio-settings__label">midi learn</span>
          <select
            class="audio-settings__select"
            value={learnPick()}
            disabled={learning() !== null}
            onChange={(e) => setLearnPick(e.currentTarget.value as ActionId)}
            aria-label="Action to learn"
          >
            <optgroup label="Track actions">
              <For each={LANE_ACTION_IDS}>{(id) => <option value={id}>{ACTION_LABELS[id]}</option>}</For>
            </optgroup>
            <optgroup label="Global actions">
              <For each={GLOBAL_ACTION_IDS}>{(id) => <option value={id}>{ACTION_LABELS[id]}</option>}</For>
            </optgroup>
          </select>
          <button
            type="button"
            class="audio-settings__btn"
            classList={{ 'audio-settings__btn--listening': learning() !== null }}
            aria-pressed={learning() !== null}
            disabled={learning() === null && learnBlocked() !== null}
            title={learning() === null ? (learnBlocked() ?? undefined) : undefined}
            onClick={() =>
              learning() === null ? learn(learnPick(), isLaneAction(learnPick()) ? learnTarget() : null) : cancelLearn()
            }
            aria-label="Learn a MIDI control for this action"
          >
            {learning() === null ? 'LEARN' : 'LISTENING'}
          </button>
        </div>
        <Show when={isLaneAction(learnPick())}>
          <div class="audio-settings__row" title="The track this action acts on">
            <span class="audio-settings__label">on track</span>
            <select
              class="audio-settings__select"
              value={learnTarget() === null ? '' : String(learnTarget())}
              disabled={learning() !== null}
              onChange={(e) => setLearnTarget(e.currentTarget.value === '' ? null : Number(e.currentTarget.value))}
              aria-label="Track the action acts on"
            >
              <option value="">Selected track</option>
              <For each={Array.from({ length: looper.trackCount }, (_, i) => i)}>{(i) => <option value={String(i)}>Track {i + 1}</option>}</For>
            </select>
          </div>
        </Show>
        <Show when={learning() !== null}>
          <div class="audio-settings__hint audio-settings__hint--info" role="status">Tap a pedal or key on a MIDI device. Esc cancels.</div>
        </Show>
        <Show when={awaitingRelease()}>
          {(b) => (
            <div class="audio-settings__hint audio-settings__hint--info" role="status">
              Learned {midiSource(b())}. Let go of the pedal, and try it once this line is gone.
            </div>
          )}
        </Show>
        <Show when={bindings().length > 0}>
          <ul class="audio-settings__bindings" aria-label="MIDI bindings">
            <For each={bindings()}>
              {(l, index) => {
                const b = () => l.binding;
                // The port an assignment would move this binding to: none until the player picks one (a pedal
                // is never moved onto another controller by a default).
                const [assignTo, setAssignTo] = createSignal('');
                const picked = () => (ports().some((p) => p.id === assignTo()) ? assignTo() : '');
                return (
                  <li class="audio-settings__binding" classList={{ 'is-idle': notLive(l) !== null }} title={l.displayName}>
                    <span class="audio-settings__binding-name">
                      <span class="audio-settings__binding-action">{bindingAction(b())}</span>
                      <span class="audio-settings__binding-src">{midiSource(b())}</span>
                    </span>
                    <button
                      type="button"
                      class="audio-settings__chip"
                      onClick={() => setMomentary(index(), !b().momentary)}
                      aria-label={`${bindingAction(b())} on ${midiSource(b())}: ${b().momentary ? 'momentary' : 'latching'} pedal, switch to ${b().momentary ? 'latching' : 'momentary'}`}
                      title="How the pedal was read. Switch it if a press runs twice, or every other press runs nothing"
                    >
                      {b().momentary ? 'MOMENTARY' : 'LATCHING'}
                    </button>
                    <Show when={b().action === 'recDub'}>
                      <button
                        type="button"
                        class="audio-settings__chip"
                        classList={{ 'is-on': b().hold }}
                        disabled={!b().momentary}
                        aria-pressed={b().hold}
                        onClick={() => setHold(index(), !b().hold)}
                        aria-label={`Hold to record on ${midiSource(b())}`}
                        title={b().momentary ? 'Hold the pedal to record or overdub, let go to stop' : 'HOLD needs a momentary pedal'}
                      >
                        HOLD
                      </button>
                    </Show>
                    <button
                      type="button"
                      class="audio-settings__binding-clear"
                      onClick={() => forget(index())}
                      aria-label={`Forget ${bindingAction(b())} on ${midiSource(b())}, ${l.displayName}`}
                    >
                      ✕
                    </button>
                    {/* Second line: where it came from, why it does not run, and a port to run it on. */}
                    <Show when={l.origin === 'legacy' || notLive(l) !== null}>
                      <div class="audio-settings__binding-why">
                        <Show when={l.origin === 'legacy'}>
                          <span class="audio-settings__binding-origin">from the previous version</span>
                        </Show>
                        <Show when={notLive(l)}>{(why) => <span class="audio-settings__binding-idle">{why()}</span>}</Show>
                        <Show when={ASSIGNABLE.includes(l.state) && ports().length > 0}>
                          <select
                            class="audio-settings__select audio-settings__select--assign"
                            value={picked()}
                            onChange={(e) => setAssignTo(e.currentTarget.value)}
                            aria-label={`Port for ${bindingAction(b())} on ${midiSource(b())}`}
                          >
                            <option value="" disabled>
                              Pick a port
                            </option>
                            <For each={ports()}>{(p) => <option value={p.id}>{p.name}</option>}</For>
                          </select>
                          <button
                            type="button"
                            class="audio-settings__chip"
                            disabled={picked() === ''}
                            onClick={() => assign(index(), picked())}
                            aria-label={`Assign ${bindingAction(b())} on ${midiSource(b())} to this port`}
                            title={picked() === '' ? 'Pick the port this binding runs on first' : 'Run this binding on the port picked here from now on'}
                          >
                            ASSIGN
                          </button>
                        </Show>
                      </div>
                    </Show>
                  </li>
                );
              }}
            </For>
          </ul>
        </Show>

        <Show when={bindings().length === 0 && learning() === null}>
          <div class="audio-settings__hint audio-settings__hint--info" role="note">No pedals learned yet: pick an action, press LEARN, then tap the pedal once.</div>
        </Show>
      </Page>

      {/* PLUGINS: the second move's other half. */}
      <Page id="plugins" shown={props.page}>
        {/* Plugin folders: what the scan walks. The host's own folders are read-only; the player's are
            added through the native folder dialog (the host opens it) and removed with ✕. Each change is
            followed by a scan (`state/plugin-folders.ts`); a folder that is gone says so and is skipped. Under
            the folders, what the last scan found and did not load, with why: a bundle whose scan failed (the
            picker's rescan retries it) and one this build cannot host (a 32-bit VST2, say). The picker stays clean. */}
        <Show
          when={platform.pluginHost.library}
          fallback={<div class="audio-settings__hint audio-settings__hint--info audio-settings__hint--flush" role="note">No plugin host in this build.</div>}
        >
          <div class="audio-settings__folders" role="group" aria-label="Plugin folders">
            <div class="audio-settings__row" title="The folders the plugin scan walks">
              <span class="audio-settings__label">folders</span>
              {/* The Linux app has no native folder dialog yet: it scans the spec folders and CLAP_PATH / VST3_PATH. */}
              <Show when={!jackHost}>
                <button
                  type="button"
                  class="audio-settings__btn"
                  disabled={scanning() || pluginFoldersBusy()}
                  onClick={() => void addPluginFolder()}
                >
                  Add folder…
                </button>
              </Show>
            </div>
            <ul class="audio-settings__folder-list">
              <For each={pluginFolders().builtin}>
                {(folder) => (
                  <li class="audio-settings__folder audio-settings__folder--builtin" title={folder.path}>
                    <span class="audio-settings__folder-path">{folder.path}</span>
                    <Show when={!folder.exists}>
                      <span class="audio-settings__folder-missing">missing</span>
                    </Show>
                  </li>
                )}
              </For>
              <For each={pluginFolders().user}>
                {(folder) => (
                  <li class="audio-settings__folder" title={folder.path}>
                    <span class="audio-settings__folder-path">{folder.path}</span>
                    <Show when={!folder.exists}>
                      <span class="audio-settings__folder-missing">missing</span>
                    </Show>
                    <button
                      type="button"
                      class="audio-settings__binding-clear"
                      disabled={pluginFoldersBusy()}
                      onClick={() => void removePluginFolder(folder.path)}
                      aria-label={`Remove folder ${folder.path}`}
                    >
                      ✕
                    </button>
                  </li>
                )}
              </For>
            </ul>
            <Show when={!scanning() && availablePlugins().length === 0}>
              <div class="audio-settings__hint audio-settings__hint--info" role="note">
                {jackHost
                  ? 'No plugins found yet: put your CLAP or VST3 plugins in ~/.clap or ~/.vst3, then rescan.'
                  : 'No plugins found yet: press Add folder… and pick the folder your CLAP, VST3 or VST2 plugins are in.'}
              </div>
            </Show>
            <Show when={notLoaded().length > 0}>
              <div class="audio-settings__not-loaded">
                <div class="audio-settings__not-loaded-summary">
                  {notLoaded().length === 1 ? '1 plugin found but not loaded' : `${notLoaded().length} plugins found but not loaded`}
                </div>
                <ul class="audio-settings__not-loaded-list" tabindex={0} aria-label="Plugins found but not loaded">
                  <For each={notLoaded()}>
                    {(plugin) => (
                      <li class="audio-settings__not-loaded-item" title={`${plugin.path}: ${plugin.reason}`}>
                        <span class="audio-settings__not-loaded-file">{plugin.path.split(/[\\/]/).pop()}</span>
                        <span class="audio-settings__not-loaded-kind">{plugin.kind}</span>
                        <span class="audio-settings__not-loaded-reason">{plugin.reason}</span>
                      </li>
                    )}
                  </For>
                </ul>
              </div>
            </Show>
          </div>
        </Show>

      </Page>

      {/* DIAGNOSTICS: last. */}
      <Page id="diagnostics" shown={props.page} readOnly>
        {/* Diagnostics: the read-only host/engine/plugin/midi status. The command-bar system lamp warns
            on the device alone (this page's rail lamp mirrors it); this is the full read-out. The plugin-scan live region stays in the command
            bar (single announcer), so these rows are plain text — no role=status here. */}
        <div class="audio-settings__diag" role="group" aria-label="Diagnostics">
          <div class="audio-settings__diag-row">
            <span>host</span>
            <b>{platform.kind}</b>
          </div>
          <div class="audio-settings__diag-row">
            <span>engine</span>
            <b>{engineReadout()}</b>
          </div>
          <div class="audio-settings__diag-row">
            <span>plugin</span>
            <b>
              {platform.pluginHost.library
                ? scanning()
                  ? 'scanning…'
                  : `${availablePlugins().length} found`
                : 'unavailable'}
            </b>
          </div>
          <div class="audio-settings__diag-row">
            <span>midi</span>
            <b>{portsSummary()}</b>
          </div>
        </div>
      </Page>
    </div>
  );
}
