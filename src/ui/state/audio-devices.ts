import { createSignal } from 'solid-js';
import {
  jackHost,
  platform,
  samePick,
  type AsioDeviceInfo,
  type AsioStatusReport,
  type AudioInputDevice,
  type AudioOutputDevice,
  type DeviceStatus,
  type InputPick,
} from '../../platform';
import {
  defaultSlotInputChannels,
  readAudioDeviceSettings,
  writeAudioDeviceSettings,
  type AudioDeviceSettings,
  type BufferFrames,
  type SampleRate,
} from './audio-settings';
import { notifyError, notifyNote } from '../../notify';
import { settingsAction } from '../../settings-opener';

/**
 * OWNS: the process-wide native audio configuration the Audio Settings panel edits — the enumerated
 * capture/output devices (+ pruning of a persisted id that vanished), the buffer size, the rate pick,
 * and the ASIO tier preference and driver. None of it is per-slot, so nothing here rides the per-slot op
 * chain. The buffer, the rate and the tier are saved choices the engine's device open reads (`engine-store.ts`); the
 * ASIO probe and driver switch are serialized here. Everything is a no-op / empty / persisted-default
 * in the browser build.
 */

/** JACK enumerates devices even though it has no plugin host. */
export const hasDeviceSettings = () => jackHost || platform.pluginHost.available;

// Native capture devices the host enumerates.
const [inputDevices, setInputDevices] = createSignal<AudioInputDevice[]>([]);
// Native OUTPUT devices the host enumerates (the output and Share pickers).
const [outputDevices, setOutputDevices] = createSignal<AudioOutputDevice[]>([]);
let inputsKnown = false;
let outputsKnown = false;

// The buffer size: the chosen block in frames, init from the persisted setting. ONE process-wide value
// (not per-slot); the engine's device open reads it.
const [bufferFrames, setBufferFramesSig] = createSignal<BufferFrames | null>(
  readAudioDeviceSettings().bufferFrames,
);

// The rate pick (null = the device's own), init from the persisted setting; the engine's device open reads it.
const [sampleRatePick, setSampleRatePickSig] = createSignal<SampleRate | null>(readAudioDeviceSettings().sampleRate);

// ASIO low-latency tier: whether the native build offers an ASIO device (drives the Audio Settings
// toggle's enabled state) and whether the tier is preferred (init from persisted). The driver is contacted ONLY through `probeAsio` — at boot
// when the saved preference is on, or from an explicit user action — never by the native startup
// path (`src-tauri/src/asio_startup.rs` owns the probe rules; `asioStatus` mirrors them).
const [asioAvailable, setAsioAvailableSig] = createSignal(false);
const [asioStatus, setAsioStatus] = createSignal<AsioStatusReport>({ status: 'not-compiled', detail: '' });
const [asioDeviceInfo, setAsioDeviceInfo] = createSignal<AsioDeviceInfo | null>(null);
// The installed ASIO drivers' names for the driver picker (read from the registry; no driver loads).
const [asioDrivers, setAsioDrivers] = createSignal<string[]>([]);
const [asioEnabled, setAsioEnabledSig] = createSignal<boolean>(readAudioDeviceSettings().asioEnabled);
export const usingAsio = () => asioAvailable() && asioEnabled();

// Each slot's input pick (null = auto, a channel, or a pair), saved with the device picks. A pick is
// device-bound: an input device change or prune resets both to the install's default
// (`defaultSlotInputChannels`). A device without it, either side of a pair, keeps it: the slot reads
// auto there and shows both (`SlotControls.tsx`), and a device that has it again reads it again.
const [slotInputChannels, setSlotInputChannelsSig] = createSignal(readAudioDeviceSettings().slotInputChannels);

/** Save and show each slot's input pick. */
export function saveSlotInputChannels(picks: readonly [InputPick, InputPick]): void {
  if (samePick(picks[0], slotInputChannels()[0]) && samePick(picks[1], slotInputChannels()[1])) return;
  setSlotInputChannelsSig([picks[0], picks[1]]);
  writeAudioDeviceSettings({ slotInputChannels: [picks[0], picks[1]] });
}

/**
 * The input channels of the device that runs (`running`, the engine's status), else of the saved (or
 * cached ASIO) input device; 0 = unknown (no capture, the default WASAPI device, or a list not read
 * yet). The running backend decides, not the ASIO preference: the device owner may have fallen back to
 * WASAPI on its own.
 */
