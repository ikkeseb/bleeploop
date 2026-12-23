//! OWNS: the JACK host's side of the shared chain commands (`engine_io/chain_cmds.rs`), included there as
//! `mode`: the one `EngineApp` the `chain_*` wrappers reach through `engine()`, set once per process and
//! only in the chain profile (`Core::chain`), as the Windows app's is in engine mode
//! (`engine_io/mode.rs`). The legacy slots keep their own table (`plugins::Slots`).
//!
//! The JACK chain profile seats what the Windows chain seats but VST2: every built-in (ECHO, REVERB, RING
//! MOD, OTT and SYNTH), and CLAP or VST3 plugins the scan knows, effects and instruments alike.
//! [`Guarded`] refuses the rest before `Chains` builds anything. A plugin's role is its activation's, as
//! on Windows: a source goes to the slot's head (replacing a seated one), and one that comes back a
//! source behind another seat at a restart or a rebuild parks on `Placement` (`UnitHost::submit`).
//! The rig record's restore adds by the same rule ([`Guarded::seats`], in `rig_host.rs`'s `JackRestore`).

use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use lf_engine::{UnitId, UnitKind, SLOT_COUNT};

use super::chain::{PluginRef, UnitSpec};
use super::chain_cmds::{Added, Chains, Open, Reloaded};
use super::plugins::EngineSlot;
use super::rig::host::{AppHost, AppLoader};
use super::rig::{self, Rig};
use super::rig_host::{JackRestore, Scan};
use super::EngineHost;
use crate::host::engine_slot::{EventSink, PluginFormat};
use crate::host::tone::ToneStore;
use crate::host::unit_owner::LoadFail;
use crate::host::PluginHostState;

static APP: OnceLock<EngineApp> = OnceLock::new();

/// The exit's bound, the Windows app's (`engine_io/mode.rs`): `linux_audio::shutdown` waits this long for
/// its worker, and a second rig close as long for the first.
pub(super) const SHUTDOWN_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

/// The chain host's handles, for the `chain_*` commands.
pub(crate) struct EngineApp {
    host: EngineHost,
    /// The run exclusion with the legacy slots (`Chains` refuses an add beside a loaded one). The test
    /// chain profile never loads a legacy slot (`Slots::reserve`), so this table stays empty. Shared with
    /// the rig's restore host, as are `chains` and `tones`.
    pub(super) slots: Arc<Mutex<[EngineSlot; SLOT_COUNT]>>,
    pub(super) chains: Guarded,
    /// `None` without an app-local data folder: plugins then load at their defaults and keep nothing.
    /// A clone of the legacy slots' store (clones share their entries).
    pub(super) tones: Option<ToneStore>,
    /// The chains' rig record (`engine_io/rig`): opened by the page's `rig_open`, closed first at the exit
    /// (`linux_audio::exit_in_order`).
    pub(super) rig: Arc<Rig>,
}

impl EngineApp {
    /// Set the chain host up over `host`: once per process, and only in the chain profile. A second
    /// call is ignored. `data`: the app-local data folder, where the scan's cache and the player's plugin
    /// folders live (`Guarded`'s check) and the rig record with them (`rig::files`). `app`: where a
    /// restored plugin's window events go (`AppLoader`).
    pub(super) fn setup(app: &tauri::AppHandle, host: EngineHost, tones: Option<ToneStore>, data: Option<PathBuf>) {
        if !host.core.chain {
            return;
        }
        let slots = Arc::new(Mutex::new(std::array::from_fn(|_| EngineSlot::Empty)));
        let chains = Arc::new(Chains::new());
        let loader = Box::new(AppLoader { app: app.clone() });
        let restore = AppHost::new(host.clone(), chains.clone(), slots.clone(), tones.clone(), data.clone(), loader);
        let scan = |data: Option<PathBuf>| -> Scan { Box::new(move |paths: &[String]| scan_in(data.as_deref(), paths)) };
        let rig = Arc::new(Rig::with_restore(data.clone(), rig::files(), Arc::new(JackRestore::new(restore, scan(data.clone())))));
        let app = EngineApp {
            host,
            slots,
            chains: Guarded::new(chains, scan(data)),
            tones,
            rig,
        };
        if APP.set(app).is_err() {
            log::error!("[engine_io] the JACK chain host was set up twice; the second is ignored");
        }
    }

    pub(super) fn host(&self) -> Result<EngineHost, String> {
        Ok(self.host.clone())
    }

    /// JACK's "MIDI host" is the page's input router (`input::Input`, under `run`): JACK runs no native
    /// MIDI, the page's notes and picks come through `input_send`. Always there, so never the error the
    /// Windows app answers when native MIDI does not run.
    pub(super) fn with_midi<R>(&self, f: impl FnOnce(&MidiHost) -> R) -> Result<R, String> {
        Ok(f(&MidiHost { host: self.host.clone() }))
    }
}

/// What `EngineApp::with_midi` hands a call: the page's input router, reached under `run`.
pub(crate) struct MidiHost {
    pub(super) host: EngineHost,
}

impl MidiHost {
    /// A slot's seated SYNTH may have changed (`chain_cmds::forget_picks`: a chain add on `slot`,
    /// `unit`'s removal, a restore's add): the page's router forgets the picks it kept for them, so the
    /// next is sent. Takes `run` as a leaf: every caller holds no lock when it calls (`chain_add`'s and
    /// `chain_remove`'s blocking task, after `Chains` returned; the restore's detached `lf-rig-call`
    /// thread, after `add_as_host` returned), so it adds no edge to the lock order. A forget may wait
    /// behind a device op that holds `run` (a JACK open), delaying that add's answer.
    pub(crate) fn forget_picks(&self, slot: Option<u8>, unit: UnitId) {
        super::lock(&self.host.core.run).input.forget_picks(slot, unit);
    }
}

