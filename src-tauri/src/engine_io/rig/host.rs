//! The app's [`RestoreHost`] (CP3b): what the restore drives, over the process's [`EngineHost`] and
//! its chain host ([`Chains`]). `mode.rs` builds it with the rig (`Rig::with_restore`) once the engine
//! started; its tests build it over a test device with a fake [`Loader`] (`host_tests.rs`).
//!
//! - **The seed and its barrier (D1, D2):** [`EngineHost::seed`] decides under `settings` which slot
//!   levels go (a slot whose gain the settings memory holds keeps it) and pushes them with the four
//!   send-offs as one batch; the host keeps the batch's mark (engine generation, ring count), and
//!   [`EngineHost::wait_taken`] waits for that engine's blocks to take it, re-targeted when a rebuild
//!   moves the generation (the new engine's replay carries the seed). The generation it last answered
//!   `Taken` for is the one the restore's adds go into.
//! - **The add (D5, D9):** `Chains::add_as_host`, the player's typed add at a [`Place`] (resolved under
//!   the slot's order lock and `state`), with a match before the mint and no replacement of the
//!   player's source (the slot's head, or one that keeps the role until an install in another role
//!   applies: its seat out after a rebuild, or a reseat as an effect only queued). Refused before the
//!   mint (`Host`, no token) once the host is closing (`Retry::Launch`; read again under `state` at the
//!   reservation, so an add that passed the first check as the shutdown began reserves nothing), while
//!   no device runs, and while the running engine is not the one the barrier last passed (an add the
//!   driver sent before a rebuild that runs after it: `Retry::Device`, so the restore waits for the
//!   barrier again), so no failed plate shows for it. The engine check is made again under the slot's
//!   order lock, before the mint (a rebuild while the add waited for that lock); a rebuild between that
//!   check and the reservation under `state` is not seen (the residual window, as an install already
//!   queued across a rebuild is).
//! - **The loader** carries the restore's start gate ([`LoadGate`], `restore.rs`) to the unit owner,
//!   which takes its last step on its own thread after its own checks (a device, the plugin's file and
//!   id) and right before the plugin's first code: a plugin add close cancelled before then is refused
//!   there (`Host`, `Retry::Launch`) and none of its code runs; one refused earlier (by this host, or by
//!   the owner's checks) never moved the gate past that step. So close keeps the crash marker only for
//!   a load whose plugin code started; it cannot tell how far that code got.
//! - **The latch (D5, D6):** [`RestoreHost::exited`] is `Chains::exit_known`, reading a token the
//!   chain host never registered as ended: every add registers its attempt's latch at its mint, before
//!   it answers, so a token the restore follows and the host does not know names no attempt an owner
//!   ran for.
//! - **The notice:** [`RestoreHost::told`] goes through the loader, the app's emitting [`RIG_NOTICE`]
//!   to every page.
//! - **The forget:** `Chains::forget_files` in the tone store's folder, under the chain host's id
//!   reservation lock (`id_guard`), never a slot's order lock. [`Forgot::Held`] means a unit holds the
//!   id, or a file is left (the other may be gone): a move that fails for any reason but not-found (a
//!   sharing violation, a denied access) answers `Held`, so the driver asks again at its next turn.
//!   `Cleared` only when no file of the id is left. A file left is logged once, again only once it
//!   went or its error kind changed, not at every turn's ask.

use std::path::PathBuf;
use std::sync::atomic::Ordering::Acquire;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lf_engine::{UnitId, UnitKind, SLOT_COUNT};
use lf_rig::{AddFail, AddOk, InstallToken, Notice, Place, PluginRefView, Retry, RigView, UnitBody, UnitRecord, Volumes};
use tauri::Emitter;
#[cfg(windows)]
use tauri::Manager;

use super::{lock, Forgot, RestoreHost, RigModel, SeedTaken};
use super::super::chain::{PluginRef, UnitSpec, WireParams};
use super::super::chain_cmds::{chain_event, forget_picks, Chains};
use super::super::mode::engine;
use super::super::plugins::EngineSlot;
use super::super::unit_host::UnitHost;
use super::super::EngineHost;
#[cfg(all(test, target_os = "linux"))]
use super::super::chain_cmds::Scan;
use crate::host::engine_slot::{EventSink, PluginFormat};
use crate::host::tone::{ToneBinding, ToneStore};
use crate::host::unit_owner::{self, Answer, LoadFail, LoadGate, UnitOwner};

/// The scan's cache and the player's plugin folders in the app-local data folder, as
/// `plugin_scan_paths` names them (`host/commands.rs`).
const SCAN_CACHE: &str = "plugin-scan.json";
const FOLDERS_FILE: &str = "plugin-folders.json";