export function inputChannelCount(running: DeviceStatus | null): number {
  if (running) {
    if (running.backend === 'Asio') return asioDeviceInfo()?.inputChannels ?? 0;
    if (!running.inputOpen) return 0;
    return inputDevices().find((d) => d.name === running.inputName)?.channels ?? 0;
  }
  if (usingAsio()) return asioDeviceInfo()?.inputChannels ?? 0;
  const id = readAudioDeviceSettings().inputDeviceId;
  return id ? (inputDevices().find((d) => d.id === id)?.channels ?? 0) : 0;
}

let configurationTail: Promise<void> = Promise.resolve();
function configure(op: () => Promise<void>): Promise<void> {
  const run = configurationTail.then(op);
  configurationTail = run.catch(() => {});
  return run;
}

/**
 * Refresh the list of native capture devices (no-op / empty in the browser build). Cheap native
 * enumeration; the plugin-input device picker calls this when it mounts so a freshly-plugged
 * interface shows up without a full app restart.
 */
export async function refreshInputDevices(): Promise<boolean> {
  if (!hasDeviceSettings()) return false;
  try {
    setInputDevices(await platform.pluginHost.listInputDevices());
    inputsKnown = true;
    return true;
  } catch (e) {
    inputsKnown = false;
    console.error('[instrument] list input devices failed', e);
    notifyError('Could not list the audio inputs. Reopen Audio Settings to try again.', e);
    return false;
  }
}

/**
 * Refresh the list of native OUTPUT devices (no-op / empty in the browser build). Cheap native
 * enumeration.
 */
export async function refreshOutputDevices(): Promise<boolean> {
  if (!hasDeviceSettings()) return false;
  try {
    setOutputDevices(await platform.pluginHost.listOutputDevices());
    outputsKnown = true;
    return true;
  } catch (e) {
    outputsKnown = false;
    console.error('[instrument] list output devices failed', e);
    notifyError('Could not list the audio outputs. Reopen Audio Settings to try again.', e);
    return false;
  }
}

/**
 * Refresh BOTH native device lists and prune any persisted device id no longer present (an interface
 * unplugged since it was last picked), resetting it to '' so a later arm falls back to the default
 * device instead of failing on a stale id, and both slots' channel picks with a pruned input device.
 * A slot's pick the device lacks is not pruned: it stays what the player asked for, the device reads
 * auto for it, and the slot shows both (`SlotControls.tsx`); a device that has it again reads it again.
 * Called once at startup — so pruning happens before the user can arm — and again whenever the Audio
 * Settings popover opens (to catch a mid-session unplug). No-op in the web build.
 */
export async function refreshAndPruneDevices(): Promise<void> {
  if (!hasDeviceSettings()) return;
  const inputRefreshSucceeded = await refreshInputDevices();
  const outputRefreshSucceeded = await refreshOutputDevices();
  if (jackHost) return; // A vanished endpoint is waited for (`openEngineDevice`), and stays picked.
  const s = readAudioDeviceSettings();
  if (
    inputRefreshSucceeded &&
    s.inputDeviceId &&
    !inputDevices().some((d) => d.id === s.inputDeviceId)
  ) {
    // This endpoint belongs to WASAPI. Its disappearance cannot invalidate the cached ASIO channel.
    writeAudioDeviceSettings({ inputDeviceId: '', ...(usingAsio() ? {} : { inputChannel: '' }) });
    if (!usingAsio()) saveSlotInputChannels(defaultSlotInputChannels());
  }
  if (
    outputRefreshSucceeded &&
    s.outputDeviceId &&
    !outputDevices().some((d) => d.id === s.outputDeviceId)
  ) {
    writeAudioDeviceSettings({ outputDeviceId: '' });
  }
}

/** A settings gesture changes only these fields. JACK opens against the last accepted picks before
 * saving it; while the device is gone, an edit that picks no endpoint is saved for the next open. */
export type DeviceEdit = Partial<Pick<AudioDeviceSettings, 'bufferFrames' | 'inputDeviceId' | 'outputDeviceId' | 'inputChannel' | 'slotInputChannels'>>;

/** Resolve vanished JACK endpoints inside the open queue, against the latest accepted picks. */
export function jackEndpointFallback(): DeviceEdit | undefined {
  const s = readAudioDeviceSettings();
  const missingInput = inputsKnown && s.inputDeviceId && !inputDevices().some((d) => d.id === s.inputDeviceId);
  const missingOutput = outputsKnown && s.outputDeviceId && !outputDevices().some((d) => d.id === s.outputDeviceId);
  if (!missingInput && !missingOutput) return undefined;
  return {
    ...(missingInput ? { inputDeviceId: '', inputChannel: '', slotInputChannels: defaultSlotInputChannels() } : {}),
    ...(missingOutput ? { outputDeviceId: '' } : {}),
  };
}

