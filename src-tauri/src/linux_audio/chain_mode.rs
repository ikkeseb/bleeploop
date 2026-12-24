//! OWNS: the JACK host's side of the shared chain commands (`engine_io/chain_cmds.rs`), which reach it as
//! `mode`: the one `EngineApp` the `chain_*` wrappers reach through `engine()`, set once per process, as
//! the Windows app's is in engine mode (`engine_io/mode.rs`).
//!
//! The JACK chain seats what the Windows chain seats but VST2: every built-in (ECHO, REVERB, RING
//! MOD, OTT and SYNTH), and CLAP or VST3 plugins the scan knows, effects and instruments alike.
//! `Chains::admits` refuses the rest before anything is built. A plugin's role is its activation's, as
//! on Windows: a source goes to the slot's head (replacing a seated one), and one that comes back a
//! source behind another seat at a restart or a rebuild parks on `Placement` (`UnitHost::submit`).
//! The rig record's restore finds only what its own scan does, and holds a VST2 the same way.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use lf_engine::{UnitId, SLOT_COUNT};

use crate::engine_io::chain_cmds::Chains;
use crate::engine_io::plugins::EngineSlot;
use crate::engine_io::rig::host::{AppHost, AppLoader};
use crate::engine_io::rig::{self, Rig};
use crate::engine_io::EngineHost;
use crate::host::tone::ToneStore;

static APP: OnceLock<EngineApp> = OnceLock::new();

/// The exit's bound, the Windows app's (`engine_io/mode.rs`): `linux_audio::shutdown` waits this long for
/// its worker, and a second rig close as long for the first.
pub(crate) const SHUTDOWN_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

/// The chain host's handles, for the `chain_*` commands.
pub(crate) struct EngineApp {
    host: EngineHost,
    /// The Windows app's run exclusion with its legacy slots: always empty here. Shared with the rig's
    /// restore host, as are `chains` and `tones`.
    pub(crate) slots: Arc<Mutex<[EngineSlot; SLOT_COUNT]>>,
    pub(crate) chains: Arc<Chains>,
    /// `None` without an app-local data folder: plugins then load at their defaults and keep nothing.
    pub(crate) tones: Option<ToneStore>,
    /// The chains' rig record (`engine_io/rig`): opened by the page's `rig_open`, closed first at the exit
    /// (`linux_audio::exit_in_order`).
    pub(crate) rig: Arc<Rig>,
}

impl EngineApp {
    /// Set the chain host up over `host`: once per process. A second
    /// call is ignored. `data`: the app-local data folder, where the scan's cache and the player's plugin
    /// folders live ([`scan_in`]) and the rig record with them (`rig::files`). `app`: where a
    /// restored plugin's window events go (`AppLoader`).
    pub(crate) fn setup(app: &tauri::AppHandle, host: EngineHost, tones: Option<ToneStore>, data: Option<PathBuf>) {
        let slots = Arc::new(Mutex::new(std::array::from_fn(|_| EngineSlot::Empty)));
        let chains = Arc::new(Chains::new().with_scan({
            let data = data.clone();
            Box::new(move |paths: &[String]| scan_in(data.as_deref(), paths))
        }));
        let loader = Box::new(AppLoader { app: app.clone() });
        let restore = AppHost::new(host.clone(), chains.clone(), slots.clone(), tones.clone(), data.clone(), loader);
        let rig = Arc::new(Rig::with_restore(data, rig::files(), Arc::new(restore)));
        let app = EngineApp { host, slots, chains, tones, rig };
        if APP.set(app).is_err() {
            log::error!("[engine_io] the JACK chain host was set up twice; the second is ignored");
        }
    }

    pub(crate) fn host(&self) -> Result<EngineHost, String> {
        Ok(self.host.clone())
    }

    /// JACK's "MIDI host" is the page's input router (`input::Input`, under `run`): JACK runs no native
    /// MIDI, the page's notes and picks come through `input_send`. Always there, so never the error the
    /// Windows app answers when native MIDI does not run.
    pub(crate) fn with_midi<R>(&self, f: impl FnOnce(&MidiHost) -> R) -> Result<R, String> {
        Ok(f(&MidiHost { host: self.host.clone() }))
    }
}

/// What `EngineApp::with_midi` hands a call: the page's input router, reached under `run`.
pub(crate) struct MidiHost {
    pub(crate) host: EngineHost,
}

impl MidiHost {
    /// A slot's seated SYNTH may have changed (`chain_cmds::forget_picks`: a chain add on `slot`,
    /// `unit`'s removal, a restore's add): the page's router forgets the picks it kept for them, so the
    /// next is sent. Takes `run` as a leaf: every caller holds no lock when it calls (`chain_add`'s and
    /// `chain_remove`'s blocking task, after `Chains` returned; the restore's detached `lf-rig-call`
    /// thread, after `add_as_host` returned), so it adds no edge to the lock order. A forget may wait
    /// behind a device op that holds `run` (a JACK open), delaying that add's answer.
    pub(crate) fn forget_picks(&self, slot: Option<u8>, unit: UnitId) {
        super::lock(&self.host.core.jack.run).input.forget_picks(slot, unit);
    }
}

/// The chain host, or why there is none (its setup did not run).
pub(crate) fn engine() -> Result<&'static EngineApp, String> {
    APP.get().ok_or_else(|| "the audio engine did not start".to_string())
}

/// The plugin scan of `paths` (`host::scan_paths`) with the cache and the player's folders in the
/// app-local data folder `data`, as `plugin_scan_paths` names them (`host/commands.rs`): what a player's
/// add must be in (`Chains::admits`).
fn scan_in(data: Option<&std::path::Path>, paths: &[String]) -> Result<Vec<crate::host::PluginDescriptor>, String> {
    let cache = data.map(|dir| dir.join("plugin-scan.json"));
    let folders = data.map(|dir| dir.join(crate::host::FOLDERS_FILE));
    crate::host::scan_paths(cache.as_deref(), folders.as_deref(), paths)
}
