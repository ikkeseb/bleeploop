//! OWNS: the JACK host's side of the shared chain commands (`engine_io/chain_cmds.rs`), included there as
//! `mode`: the one `EngineApp` the `chain_*` wrappers reach through `engine()`, set once per process and
//! only in the test chain profile (`Core::chain`), as the Windows app's is in engine mode
//! (`engine_io/mode.rs`). The legacy slots keep their own table (`plugins::Slots`).
//!
//! The JACK chain profile seats less than the Windows chain: ECHO and RING MOD among the built-ins, and
//! CLAP or VST3 audio effects the scan knows. [`Guarded`] refuses the rest before `Chains` builds anything;
//! a plugin that activates as a source after all never enters the engine (the host's policy,
//! `unit_host::HostState::effects_only`), and its refused add leaves no plate ([`drop_refused_source`]).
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
use super::rig_host::JackRestore;
use super::EngineHost;
use crate::host::engine_slot::{EventSink, PluginFormat};
use crate::host::tone::ToneStore;
use crate::host::unit_owner::LoadFail;
use crate::host::PluginHostState;
use super::unit_host::SOURCE_REFUSED;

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
    /// Set the chain host up over `host`: once per process, and only in the test chain profile. A second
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
        let scan = {
            let data = data.clone();
            Box::new(move |paths: &[String]| scan_in(data.as_deref(), paths))
        };
        let rig = Arc::new(Rig::with_restore(data.clone(), rig::files(), Arc::new(JackRestore::new(restore, scan))));
        let app = EngineApp {
            host,
            slots,
            chains: Guarded { chains, data },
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

    /// JACK runs no native MIDI host (the page sends its notes through `input_send`), so nothing keeps a
    /// pick to forget: always the error the Windows app answers when native MIDI does not run.
    pub(super) fn with_midi<R>(&self, _f: impl FnOnce(&MidiHost) -> R) -> Result<R, String> {
        Err("native MIDI is not running".to_string())
    }
}

/// What `EngineApp::with_midi` would hand a call: never made on JACK.
pub(crate) struct MidiHost;

impl MidiHost {
    pub(crate) fn forget_picks(&self, _slot: Option<u8>, _unit: UnitId) {}
}

/// The chain host, or why there is none (outside the test chain profile).
pub(crate) fn engine() -> Result<&'static EngineApp, String> {
    APP.get().ok_or_else(|| "the JACK chain host runs only in the test chain profile".to_string())
}

/// `Chains` behind the JACK profile's check on what may enter: its own `add` and `reload` (an inherent
/// method wins over the deref, so the shared wrappers call these), every other call passed through.
pub(crate) struct Guarded {
    chains: Arc<Chains>,
    /// The app-local data folder: the scan's cache and the player's folders (`host/commands.rs`).
    data: Option<PathBuf>,
}

impl Deref for Guarded {
    type Target = Chains;
    fn deref(&self) -> &Chains {
        &self.chains
    }
}

impl Guarded {
    /// [`Chains::add`] for a unit the JACK profile seats. A plugin spec without its plugin passes on, for
    /// `Chains` to refuse as it does on Windows.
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
        Guarded::seats(spec.kind, spec.plugin.as_ref().map(|p| p.format.as_str()))?;
        if let (UnitKind::Plugin, Some(plugin)) = (spec.kind, &spec.plugin) {
            self.check_scanned(plugin)?;
        }
        let added = self.chains.add(host, doc, slots, tones, slot, unit, spec, at, tone_token, sink, open);
        drop_refused_source(&self.chains, host, doc, unit, added)
    }

    /// [`Chains::reload`] for a plugin the JACK profile seats. A fresh instance that activates as a source
    /// is refused at its submit, so the reload fails and the old instance stays.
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

    /// Whether the JACK profile seats a unit of `kind` (a plugin's: of `format`): ECHO, RING MOD, a CLAP
    /// or a VST3. The one rule of the player's add ([`Guarded::add`]) and the restore's
    /// (`rig_host::JackRestore`), which adds past `Guarded` (`Chains::add_as_host`). A plugin spec without
    /// its plugin passes, for `Chains` to refuse as it does on Windows.
    pub(super) fn seats(kind: UnitKind, format: Option<&str>) -> Result<(), String> {
        match (kind, format) {
            (UnitKind::Plugin, Some(format)) => PluginFormat::from_name(format)
                .filter(|f| matches!(f, PluginFormat::Clap | PluginFormat::Vst3))
                .map(drop)
                .ok_or_else(|| "the JACK chain supports CLAP and VST3 effects".to_string()),
            (UnitKind::Plugin, None) | (UnitKind::Echo | UnitKind::Ring, _) => Ok(()),
            _ => Err("the JACK chain supports ECHO, RING MOD and external effects".into()),
        }
    }

    /// An audio effect, as the scan reads the bundle at `plugin.path` now (from its cache where the
    /// binary is unchanged, else in a scan child): no foreign code runs in the app for it.
    fn check_scanned(&self, plugin: &PluginRef) -> Result<(), String> {
        let found = scan_in(self.data.as_deref(), std::slice::from_ref(&plugin.path))?;
        found
            .iter()
            .any(|p| p.path == plugin.path && p.format == plugin.format && p.id == plugin.id && p.is_effect == Some(true))
            .then_some(())
            .ok_or_else(|| "the plugin is not a scanned audio effect".to_string())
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

/// `chains`' answer to an add of `unit`, with the plate of one refused as a source removed too: the scan's
/// effect tag ([`Guarded::check_scanned`]) is the bundle's word, while the owner seats by the activated
/// processor's audio inputs (a CLAP tagged `audio-effect` with none comes up a source), so the host refuses
/// it at its first submit (`UnitHost::submit`), before any sound, and the add fails with its plate
/// reading why. The add answers that reason, and leaves nothing behind.
pub(super) fn drop_refused_source<T>(chains: &Chains, host: &EngineHost, doc: (&PluginHostState, u32), unit: UnitId, answer: Result<T, String>) -> Result<T, String> {
    match answer {
        Err(why) if why == SOURCE_REFUSED => match chains.remove(host, doc, unit) {
            Ok(()) => Err(why),
            Err(removal) => Err(format!("{why}, and its removal failed: {removal}")),
        },
        answer => answer,
    }
}