/// What a restore add needs of the app besides the chain host: the plugin's load, its window events,
/// and what follows an add. The app's is [`AppLoader`]; a test's builds fake units.
pub(crate) trait Loader: Send + Sync {
    /// Load the plugin unit (`unit_owner::load_unit_gated` in the app), its owner passing `gate` right
    /// before the plugin's first code ([`LoadGate`]).
    fn open(&self, format: PluginFormat, plugin: &PluginRef, unit: UnitHost, sink: EventSink, tone: Option<ToneBinding>, gate: Option<LoadGate>) -> Result<(UnitOwner, Answer), LoadFail>;
    /// Where unit `unit`'s owner sends its `chain:*` events.
    fn sink(&self, unit: UnitId) -> EventSink;
    /// After an add, whatever its outcome (as `chain_add` does), and after a recall took `unit` out.
    fn added(&self, _slot: usize, _unit: UnitId) {}
    /// Tell every page the restore's `notice` ([`RestoreHost::told`]).
    fn notice(&self, notice: &Notice);
}

/// The event that tells every page a notice the restore raised ([`RestoreHost::told`]): its payload is
/// the [`Notice`] as `rig_open`'s answer carries it (`{ id, forgotten, pluginsHeld, missing }`).
pub(crate) const RIG_NOTICE: &str = "rig:notice";

/// The app's [`Loader`]: the plugin's editor is parented to the main window, its events and the
/// restore's notice go to every page (the page listens to `chain:*` and `rig:notice` globally), and
/// native MIDI's router forgets the slot's picks (`forget_picks`: the slot's seated SYNTH may have
/// changed).
pub(crate) struct AppLoader {
    pub(crate) app: tauri::AppHandle,
}

impl Loader for AppLoader {
    fn open(&self, format: PluginFormat, plugin: &PluginRef, unit: UnitHost, sink: EventSink, tone: Option<ToneBinding>, gate: Option<LoadGate>) -> Result<(UnitOwner, Answer), LoadFail> {
        // The main window's handle (a floating CLAP editor's transient parent); Linux passes none, as the
        // chain host's add does (`chain_cmds.rs`).
        #[cfg(windows)]
        let parent = self.app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as usize).unwrap_or(0);
        #[cfg(not(windows))]
        let parent = 0;
        unit_owner::load_unit_gated(format, plugin.path.clone(), plugin.id.clone(), unit, parent, sink, tone, gate)
    }

    fn sink(&self, unit: UnitId) -> EventSink {
        let app = self.app.clone();
        Arc::new(move |event| {
            let (name, payload) = chain_event(unit, event);
            let _ = app.emit(name, payload);
        })
    }

    fn added(&self, slot: usize, unit: UnitId) {
        if let Ok(app) = engine() {
            forget_picks(app, u8::try_from(slot).ok(), unit);
        }
    }

    fn notice(&self, notice: &Notice) {
        if let Err(e) = self.app.emit(RIG_NOTICE, notice) {
            log::warn!("[rig] the restore's notice {} was not sent to the pages ({e}); the next page's open answers it", notice.id);
        }
    }
}

/// The app's restore host (the module doc).
pub(crate) struct AppHost {
    host: EngineHost,
    chains: Arc<Chains>,
    slots: Arc<Mutex<[EngineSlot; SLOT_COUNT]>>,
    /// `None` without an app-local data folder: no tone is loaded or kept, and a forget moves nothing.
    tones: Option<ToneStore>,
    /// The app-local data folder, for the scan's cache and the player's plugin folders.
    data_dir: Option<PathBuf>,
    loader: Box<dyn Loader>,
    /// The last seed the ring took whole: the engine generation and the ring's count through it
    /// (`None`: sent with no engine, so the first engine's replay carries it). Read and moved by
    /// [`RestoreHost::wait_taken`].
    mark: Mutex<Option<(u64, u64)>>,
    /// The engine generation [`RestoreHost::wait_taken`] last answered `Taken` for (`None` before the
    /// first): an add finds the same one running, else it is refused (the module doc). Apart from `mark`,
    /// which the barrier's wait holds, so an add never waits on it.
    passed: Mutex<Option<u64>>,
    /// Test-only: run as an add passed its engine check, before the chain host's add.
    #[cfg(test)]
    checked: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Test-only: what the scan answers, in place of the plugins on disk.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) found: Option<Scan>,
}

impl AppHost {
    pub(crate) fn new(
        host: EngineHost,
        chains: Arc<Chains>,
        slots: Arc<Mutex<[EngineSlot; SLOT_COUNT]>>,
        tones: Option<ToneStore>,
        data_dir: Option<PathBuf>,
        loader: Box<dyn Loader>,
    ) -> AppHost {
        AppHost {
            host,
            chains,
            slots,
            tones,
            data_dir,
            loader,
            mark: Mutex::new(None),
            passed: Mutex::new(None),
            #[cfg(test)]
            checked: Mutex::new(None),
            #[cfg(all(test, target_os = "linux"))]
            found: None,
        }
    }