/// The chain host, or why there is none (the chain's switch is off: `chain_enabled`).
pub(crate) fn engine() -> Result<&'static EngineApp, String> {
    APP.get().ok_or_else(|| "the JACK chain host is off (BLEEPLOOP_TEST_CHAIN=0)".to_string())
}

/// `Chains` behind the JACK profile's check on what may enter: its own `add`, `admits` and `reload` (an inherent
/// method wins over the deref, so the shared wrappers call these), every other call passed through.
pub(crate) struct Guarded {
    chains: Arc<Chains>,
    /// The plugin scan [`Guarded::check_scanned`] reads: [`scan_in`] over the app-local data folder in
    /// the app, a list in a test.
    scan: Scan,
}

impl Deref for Guarded {
    type Target = Chains;
    fn deref(&self) -> &Chains {
        &self.chains
    }
}

impl Guarded {
    pub(super) fn new(chains: Arc<Chains>, scan: Scan) -> Guarded {
        Guarded { chains, scan }
    }

    /// [`Chains::add`] for a unit the JACK profile seats. A plugin spec without its plugin passes on, for
    /// `Chains` to refuse as it does on Windows. The owner seats a plugin by its activated processor's
    /// audio inputs, whatever the scan's tag says: one with none is a source and goes to the head.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add<E: Into<LoadFail>>(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        slots: &Mutex<[EngineSlot; SLOT_COUNT]>,
        tones: Option<&ToneStore>,
        slot: usize,
        unit: UnitId,
        spec: UnitSpec,
        at: usize,
        tone_token: Option<u32>,
        sink: EventSink,
        open: Open<'_, E>,
    ) -> Result<Added, String> {
        self.admits(&spec)?;
        self.chains.add(host, doc, slots, tones, slot, unit, spec, at, tone_token, sink, open)
    }

    /// [`Chains::admits`] by the JACK profile's rules: a kind and format it seats, a plugin the scan knows.
    pub(crate) fn admits(&self, spec: &UnitSpec) -> Result<(), String> {
        Guarded::seats(spec.kind, spec.plugin.as_ref().map(|p| p.format.as_str()))?;
        if let (UnitKind::Plugin, Some(plugin)) = (spec.kind, &spec.plugin) {
            self.check_scanned(plugin)?;
        }
        self.chains.admits(spec)
    }

    /// [`Chains::reload`] for a plugin the JACK profile seats. A fresh instance that activates in another
    /// role than its seat's is refused by the engine (`Placement`), as on Windows: the reload fails and the
    /// old instance stays.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reload<E: Into<LoadFail>>(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        tones: Option<&ToneStore>,
        unit: UnitId,
        plugin: PluginRef,
        since: u64,
        tone_token: u32,
        sink: EventSink,
        open: Open<'_, E>,
    ) -> Result<Reloaded, String> {
        Guarded::seats(UnitKind::Plugin, Some(&plugin.format))?;
        self.check_scanned(&plugin)?;
        self.chains.reload(host, doc, tones, unit, plugin, since, tone_token, sink, open)
    }

    /// Whether the JACK profile seats a unit of `kind` (a plugin's: of `format`): every built-in, a CLAP
    /// or a VST3 (not a VST2), one arm per kind. The one rule of the player's add
    /// ([`Guarded::add`]) and the restore's (`rig_host::JackRestore`), which adds past `Guarded`
    /// (`Chains::add_as_host`). A plugin spec without its plugin passes, for `Chains` to refuse as it does
    /// on Windows.
    pub(super) fn seats(kind: UnitKind, format: Option<&str>) -> Result<(), String> {
        match (kind, format) {
            (UnitKind::Plugin, Some(format)) => PluginFormat::from_name(format)
                .filter(|f| matches!(f, PluginFormat::Clap | PluginFormat::Vst3))
                .map(drop)
                .ok_or_else(|| "the JACK chain supports CLAP and VST3 plugins, not VST2".to_string()),
            (UnitKind::Plugin, None) => Ok(()),
            (UnitKind::Echo, _) => Ok(()),
            (UnitKind::Reverb, _) => Ok(()),
            (UnitKind::Ring, _) => Ok(()),
            (UnitKind::Ott, _) => Ok(()),
            (UnitKind::Synth, _) => Ok(()),
        }
    }

    /// A plugin the scan reads at `plugin.path` now (from its cache where the binary is unchanged, else in
    /// a scan child), of any role: no foreign code runs in the app for a bundle no scan child loaded first.
    fn check_scanned(&self, plugin: &PluginRef) -> Result<(), String> {
        let found = (self.scan)(std::slice::from_ref(&plugin.path))?;
        found
            .iter()
            .any(|p| p.path == plugin.path && p.format == plugin.format && p.id == plugin.id)
            .then_some(())
            .ok_or_else(|| "the plugin is not in this launch's plugin scan".to_string())
    }
}

/// The plugin scan of `paths` (`host::scan_paths`) with the cache and the player's folders in the
/// app-local data folder `data`, as `plugin_scan_paths` names them (`host/commands.rs`): the player's
/// add ([`Guarded`]) and the restore's (`rig_host::JackRestore`) read one scan.
pub(super) fn scan_in(data: Option<&std::path::Path>, paths: &[String]) -> Result<Vec<crate::host::PluginDescriptor>, String> {
    let cache = data.map(|dir| dir.join("plugin-scan.json"));
    let folders = data.map(|dir| dir.join(crate::host::FOLDERS_FILE));
    crate::host::scan_paths(cache.as_deref(), folders.as_deref(), paths)
}