/** The JACK endpoints a device ran on, by id (a System default as the device it took). `input` null: it ran
 * without one. */
export interface JackRoute {
  input: string | null;
  output: string;
}

/** The sides of a `JackRoute` an open keeps, null where it does not. */
export type KeptRoute = { [side in keyof JackRoute]: string | null };

/**
 * Which sides of `route` JACK does not list now; a list that cannot be read has none. Asked every second
 * while a lost device is waited for, so a failed read neither toasts nor logs (a stopped server fails each
 * one), and the shown lists change only when their content did: an open select keeps its options.
 */
export async function missingJackSides(route: KeptRoute): Promise<{ input: boolean; output: boolean }> {
  const inputs = await platform.pluginHost.listInputDevices().catch(() => null);
  const outputs = await platform.pluginHost.listOutputDevices().catch(() => null);
  // An unread list proves no pick gone (`jackEndpointFallback`).
  inputsKnown = inputs !== null;
  outputsKnown = outputs !== null;
  if (inputs && JSON.stringify(inputs) !== JSON.stringify(inputDevices())) setInputDevices(inputs);
  if (outputs && JSON.stringify(outputs) !== JSON.stringify(outputDevices())) setOutputDevices(outputs);
  return {
    input: route.input !== null && !inputs?.some((d) => d.id === route.input),
    output: route.output !== null && !outputs?.some((d) => d.id === route.output),
  };
}

const [lastDeviceEdit, setLastDeviceEdit] = createSignal<DeviceEdit>();
export { lastDeviceEdit };

/** Publish one successful change to storage and every mounted device control. */
export function commitDeviceEdit(edit: DeviceEdit): void {
  writeAudioDeviceSettings(edit);
  if (edit.slotInputChannels !== undefined) setSlotInputChannelsSig(edit.slotInputChannels);
  if (edit.bufferFrames !== undefined) setBufferFramesSig(edit.bufferFrames);
  setLastDeviceEdit(edit);
}

/** Save and show the buffer size; the engine's next device open takes it (Audio Settings reopens). */
export async function setBufferSize(frames: BufferFrames | null): Promise<void> {
  setBufferFramesSig(frames);
  writeAudioDeviceSettings({ bufferFrames: frames });
}

/** Save and show the rate pick (null = the device's own); the engine's next device open takes it (Audio
 * Settings reopens). */
export async function setSampleRatePick(rate: SampleRate | null): Promise<void> {
  setSampleRatePickSig(rate);
  writeAudioDeviceSettings({ sampleRate: rate });
}

// ---------------------------------------------------------------------------
// ASIO low-latency tier — runtime host preference
// ---------------------------------------------------------------------------

/** Publish a probe/status report: availability + device metadata follow `ready` together. */
async function applyAsioReport(report: AsioStatusReport): Promise<void> {
  setAsioStatus(report);
  const ready = report.status === 'ready';
  setAsioAvailableSig(ready);
  setAsioDeviceInfo(ready ? await platform.pluginHost.asioDeviceInfo() : null);
}

/**
 * Ask the native host for the ASIO driver probe (see `asioProbe` in `host.ts`). `explicit` marks a
 * user action (toggle / Retry), which may proceed past a blocked or failed earlier attempt; boot passes
 * false. Serialized with the other host writes so it can never interleave with a driver flip.
 */
export async function probeAsio(explicit: boolean): Promise<AsioStatusReport> {
  let report = asioStatus();
  let pick = '';
  try {
    await configure(async () => {
      setAsioStatus({ status: 'probing', detail: '' });
      // Read in the queue: a driver switch queued ahead of this probe may change it.
      pick = readAudioDeviceSettings().asioDriver;
      report = await platform.pluginHost.asioProbe(explicit, pick);
      await applyAsioReport(report);
    });
  } catch (e) {
    console.error('[instrument] ASIO probe failed', e);
    notifyError('Could not start the ASIO driver. Press RETRY ASIO.', e, settingsAction('device'));
    report = { status: 'failed', detail: e instanceof Error ? e.message : String(e) };
    setAsioStatus(report);
  }
  if (report.status === 'ready') await noteMissingDriver(pick);
  return report;
}