    /// Test-only: from now on `hook` runs as an add passed its engine check (the barrier's engine still
    /// runs), before the chain host's add checks it again under the slot's order lock.
    #[cfg(test)]
    pub(crate) fn after_engine_check(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.checked) = Some(hook);
    }
}

/// A record unit as the chain host's add takes it.
pub(super) fn unit_spec(unit: &UnitRecord) -> UnitSpec {
    match &unit.body {
        UnitBody::Plugin(p) => UnitSpec {
            kind: UnitKind::Plugin,
            plugin: Some(PluginRef { format: p.plugin.format.clone(), path: p.plugin.path.clone(), id: p.plugin.id.clone() }),
            params: None,
            bypass: unit.bypassed(),
        },
        UnitBody::Builtin { kind, params } => UnitSpec { kind: *kind, plugin: None, params: params.clone().map(WireParams), bypass: unit.bypassed() },
    }
}

impl RigModel for AppHost {
    fn gains(&self) -> Volumes {
        RigModel::gains(&self.host)
    }

    fn view(&self) -> RigView {
        RigModel::view(&self.host)
    }

    fn wait_feed(&self) {
        RigModel::wait_feed(&self.host);
    }
}

impl RestoreHost for AppHost {
    fn seed(&self, volumes: [f64; 2]) -> bool {
        match self.host.seed(volumes) {
            Ok(mark) => {
                *lock(&self.mark) = mark;
                true
            }
            Err(why) => {
                log::debug!("[rig] the seed was not taken whole ({why}); it is sent again");
                false
            }
        }
    }

    fn wait_taken(&self, within: Duration) -> SeedTaken {
        // The mark is the rig thread's alone (the seed and this wait both run there): held across the
        // bounded wait, it blocks no one.
        let mut mark = lock(&self.mark);
        let taken = self.host.wait_taken(&mut mark, within);
        if let SeedTaken::Taken { gen } = taken {
            *lock(&self.passed) = Some(gen);
        }
        taken
    }

    fn device(&self) -> Option<u64> {
        self.host.device()
    }

    fn scan(&self, paths: &[String]) -> Vec<PluginRefView> {
        let cache = self.data_dir.as_ref().map(|dir| dir.join(SCAN_CACHE));
        let folders = self.data_dir.as_ref().map(|dir| dir.join(FOLDERS_FILE));
        let scan = || crate::host::scan_paths(cache.as_deref(), folders.as_deref(), paths);
        #[cfg(all(test, target_os = "linux"))]
        let scan = || self.found.as_ref().map_or_else(scan, |found| found(paths));
        match scan() {
            Ok(found) => found.into_iter().map(|d| PluginRefView { format: d.format, path: d.path, id: d.id }).collect(),
            Err(why) => {
                log::warn!("[rig] the restore's plugin scan failed ({why}); its plugins are held for a later launch");
                Vec::new()
            }
        }
    }

    fn add_gated(&self, slot: usize, id: UnitId, unit: &UnitRecord, place: &Place, gate: Option<LoadGate>) -> Result<AddOk, AddFail> {
        if self.host.core.closing.load(Acquire) {
            return Err(AddFail::Host { why: "the host is closing".to_string(), retry: Retry::Launch, token: None });
        }
        let Some(running) = self.host.device() else {
            return Err(AddFail::Host { why: "no audio device is open".to_string(), retry: Retry::Device, token: None });
        };
        // Sent once the barrier passed, this add may run after a rebuild whose engine has not taken the
        // seed yet (D1): it waits for the barrier at that engine. Not checked before any barrier passed
        // (an add with no seed).
        // Checked again under the slot's order lock (`add_as_host`'s `engine`): a rebuild while the add
        // waits for that lock is refused there.
        let passed = *lock(&self.passed);
        if passed.is_some_and(|gen| gen != running) {
            return Err(AddFail::Host { why: "the engine changed since the slot levels were taken".to_string(), retry: Retry::Device, token: None });
        }
        #[cfg(test)]
        if let Some(hook) = lock(&self.checked).clone() {
            hook();
        }
        // The gate goes with the one load the opener starts (the module doc, "The loader").
        let gate = Mutex::new(gate);
        let open = |format: PluginFormat, plugin: &PluginRef, unit: UnitHost, sink: EventSink, tone: Option<ToneBinding>| {
            self.loader.open(format, plugin, unit, sink, tone, lock(&gate).take())
        };
        let added = self.chains.add_as_host(&self.host, &self.slots, self.tones.as_ref(), slot, id, unit_spec(unit), place, passed, self.loader.sink(id), &open);
        self.loader.added(slot, id);
        added
    }

    fn exited(&self, token: InstallToken) -> bool {
        self.chains.exit_known(token).unwrap_or(true)
    }

    fn forget(&self, id: UnitId) -> Forgot {
        self.chains.forget_files(&self.host, id, self.tones.as_ref().map(ToneStore::dir))
    }

    fn told(&self, notice: &Notice) {
        self.loader.notice(notice);
    }
}
