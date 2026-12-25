import { hasDeviceSettings, initAudioDeviceSettings, refreshAndPruneDevices } from '../ui/state/audio-devices';
import {
  availablePlugins,
  legacyRigSnapshot,
  restorePlugin,
  resyncNativeSlots,
  scanForPlugins,
  showRigLevels,
} from '../ui/state/instrument';
import { importRig, openRig, recallRig, savedRigPaths, type SavedRig } from '../ui/state/rig-recall';
import { legacyBound } from '../ui/state/rig-record';
import { bindingsKnown } from '../ui/state/midi';
import { nativeHostReady, setNativeHostReady } from '../ui/state/instrument-slots';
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
 * for the lists, whose prune drops a stale id. Everything that needs a running engine waits for the first device: Share output, local
 * recovery (its restore loads into an engine at the device's rate) and the plugin host, activated at
 * the device's rate: it resyncs the slots a WebView reload stranded, reloads each slot's plugin from the
 * last run (`rig-recall.ts`) from a scan of those plugins' own paths, and meanwhile scans every
 * installed CLAP/VST3/VST2 plugin for the slot picker, whose new or updated bundles may each take a scan
 * child up to 20 s that the saved amp-sim no longer waits for. In chain mode (`platform.chain.available`)
 * the rig record, its restore and its crash marker are the native host's when `platform.rig.available`:
 * the page opens the record first, and no device opens before that open settled
 * (`openRig`, `holdDeviceOpens`; a failure never stops the audio boot), and only when native has none, once
 * the device and the plugin host run (if there is one), scans the legacy recall's plugins, upgrades the old
 * keys and imports the result once while the device still runs (`importRig`). So a launch whose device does
 * not open never recalls the rig, and cannot forget it on the loads that would fail. The browser build has no engine (unless a DEV probe forces the fake on): it boots nothing
 * and stays silent. `asked` is called once the device's open is on its way and the feed's first frame is applied
 * (at once without an engine): the first render waits for it (`src/main.tsx`), since the settings that frame
 * makes the page send (the master volume) must not wait behind the render while the device starts.
 * Returns the dispose fn.
 */
export function bootEngine(asked: () => void = () => {}): () => void {
  if (!platform.engine.available) {
    asked();
    return () => {};
  }
  let stopFeed = () => {};
  const heard = new Promise<void>((resolve) => (stopFeed = startEngineStore(resolve)));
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
  if (platform.pluginHost.available) setNativeHostReady(false);
  // The native rig's open goes first, and no device opens before it settled: boot's, nor one Audio Settings
  // asks for meanwhile (`holdDeviceOpens`; SEAT-B). It never rejects (a refusal or a timeout is null).
  const rigNative = platform.chain.available && platform.rig.available;
  const opening = rigNative ? openRig({ levels: showRigLevels }) : Promise.resolve(null);
  if (rigNative) holdDeviceOpens(opening);
  let stopAutosave = autosave.readAhead();
  if (jackHost) void refreshAndPruneDevices();
  void (async () => {
    try {
      // A chain without a plugin host (the JACK chain profile) still carries the host's document epoch on
      // its edits. Begin it on every page so a reload retires the previous page's requests, even if no edit
      // follows; with a plugin host, its own init below begins it.
      if (platform.chain.available && !platform.pluginHost.available) await platform.pluginHost.init();
      if (hasDeviceSettings()) {
        await initAudioDeviceSettings();
        if (!jackHost) await refreshAndPruneDevices();
      }
      const opened = await opening;
      const device = openEngineDevice();
      // The open queue sends it in this task's microtasks.
      void heard.then(() => setTimeout(asked));
      await device;
      await whenDevice();
      if (disposed) return;
      if (!jackHost) restoreEngineShare();
      stopAutosave = autosave.start(session);
      if (platform.chain.available) {
        // The native record's handover instead of legacy `recallRig`, on every chain-mode launch: a SYNTH or
        // an empty rig needs no plugin host. With a plugin library (every Tauri build, the JACK chain profile's
        // too, whose shell answers the scan without a legacy slot host), the full scan fills the `+` picker. The
        // upgrade scans the legacy plugins' own paths on every chain profile: the scan's kind sets an untouched
        // plugin's imported level (an effect's 0.9, `defaultPluginLevel`), which the record then keeps for good.
        // Native runs one scan at a time (`host/scan.rs`), so the full scan starts only once that targeted
        // scan settled (or the handover asked for none): behind the whole library, a bundle that stalls the
        // scan would hold the import. Meanwhile `+` scans on its own when it opens (`chain.ts` `pickerPlugins`).
        const host = platform.pluginHost.available;
        const library = platform.pluginHost.library;
        if (host) {
          await platform.pluginHost.init();
          await resyncNativeSlots();
          setNativeHostReady(true);
        }
        let fullRun: Promise<void> | null = null;
        const full = () => (fullRun ??= library ? scanForPlugins() : Promise.resolve());
        const scan = async (paths: string[]): Promise<readonly PluginDescriptor[]> => {
          try {
            return paths.length === 0 ? [] : await platform.pluginHost.scanPluginPaths(paths);
          } catch (e) {
            // With a plugin library the upgrade waits for the full scan instead (started now); without one,
            // the plugins' kind stays unknown (a plugin's conservative level, decision f).
            console.error('[app] rig plugin scan failed', e);
            return library ? full().then(() => availablePlugins()) : [];
          } finally {
            void full();
          }
        };
        // Which old sends a learned pedal keeps: the first bindings report's, waited for only where native
        // MIDI sends one (not on JACK: `caps.pedalBindings`).
        const legacy = async (found: readonly PluginDescriptor[], saved: SavedRig) => ({
          ...legacyRigSnapshot(found, saved),
          sends: storedInputSends(),
          bound: await legacyBound(platform.chain.caps, bindingsKnown),
        });
        const ready = () => engineDevice() !== null && (!host || nativeHostReady());
        // A handover that asks for no scan (a record already kept, or none to upgrade) starts the full one here.
        await importRig(opened, { levels: showRigLevels, scan, snapshot: legacy, mint: mintUnitId, ready });
        await full();
        return;
      }
      if (!platform.pluginHost.available) return;
      await platform.pluginHost.init();
      await resyncNativeSlots();
      setNativeHostReady(true);
      const paths = savedRigPaths();
      const rig = paths.length === 0 ? [] : await platform.pluginHost.scanPluginPaths(paths).catch((e: unknown) => {
        // The recall waits for the full scan instead.
        console.error('[app] rig plugin scan failed', e);
        return null;
      });
      const recalled = rig && recallRig(rig, restorePlugin);
      await scanForPlugins();
      await (recalled ?? recallRig(availablePlugins(), restorePlugin));
    } catch (e) {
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
