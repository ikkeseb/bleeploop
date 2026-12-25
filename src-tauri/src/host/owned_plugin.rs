//! OWNS: a hosted plugin as its owner thread holds it, whatever its format: which formats there are
//! ([`PluginFormat`]), what a format's load gets and gives ([`Setup`], [`Loaded`]), what the owner loop
//! (`unit_owner.rs`) may ask of the plugin ([`OwnedPlugin`]: `clap_engine`, `vst3_engine`, `vst2_engine`), its
//! TONE's restore and save, the events it tells the window, and the faults its unit latches.
//!
//! The stored tone (`host/tone.rs`) is restored inside the load, before the plugin activates (`restore_tone`; a
//! plugin that refuses it is discarded and created again, so it runs at its true defaults), and saved on the
//! owner's thread (`keep_tone`).

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use lf_engine::UnitProcessor;
use rtrb::{Consumer, Producer};

use super::super::state::ParamDesc;
use super::super::tone::{Saved, ToneKeeper};
use super::ParamEvent;
use crate::engine_io::unit_host::Terms;

/// The plugin formats this host knows, and the ONE place a format is told from a path or a stored
/// name: the scan, the load, the tone store and the probes all ask here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PluginFormat {
    Clap,
    Vst3,
    Vst2,
}

impl PluginFormat {
    /// In scan order: the picker lists CLAP, then VST3, then VST2.
    pub(crate) const ALL: [PluginFormat; 3] = [PluginFormat::Clap, PluginFormat::Vst3, PluginFormat::Vst2];

    /// The extension a plugin of this format has on Windows. A VST2 plugin has none of its own:
    /// it is a `.dll` among other DLLs (`host/pe.rs` tells them apart).
    pub(crate) fn extension(self) -> &'static str {
        match self {
            PluginFormat::Clap => "clap",
            PluginFormat::Vst3 => "vst3",
            PluginFormat::Vst2 => "dll",
        }
    }

    /// The format a path's extension names, whatever its case; `None` for any other extension.
    pub(crate) fn of_path(path: &std::path::Path) -> Option<Self> {
        let extension = path.extension()?;
        Self::ALL.into_iter().find(|f| extension.eq_ignore_ascii_case(f.extension()))
    }

    /// The format a stored name is (`as_str`): a descriptor's `format`, a tone's.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.as_str() == name)
    }

    /// The format's name in descriptors, tones and thread names.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            PluginFormat::Clap => "clap",
            PluginFormat::Vst3 => "vst3",
            PluginFormat::Vst2 => "vst2",
        }
    }
}

/// What an owner tells its caller.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PluginEvent {
    /// The plugin's own editor moved a parameter (VST3 `performEdit`, VST2 `audioMasterAutomate`);
    /// the processor has it too.
    ParamChanged { id: u32, value: f64 },
    /// The plugin changed its parameters behind the host's back (CLAP `params.rescan`, VST3
    /// `restartComponent` with a param flag, VST2 `audioMasterUpdateDisplay`): list them again.
    ParamsChanged,
    /// The user closed the plugin's editor.
    EditorClosed,
    /// The load could not restore its stored tone (`restore_tone` logged why), so plugin `name`
    /// plays from its defaults. Never from a load asked for one exact tone: that one fails instead.
    ToneFailed { name: String },
}

/// Where an owner's events go; called on the owner thread.
pub(crate) type EventSink = Arc<dyn Fn(PluginEvent) + Send + Sync>;

/// The fault bits a unit latches on the audio thread; the owner reports each once per load.
pub(super) const FAULT_START: u32 = 1 << 0;
pub(super) const FAULT_PROCESS: u32 = 1 << 1;
pub(super) const FAULT_PARAM: u32 = 1 << 2;
pub(super) const FAULT_EVENTS: u32 = 1 << 3;

const FAULT_MESSAGES: [(u32, &str); 4] = [
    (FAULT_START, "the plugin refused to start processing; the slot is silent until it is reinstalled"),
    (FAULT_PROCESS, "a process call failed; that slice's output was discarded"),
    (FAULT_PARAM, "a parameter id the plugin cannot take was dropped"),
    (FAULT_EVENTS, "more notes than one block's event list holds; the rest were dropped"),
];

