import { hasDeviceSettings, initAudioDeviceSettings, refreshAndPruneDevices } from '../ui/state/audio-devices';
import { availablePlugins, legacyRigSnapshot, levelIsPlayers, scanForPlugins, showRigLevels } from '../ui/state/instrument';
import { endHandover, importRig, openRig, type SavedRig } from '../ui/state/rig-recall';
import { legacyBound } from '../ui/state/rig-record';
import { bindingsKnown } from '../ui/state/midi';
import { setNativeHostReady } from '../ui/state/instrument-slots';
import { notifyError } from '../notify';
import { jackHost, mintUnitId, platform, type PluginDescriptor } from '../platform';
import { announceLooper, refusalText, refuseOnLane } from '../ui/looper/gates';
import {
  engineDevice,
  holdDeviceOpens,
  onEngineEvent,
  openEngineDevice,
  restoreEngineShare,
  startEngineStore,
  storedInputSends,
  whenDevice,
} from '../ui/state/engine-store';
import { session } from '../ui/state/audio';
import { autosave } from '../session/autosave';

/**
 * The boot chain: subscribe to the engine's feed (its reset frame brings the engine's settings), put an
 * engine refusal on its lane, start the ASIO driver when it is the saved choice and open the saved
 * device. Beside it the session worker reads the saved jam (`autosave.readAhead`), and on JACK the device
 * lists are read: its open refuses a saved endpoint that is gone (`openEngineDevice`). On Windows the open waits
 * for the lists, whose prune drops a stale id. The rig record, its restore and its crash marker are the native
 * host's (`platform.rig.available`): the page opens the record first, and no device opens before that open settled
 * (`openRig`, `holdDeviceOpens`; a failure never stops the audio boot). The native host's session for this document
 * (`pluginHost.init`) begins before anything it answers for: a reload retires the previous page's requests, even if
 * no edit follows.
 *
 * Everything that needs a running engine waits for the first device: Share output, local recovery (its restore
 * loads into an engine at the device's rate), and, only when native has no record, one scan of the old keys'
 * plugins, their upgrade and its one import while the device still runs (`importRig`). So a launch whose device does
 * not open never imports the rig. Last, a scan of every installed plugin fills the `+` picker. The browser build has
 * no engine (unless a DEV probe forces the fake on): it boots nothing and stays silent. Returns the dispose fn.
 */
export function bootEngine(): () => void {
  if (!platform.engine.available) return () => {};
  const stopFeed = startEngineStore();
  const stopRefusals = onEngineEvent((ev) => {
    if (ev.type !== 'Refused') return;
    // CLEAR's first press is no refusal on the lane, which shows the engine's arm itself
    // (`LaneInfo.clearArmed`): the screen reader hears it. It comes from the lane's CLR, the key and a
    // pedal alike, and the second press may empty the looper: save now what its undo would miss.
    if (ev.reason === 'ConfirmClear') {
      announceLooper(`Track ${ev.lane + 1}: ${refusalText(ev.reason)}`);
      autosave.saveUnsaved();
    } else refuseOnLane(ev.lane, refusalText(ev.reason));
  });
  let disposed = false;
  // The native rig's open goes first, and no device opens before it settled: boot's, nor one Audio Settings
  // asks for meanwhile (`holdDeviceOpens`; SEAT-B). It never rejects (a refusal is null).
  const opening = platform.rig.available ? openRig({ levels: showRigLevels }) : null;
  if (opening) holdDeviceOpens(opening.inTime);
  let stopAutosave = autosave.readAhead();
  if (jackHost) void refreshAndPruneDevices();
  void (async () => {
    try {
      await platform.pluginHost.init();
      setNativeHostReady(true);
      if (hasDeviceSettings()) {
        await initAudioDeviceSettings();
        if (!jackHost) await refreshAndPruneDevices();
      }
      const openedInTime = await opening?.inTime;
      await openEngineDevice();
      await whenDevice();
      if (disposed) return;
      if (!jackHost) restoreEngineShare();
      stopAutosave = autosave.start(session);
      // The upgrade scans the old keys' plugins by their own paths: the scan's kind sets an untouched plugin's
      // imported level (an effect's 0.9, `defaultPluginLevel`), which the record then keeps for good. Native runs
      // one scan at a time (`host/scan.rs`), so the full scan starts only once that one settled (or the handover
      // asked for none): behind the whole library, a bundle that stalls the scan would hold the import. Meanwhile
      // `+` scans on its own when it opens (`chain.ts` `pickerPlugins`).
      let fullRun: Promise<void> | null = null;
      const full = () => (fullRun ??= scanForPlugins());
      const scan = async (paths: string[]): Promise<readonly PluginDescriptor[]> => {
        try {
          return paths.length === 0 ? [] : await platform.pluginHost.scanPluginPaths(paths);
        } catch (e) {
          console.error('[app] rig plugin scan failed', e);
          return full().then(() => availablePlugins());
        } finally {
          void full();
        }
      };
      // Which old sends a learned pedal keeps: the first bindings report's, waited for only where native
      // MIDI sends one (not on JACK: `caps.pedalBindings`).
      const snapshot = async (found: readonly PluginDescriptor[], saved: SavedRig) => ({
        ...legacyRigSnapshot(found, saved),
        sends: storedInputSends(),
        bound: await legacyBound(platform.chain.caps, bindingsKnown),
      });
      const ready = () => engineDevice() !== null;
      const handover = importRig(opening?.answer ?? Promise.resolve(null), { levels: showRigLevels, scan, snapshot, mint: mintUnitId, levelIsPlayers, ready });
      // An open still unanswered holds back no library: its import follows whenever it answers.
      if (openedInTime) await handover;
      // A handover that asked for no scan (a record already kept, or none to upgrade) starts the full one here.
      await full();
    } catch (e) {
      endHandover(); // no import comes any more: the chains are the player's
      console.error('[app] engine boot failed', e);
      notifyError('Could not start the audio engine. Restart BleepLoop.', e);
    }
  })();
  return () => {
    disposed = true;
    stopAutosave();
    stopFeed();
    stopRefusals();
  };
}
