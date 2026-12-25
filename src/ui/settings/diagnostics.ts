import { asioStatus, slotInputChannels } from '../state/audio-devices';
import { slotChain } from '../state/chain';
import { plateName } from '../units/ChainLine';
import { jackHost, platform, type ReadPick } from '../../platform';
import { notifyError, notifyInfo } from '../../notify';
import { engineDevice } from '../state/engine-store';

/**
 * OWNS: what a tester's report carries — the build line Help's "About this build" shows, the plain-text
 * block its Copy diagnostics button puts on the clipboard, and Open log folder. The block names the
 * build, the audio path and device, each slot's chain, the WebView and the release log's folder: no
 * file contents, nothing personal beyond what a device name carries (the log path reads
 * `%LOCALAPPDATA%`, never the user's profile). Read at click time, so it shows the device that runs now.
 */

/** "BleepLoop 0.1.0 · 1a2b3c4": package.json's version and the commit the bundle was built from. */
export const BUILD_LABEL = `BleepLoop ${__APP_VERSION__} · ${__APP_COMMIT__}`;

let logFolderPath: Promise<string | null> | undefined;

/** The release log's folder, asked once (it never moves while the app runs); null in the browser build
 * or when the host could not say. */
export function logFolder(): Promise<string | null> {
  logFolderPath ??= platform.logs.available
    ? platform.logs.path().catch((err: unknown) => {
        console.error('[help] log folder path failed', err);
        return null;
      })
    : Promise.resolve(null);
  return logFolderPath;
}

/** A slot's units in the chain's order: a plugin with its format, one that is off or not seated marked. */
function slotLine(slot: 0 | 1): string {
  const units = slotChain(slot).units.map((u) => {
    const marks = [u.kind === 'plugin' && u.plugin.format.toUpperCase(), u.bypass && 'off', u.state !== 'seated' && u.state].filter(Boolean);
    return plateName(u) + (marks.length > 0 ? ` (${marks.join(', ')})` : '');
  });
  return `Slot ${slot === 0 ? 'A' : 'B'}: ${units.join(' > ') || 'empty (input only)'}`;
}

/** Each slot's input pick, and the input it reads while a device runs where that is not the pick ("auto (2)", "4 (2)"). */
function slotChannelsLine(inUse: readonly ReadPick[] | undefined): string {
  // 1-based, a pair as "1+2".
  const name = (p: ReadPick): string => (Array.isArray(p) ? `${p[0] + 1}+${p[1] + 1}` : String(p + 1));
  const one = (slot: 0 | 1): string => {
    const pick = slotInputChannels()[slot];
    const reads = inUse && (pick === null || name(pick) !== name(inUse[slot])) ? ` (${name(inUse[slot])})` : '';
    return `${slot === 0 ? 'A' : 'B'} ${pick === null ? 'auto' : name(pick)}${reads}`;
  };
  return `Input channels: ${one(0)}, ${one(1)}`;
}

/** The engine's device that runs, else what the build has. */
function audioLines(): string[] {
  if (!platform.engine.available) return ['Audio: no engine (browser build)'];
  const d = engineDevice();
  if (!d) return ['Audio: native engine', 'Device: none open', slotChannelsLine(undefined)];
  return [
    'Audio: native engine',
    `Backend: ${d.backend.toUpperCase()}`,
    `Device: ${d.inputOpen ? d.inputName : 'no input'} → ${d.outputName}`,
    `Sample rate: ${d.sampleRate} Hz`,
    `Buffer: ${d.block} frames`,
    slotChannelsLine(d.inputChannels),
  ];
}

/** The block Copy diagnostics puts on the clipboard. `logDir` null leaves the log line out. */
function diagnosticsText(logDir: string | null): string {
  const asio = asioStatus();
  const lines = [
    `${BUILD_LABEL} (${import.meta.env.DEV ? 'dev' : 'release'} build)`,
    `App: ${jackHost ? 'Linux app' : platform.kind === 'tauri' ? 'Windows app' : 'browser build'}`,
    ...audioLines(),
    ...(asio.status === 'not-compiled' ? [] : [`ASIO status: ${asio.status}${asio.detail ? ` (${asio.detail})` : ''}`]),
    slotLine(0),
    slotLine(1),
    `OS/WebView: ${navigator.userAgent}`,
  ];
  if (logDir) lines.push(`Log folder: ${logDir}`);
  return lines.join('\n');
}

/** Copy diagnostics: the block to the clipboard, then a toast either way. */
export async function copyDiagnostics(): Promise<void> {
  try {
    await navigator.clipboard.writeText(diagnosticsText(await logFolder()));
    notifyInfo('Diagnostics copied');
  } catch (err) {
    console.error('[help] copy diagnostics failed', err);
    notifyError('Could not copy the diagnostics. Press Copy diagnostics again.', err);
  }
}

/** Open log folder: Explorer on the release log's folder (the Windows app only). */
export function openLogFolder(): void {
  platform.logs.open().catch((err: unknown) => {
    console.error('[help] open log folder failed', err);
    notifyError('Could not open the log folder. Copy diagnostics for its path.', err);
  });
}