/// Owner-thread drain for a unit's latched faults: each category reaches the log once per load.
pub(super) fn report_faults(faults: &AtomicU32, slot: usize, reported: &mut u32) {
    let new = faults.load(Relaxed) & !*reported;
    if new == 0 {
        return;
    }
    *reported |= new;
    for (bit, message) in FAULT_MESSAGES {
        if new & bit != 0 {
            log::error!("[plugin_host] engine slot {slot} fault: {message}");
        }
    }
}

/// What a load did with the plugin's stored tone (`None` where one stands optional: nothing was stored).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Restore {
    Restored,
    /// The tone could not be read: the plugin never saw it.
    Unreadable,
    /// The plugin's state setter refused it, maybe after applying part of it: this instance is not at
    /// its defaults, so the owner discards it and creates the plugin again, without a tone.
    Refused,
}

impl Restore {
    /// Something was stored and the plugin runs at its defaults.
    pub(super) fn failed(self) -> bool {
        self != Restore::Restored
    }
}

/// Owner thread, inside the load, before the plugin activates: hand the stored tone to `apply` (the
/// format's state setter). A tone that cannot be read, or that the plugin refuses, is logged, the store
/// keeps it until the player changes something (`ToneKeeper::keep_stored`), and the load goes on at the
/// plugin's defaults: a load never fails because of its tone.
pub(super) fn restore_tone(
    tone: &mut ToneKeeper,
    slot: usize,
    name: &str,
    apply: impl FnOnce(&[u8]) -> Result<(), String>,
) -> Option<Restore> {
    let restore = match tone.stored() {
        Ok(None) => None,
        Ok(Some(state)) => match apply(&state) {
            Ok(()) => {
                log::info!("[plugin_host] engine slot {slot}: {name} restored its tone ({} bytes)", state.len());
                Some(Restore::Restored)
            }
            Err(e) => {
                log::warn!("[plugin_host] engine slot {slot}: {name} refused its saved tone ({e}); it loads afresh, at its defaults");
                Some(Restore::Refused)
            }
        },
        Err(e) => {
            log::warn!("[plugin_host] engine slot {slot}: {name}'s saved tone could not be read ({e}); it loads with its defaults");
            Some(Restore::Unreadable)
        }
    };
    tone.settle();
    if restore.is_some_and(Restore::failed) {
        tone.keep_stored();
    }
    restore
}

/// Owner thread: save the tone now (`ToneKeeper::save`, `take` being the format's state getter) for
/// `why`, and log the outcome. Returns what the save did for a caller that asked for it.
pub(super) fn keep_tone(
    tone: &mut ToneKeeper,
    slot: usize,
    why: &str,
    name: &str,
    take: impl FnOnce() -> Result<Option<Vec<u8>>, String>,
) -> Result<Saved, String> {
    let t = Instant::now();
    match tone.save(name, take) {
        Ok(saved) => {
            match saved.not_stored {
                None => log::info!("[plugin_host] engine slot {slot}: tone saved ({why}): {} bytes in {} ms", saved.bytes.len(), t.elapsed().as_millis()),
                Some(reason) => log::info!("[plugin_host] engine slot {slot}: tone taken ({why}), not stored: {reason}"),
            }
            Ok(saved)
        }
        Err(e) => {
            log::error!("[plugin_host] engine slot {slot}: saving the tone ({why}) failed: {e}");
            Err(e)
        }
    }
}

/// What a format's load made, for the owner loop to install and report.
pub(super) struct Loaded<P: OwnedPlugin> {
    pub(super) plugin: P,
    pub(super) unit: Box<P::Unit>,
    pub(super) name: String,
    /// What the load did with the stored tone.
    pub(super) tone: Option<Restore>,
}

/// What a format's load may use: the unit's slot (for the log) and the engine's terms, the unit's ends and the
/// tone it restores.
pub(super) struct Setup<'a> {
    pub(super) slot: usize,
    pub(super) terms: Terms,
    pub(super) params: Consumer<ParamEvent>,
    pub(super) params_tx: Arc<Mutex<Producer<ParamEvent>>>,
    pub(super) sink: &'a EventSink,
    pub(super) editor_parent: usize,
    pub(super) faults: Arc<AtomicU32>,
    pub(super) tone: &'a mut ToneKeeper,
}