/**
 * A saved driver the registry no longer lists (uninstalled since it was picked): the host took the
 * automatic choice (`src-tauri/src/audio_output.rs`), which may be another interface's driver, so say
 * which one runs. The pick stays saved; picking a driver in Audio Settings replaces it.
 */
async function noteMissingDriver(pick: string): Promise<void> {
  if (!pick || !(await refreshAsioDrivers()) || asioDrivers().includes(pick)) return;
  const running = asioDeviceInfo()?.name;
  notifyNote(
    `ASIO driver ${pick} is not installed`,
    `${running ? `Playing through ${running} instead. ` : ''}Pick a driver.`,
    settingsAction('device'),
  );
}

/**
 * Replace the ASIO driver with `driver` ('' = automatic) without a restart: the host drops the cached
 * driver and probes this one. The pick is saved once the host took it. Nothing may hold the driver: in
 * the engine the host's device owner closes its ASIO run first and reopens it after
 * (`switchEngineAsioDriver` in `src/ui/state/engine-store.ts` runs the whole switch). Rejects when the
 * host refuses, with the status as it was.
 */
export async function switchAsioDriver(driver: string): Promise<AsioStatusReport> {
  let report = asioStatus();
  await configure(async () => {
    const before = asioStatus();
    setAsioStatus({ status: 'probing', detail: '' });
    try {
      report = await platform.pluginHost.asioSwitch(driver);
    } catch (e) {
      setAsioStatus(before);
      throw e;
    }
    writeAudioDeviceSettings({ asioDriver: driver });
    await applyAsioReport(report);
  });
  return report;
}

/** Refresh the installed ASIO drivers' names (the driver picker, when Audio Settings opens); false when
 * the list could not be read. */
export async function refreshAsioDrivers(): Promise<boolean> {
  try {
    setAsioDrivers(await platform.pluginHost.asioDrivers());
    return true;
  } catch (e) {
    console.error('[instrument] list ASIO drivers failed', e);
    notifyError('Could not list the ASIO drivers. Reopen Audio Settings to try again.', e);
    return false;
  }
}

/** Whether the ASIO row should offer a control at all (the binary can do ASIO and it was not disabled at launch). */
export const asioOffered = () =>
  asioStatus().status !== 'not-compiled' && asioStatus().status !== 'disabled-by-flag';

/** Whether an explicit user retry can do anything (see `AsioStartupStatus`). */
export const asioRetryable = () => {
  const s = asioStatus().status;
  return s === 'unprobed' || s === 'failed' || s === 'blocked';
};

/**
 * Save the ASIO-tier preference; the engine's next device open takes it. Turning it ON when the driver
 * has not been probed yet (or the last attempt failed / was blocked) is the explicit user action that
 * runs the probe; turning it OFF never touches the driver.
 */
export async function setAsioEnabled(enabled: boolean): Promise<void> {
  setAsioEnabledSig(enabled);
  writeAudioDeviceSettings({ asioEnabled: enabled });
  if (enabled && asioRetryable()) await probeAsio(true);
}

/**
 * Read the saved buffer and driver settings and the ASIO status before the engine's first device open.
 * The ASIO driver is probed here — after the window is up — and only when the saved preference is on; a
 * saved "off" never contacts the driver. The probe is awaited (bounded by the native deadline) so
 * `asioAvailable()` is fixed before the device opens.
 */
export async function initAudioDeviceSettings(): Promise<void> {
  if (!platform.pluginHost.available) return;
  const saved = readAudioDeviceSettings();
  setBufferFramesSig(saved.bufferFrames);
  setSampleRatePickSig(saved.sampleRate);
  setAsioEnabledSig(saved.asioEnabled);
  try {
    const status = await platform.pluginHost.asioStatus();
    await applyAsioReport(status);
    const saved = readAudioDeviceSettings();
    if (saved.asioEnabled && status.status === 'unprobed') await probeAsio(false);
  } catch (e) {
    console.error('[instrument] ASIO status query failed', e);
    notifyError('Could not check whether ASIO is available. Restart BleepLoop to check again.', e);
  }
}

/** Read-only reactive accessors: native capture + output devices, each slot's capture channel pick. */
export { inputDevices, outputDevices, slotInputChannels };

/** Read-only reactive accessors: the buffer size (frames) and the rate pick, for the settings selects. */
export { bufferFrames, sampleRatePick };

/** Read-only reactive accessors: ASIO tier availability, startup status + preference (the settings toggle),
 * the cached driver and the installed ones (the driver picker). */
export { asioAvailable, asioEnabled, asioDeviceInfo, asioDrivers, asioStatus };