/// Whether a plugin's editor is open, and whether it is a host window this thread pumps.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Editor {
    Closed,
    /// A CLAP plugin's own floating window, pumped by the plugin.
    Floating,
    Hosted,
}

/// What one turn found the plugin reported (`OwnedPlugin::turn`).
#[derive(Default)]
pub(super) struct Reported {
    /// Its parameters changed behind the host's back: list them again.
    pub(super) relist: bool,
    /// Its state changed: a tone to save.
    pub(super) changed: bool,
}

/// A loaded plugin as the owner loop (`unit_owner::serve_unit`) drives it, every call on its owner thread: what
/// differs between CLAP, VST3 and VST2. Everything else (the install and the report, the loop, the
/// requests, the tone, the ordered teardown) is the loop's, once.
pub(super) trait OwnedPlugin {
    /// The unit it installs into the engine.
    type Unit: UnitProcessor + 'static;
    /// The format's name in the log.
    const FORMAT: &'static str;
    /// A restart the plugin asked for since the last call, as the log names it.
    fn take_restart(&mut self) -> Option<String>;
    /// After a withdrawal, an eviction or a plugin-asked restart: deactivate what the unit holds and
    /// activate again at `terms` (`generation` is not the plugin's business), handing the unit back re-armed
    /// for them, for the owner to submit. A `rate` of 0 is no device: refused. On failure the
    /// unit comes back with why, and the plugin is left inactive (VST2: suspended).
    fn reactivate(&mut self, unit: Box<Self::Unit>, terms: Terms) -> Result<Box<Self::Unit>, (Box<Self::Unit>, String)>;
    /// Whether what the plugin declared no longer holds and a restart has yet to read it again: a VST2 then
    /// lists no parameter and gives no state, so a request waits for that restart, within a bound.
    fn between_layouts(&self) -> bool {
        false
    }
    /// The turn's plugin side, before the requests: deliver what the plugin asked for, and tell
    /// `sink` the parameters its own editor moved.
    fn turn(&mut self, sink: &EventSink) -> Reported;
    /// After the turn's message pump: serve an open editor. True when the player closed it (it is
    /// closed by then).
    fn idle(&mut self) -> bool;
    fn params(&mut self) -> Result<Vec<ParamDesc>, String>;
    /// Its state, for its tone: `Ok(None)` when it keeps none.
    fn state(&mut self) -> Result<Option<Vec<u8>>, String>;
    fn editor(&self) -> Editor;
    fn editor_open(&mut self) -> Result<(), String>;
    fn editor_close(&mut self);
    /// A host-set parameter the unit got through the ring, for a VST3 edit controller.
    fn set_param_normalized(&mut self, _id: u32, _value: f64) {}
    /// The unit is out of the engine: what the plugin does before the unload's tone save (VST2 stops
    /// and suspends, so its state is read from a plugin that no longer runs).
    fn quiesce(&mut self) {}
    /// The unit is out of the engine, or never was in it: tear down in the format's order.
    fn release(self, unit: Option<Box<Self::Unit>>);
}

/// A unit the engine handed back: a `UnitHost` hands back only what its own install put in. The
/// engine stops a unit before it leaves; stopping again is a no-op, and covers one that did not.
pub(super) fn own<U: UnitProcessor + 'static>(unit: Box<dyn UnitProcessor>) -> Box<U> {
    let mut unit = unit
        .into_any()
        .downcast::<U>()
        .unwrap_or_else(|_| panic!("the engine hands back the unit its owner installed"));
    unit.stop();
    unit
}

/// Test-only: the engine-mode tests run one at a time. Each builds whole engines (every page
/// touched) and a device thread; many at once starved the (since deleted) restart tests' reader
/// threads on a loaded machine.
#[cfg(test)]
pub(crate) fn one_engine_test_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Test-only: the allocations `f` makes on this thread under the RT alloc guard.
#[cfg(all(test, windows, debug_assertions))]
pub(super) fn rt_allocations(mut f: impl FnMut()) -> u64 {
    use super::super::rt_alloc::{allocations, guard};
    let before = allocations();
    {
        let _guard = guard();
        f();
    }
    allocations() - before
}
