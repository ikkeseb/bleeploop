//! OWNS: the chain commands (E2, `docs/unit-contract.md` §2): the `chain_*` Tauri commands the UI's
//! `ChainHost` calls (`src/platform/host.ts`), the per-slot call order, the built-in and plugin unit
//! owners, the run exclusion with legacy plugin slots, shutdown teardown, plugin adds, reload, editor
//! affinity, params, tone tokens, and `chain:*` window events. JSON arguments are camelCase; every
//! command that can wait runs on `spawn_blocking`.
//!
//! The epoch (`host_init`'s `frontendEpoch`) is checked at entry: a call from a replaced document is
//! refused; a call already running finishes and its unit stays (the units are the host's, and the new
//! document reads them from the reset frame). `plugin:*`, `plugin_*` and `host_init` are untouched:
//! chain units emit `chain:*` only.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{
    AtomicBool,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lf_engine::{InstallToken, SeatRefusal, UnitId, UnitKind, SLOT_COUNT};
use lf_rig::{AddFail, AddOk, AddState, Retry};
use serde::Serialize;
use tauri::Emitter;

use super::builtins::Builtins;
use super::chain::{PlateState, PluginRef, UnitSpec};
use super::mode::{engine, EngineApp};
use super::plugins::EngineSlot;
use super::unit_host::{
    self, Activated, At, Back, BuiltinFactory, HostMint, Op, OpState, Removal, Spec, SubmitError, Unit, UnitHost,
};
use super::EngineHost;
use crate::host::engine_slot::{EngineSlotEvent, EventSink, PluginFormat};
use crate::host::tone::{Saved, ToneBinding, ToneKey, ToneStore, ToneTokens};
use crate::host::unit_owner::{self, Answer, ExitLatch, FailClass, LoadFail, UnitOwner};
use crate::host::{ParamDesc, PluginHostState};

/// The plugin scan JACK's adds read: `paths` in, the bundles found (`mode::scan_in` in the app, a list in a test).
#[cfg(target_os = "linux")]
pub(crate) type Scan = Box<dyn Fn(&[String]) -> Result<Vec<crate::host::PluginDescriptor>, String> + Send + Sync>;

// The tests run on the Windows device fake (`engine_io::test_rig`).
#[cfg(all(test, windows))]
#[path = "chain_cmds_tests.rs"]
pub(crate) mod tests;

/// How often a built-in unit's owner thread polls its mailbox and pending install op.
const BUILTIN_POLL: Duration = Duration::from_millis(20);

/// How long a built-in add waits for its owner thread's first answer (`Seated`, `Waiting`, or `Err`).
const BUILTIN_ADD_TIMEOUT: Duration = Duration::from_secs(15);

/// Bound for an initial built-in submit retrying `Stale`/`Reloading`/`Behind` before failing cleanly,
/// while its caller still waits for the first answer, counted from where that wait starts; strictly
/// below `BUILTIN_ADD_TIMEOUT` so the owner always exits and answers before the caller releases order.
/// Judged under the port's lock at every push, the first included (`UnitHost::submit_before`), so no
/// install of a first answer still owed enters after it.
const BUILTIN_INITIAL_SUBMIT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a failed built-in add waits for its owner's exit latch before it answers (D5): the owner's
/// failure answer is its last act, so it ends at once. Never an unbounded join under the slot's order
/// lock: a thread's end can wait on the process's loader lock (`DLL_THREAD_DETACH`), which a plugin
/// hanging in its `DllMain` holds.
const BUILTIN_EXIT_WAIT: Duration = Duration::from_millis(200);

/// Bound for stopping/joining a late entry that finished opening after `join_all` already completed.
const LATE_JOIN_TIMEOUT: Duration = Duration::from_secs(2);

/// Unheld wait bound for `chain_remove` and `chain_move` (mirrors `host::engine_slot::REMOVE_TIMEOUT`).
const REMOVE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 10 } else { 2 });

/// How long an add waits for a leaving instance of the same plugin file ([`Chains::wait_departing`]).
const DEPART_WAIT: Duration = Duration::from_secs(2);

/// How long a recall waits for the owners of the units it took out ([`Chains::wait_departed`]): longer than
/// an add, since an old unit can come back only once its owner has let go of its id.
const RECALL_DEPART_WAIT: Duration = Duration::from_secs(10);

/// Unheld wait bound for a waiting `chain_reload` to settle after the slot is no longer held.
const RELOAD_WAIT_TIMEOUT: Duration = Duration::from_secs(15);

/// Combined wait budget for all in-flight chain unit removals during app shutdown.
const SHUTDOWN_UNLOAD_TIMEOUT: Duration = Duration::from_secs(2);

/// Bound for a stopping built-in owner to collect a unit box already on its way back from the engine
/// before declaring it abandoned (matches production `REMOVE_TIMEOUT`).
const BUILTIN_STOP_RETURN_TIMEOUT: Duration = Duration::from_secs(2);

/// The window event a unit's editor sends when the player closed it by its own close, or it went with
/// its unit.
pub(crate) const EDITOR_CLOSED: &str = "chain:editor-closed";

/// The window event a unit's plugin editor sends when a parameter moves.
pub(crate) const PARAM_CHANGED: &str = "chain:param-changed";

/// The window event a unit's plugin sends when its parameter list/values changed wholesale.
pub(crate) const PARAMS_CHANGED: &str = "chain:params-changed";

/// The window event a unit sends when its load could not restore the plugin's stored settings.
pub(crate) const TONE_FAILED: &str = "chain:tone-failed";

/// Pure mapping from an owner's [`EngineSlotEvent`] to its `chain:*` window event name and payload.
pub(crate) fn chain_event(unit: UnitId, event: EngineSlotEvent) -> (&'static str, serde_json::Value) {
    match event {
        EngineSlotEvent::EditorClosed => (EDITOR_CLOSED, serde_json::json!({ "unit": unit })),
        EngineSlotEvent::ParamChanged { id, value } => {
            (PARAM_CHANGED, serde_json::json!({ "unit": unit, "id": id, "value": value }))
        }
        EngineSlotEvent::ParamsChanged => (PARAMS_CHANGED, serde_json::json!({ "unit": unit })),
        EngineSlotEvent::ToneFailed { name } => (TONE_FAILED, serde_json::json!({ "unit": unit, "name": name })),
    }
}

/// Opener seam for loading a plugin unit: `unit_owner::load_unit` in production (its failure typed,
/// [`LoadFail`]), a fake in tests (a plain reason reads as `LoadFail`'s `From<String>` says).
pub(crate) type Open<'a, E = LoadFail> = &'a dyn Fn(
    PluginFormat,
    &PluginRef,
    UnitHost,
    EventSink,
    Option<ToneBinding>,
) -> Result<(UnitOwner, Answer), E>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AffinityState {
    Owned,
    Orphaned,
    Unordered,
}

struct AffinityEntry {
    inst: u64,
    unit: UnitId,
    state: AffinityState,
}

/// Per-plugin-file editor affinity table (D29, unit contract §1), slot-blind.
///
/// The first load of a path no instance holds owns its editor; a second load while the owner's load
/// is still in flight makes the entry `unordered`; the owner going while other instances still hold
/// the module makes it `orphaned`; the last holder releasing deletes the entry so the next load owns
/// it afresh; a `leak`ed holder (e.g. a setup timeout whose owner thread stayed running) never
/// releases.
#[derive(Default)]
pub(crate) struct Affinity {
    next_inst: u64,
    entries: BTreeMap<String, AffinityEntry>,
    holders: BTreeMap<String, BTreeSet<u64>>,
    loading: BTreeSet<u64>,
    leaked: BTreeSet<u64>,
}

impl Affinity {
    pub(crate) fn claim(&mut self, path: &str) -> u64 {
        self.next_inst += 1;
        let inst = self.next_inst;
        if let Some(entry) = self.entries.get_mut(path) {
            if entry.state == AffinityState::Owned && self.loading.contains(&entry.inst) {
                entry.state = AffinityState::Unordered;
            }
        } else {
            self.entries.insert(
                path.to_string(),
                AffinityEntry { inst, unit: 0, state: AffinityState::Owned },
            );
        }
        self.holders.entry(path.to_string()).or_default().insert(inst);
        self.loading.insert(inst);
        inst
    }

    pub(crate) fn landed(&mut self, inst: u64, path: &str, unit: UnitId) {
        self.loading.remove(&inst);
        if let Some(entry) = self.entries.get_mut(path) {
            if entry.inst == inst {
                entry.unit = unit;
            }
        }
    }

    pub(crate) fn release(&mut self, inst: u64, path: &str) {
        if self.leaked.contains(&inst) {
            return;
        }
        self.loading.remove(&inst);
        let empty = match self.holders.get_mut(path) {
            Some(holding) => {
                holding.remove(&inst);
                holding.is_empty()
            }
            None => true,
        };
        if empty {
            self.holders.remove(path);
            self.entries.remove(path);
        } else if let Some(entry) = self.entries.get_mut(path) {
            if entry.inst == inst && entry.state == AffinityState::Owned {
                entry.state = AffinityState::Orphaned;
            }
        }
    }

    pub(crate) fn leak(&mut self, inst: u64, path: &str) {
        self.leaked.insert(inst);
        self.holders.entry(path.to_string()).or_default().insert(inst);
        if self.entries.get(path).is_some_and(|e| e.inst != inst) {
            self.loading.remove(&inst);
        }
    }

    pub(crate) fn check(&self, path: &str, inst: u64) -> Result<(), String> {
        let Some(entry) = self.entries.get(path) else {
            return Ok(());
        };
        match entry.state {
            AffinityState::Orphaned => Err(format!(
                "the editor is bound to unit {}'s previous load",
                entry.unit
            )),
            AffinityState::Unordered => Err(
                "the editor belongs to an unknown unit (two loaded it at once)".to_string(),
            ),
            AffinityState::Owned if entry.inst != inst => {
                Err(format!("the editor belongs to unit {}", entry.unit))
            }
            AffinityState::Owned => Ok(()),
        }
    }

    #[cfg(test)]
    pub(crate) fn is_held(&self, path: &str) -> bool {
        self.holders.get(path).is_some_and(|h| !h.is_empty())
    }
}

/// Whether `plugin`'s file binds its editor to one instance's window thread, as [`Affinity`] assumes of a
/// plugin it knows nothing of (JUCE does). BleepLoop Amp does not: each of its editors has an X connection of
/// its own on its owner's thread, and nothing in the module outlives or outranks an instance
/// (`crates/lf-amp-clap/src/gui`). The one exemption, so a sound that keeps the amp can load beside it.
pub(crate) fn binds_window(plugin: &PluginRef) -> bool {
    !(cfg!(target_os = "linux") && plugin.format == "clap" && plugin.id == "dev.bleeploop.amp")
}

/// `chain_add`'s answer: the engine took the install, or holds it until a take ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Added {
    Seated,
    Waiting,
}

/// `chain_reload`'s answer: a fresh instance seated, the unit moved on since `since` (nothing done),
/// or the load failed (the old instance stays).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Reloaded {
    Reloaded,
    Moved,
    Failed,
}

/// `chain_tone_import`'s answer: the token a matching unit's reload passes (`None`: no unit matched,
/// and the bytes became the slot's file), the plugin's name, and the units the tone may go to: its own
/// unit if seated with that identity, in either slot; then the import slot's other seated units of that
/// identity, in chain order.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ChainToneImport {
    pub token: Option<u32>,
    pub name: String,
    pub matches: Vec<UnitId>,
}

/// One registered chain unit: its slot, row install token, and owner thread handle.
struct Entry {
    slot: usize,
    token: InstallToken,
    owner: Owner,
}

/// A plugin unit's registered owner and its editor-affinity identity.
struct PluginOwner {
    plugin: PluginRef,
    inst: u64,
    owner: UnitOwner,
}

/// A chain unit's owner (built-in or native plugin).
enum Owner {
    Builtin(BuiltinOwner),
    Plugin(PluginOwner),
}

impl Owner {
    fn is_finished(&self) -> bool {
        match self {
            Owner::Builtin(b) => b.is_finished(),
            Owner::Plugin(p) => p.owner.is_finished(),
        }
    }

    fn request_stop(&self) {
        match self {
            Owner::Builtin(b) => b.request_stop(),
            Owner::Plugin(p) => p.owner.request_stop(),
        }
    }

    fn join(&self) {
        match self {
            Owner::Builtin(b) => b.join(),
            Owner::Plugin(p) => {
                if let Err(e) = p.owner.join() {
                    log::error!("[chain_cmds] plugin unit {} stop: {e}", p.plugin.id);
                }
            }
        }
    }

    /// The plugin file's affinity instance, with the owner's exit latch that decides its end
    /// ([`Chains::settle_affinity`]).
    fn affinity_handle(&self) -> Option<(u64, String, ExitLatch)> {
        match self {
            Owner::Builtin(_) => None,
            Owner::Plugin(p) => Some((p.inst, p.plugin.path.clone(), p.owner.exit_latch().clone())),
        }
    }
}

/// A reload candidate held aside while waiting for a take to end (or after an `Unanswered`/timed-out
/// wait), to be swapped into `registry` on promotion or retired to `gone` on failure.
struct PendingReload {
    unit: UnitId,
    slot: usize,
    old_token: InstallToken,
    candidate_token: InstallToken,
    start_gen: u64,
    plugin: PluginRef,
    inst: u64,
    owner: UnitOwner,
    /// Its `reload` call still waits on it (`Answer::Waiting`) and reads its outcome itself: a sweep that
    /// retires it first leaves the refusal's cause to that call (`Table::forget_reload_refusal`).
    waiter: bool,
}

struct BuiltinOwner {
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<()>, Condvar)>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl BuiltinOwner {
    fn is_finished(&self) -> bool {
        let join = self.join.lock().unwrap_or_else(|e| e.into_inner());
        join.as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn request_stop(&self) {
        self.stop.store(true, Release);
        let _g = self.wake.0.lock().unwrap_or_else(|e| e.into_inner());
        self.wake.1.notify_all();
    }

    fn join(&self) {
        let handle = self.join.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

impl Drop for BuiltinOwner {
    fn drop(&mut self) {
        self.request_stop();
        self.join();
    }
}

/// Compile-time guarantee that `Entry`, `Owner` and `Chains` stay `Send + Sync`.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Entry>();
    assert_send_sync::<Owner>();
    assert_send_sync::<Chains>();
};

/// [`Chains::forget_files`]'s answer (the restore's `RestoreHost::forget`, which re-exports it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Forgot {
    /// The files are out of the automatic restore path (or there were none).
    Cleared,
    /// A unit holds the id (its files are that unit's, and nothing was moved), the host is closing,
    /// or a file could not be moved and is left: the driver asks again at a later turn.
    Held,
}

/// Preserve the bytes for manual recovery without automatically loading a suspect tone again.
/// The rig lock excludes other restores and the caller holds the id reservation.
fn set_aside_tone(dir: &std::path::Path, name: &str) -> std::io::Result<()> {
    let source = dir.join(name);
    if !source.try_exists()? {
        return Ok(());
    }
    let mut target = dir.join(format!("{name}.recovered"));
    let mut n = 0;
    while target.try_exists()? {
        n += 1;
        target = dir.join(format!("{name}.recovered-{n}"));
    }
    std::fs::rename(source, target)
}

/// The tone an added plugin loads with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoadTone {
    /// Its stored tone; the plugin's defaults when there is none or it cannot be restored.
    Stored,
    /// Its stored tone, or the load fails: an old unit a recall puts back.
    Required,
    /// The tone parked under this token, or the add fails.
    Parked(u32),
}

/// A slot one recall has to itself ([`Chains::begin_recall`]), until dropped.
pub(crate) struct RecalledSlot<'a>(&'a AtomicBool);

impl Drop for RecalledSlot<'_> {
    fn drop(&mut self) {
        self.0.store(false, Release);
    }
}

/// Departing owners awaiting instant drop in `sweep` or final stop/join in `join_all`.
#[derive(Default)]
struct GoneState {
    entries: Vec<Arc<Entry>>,
    /// True once `join_all` has drained all tables (after `host.shutdown()`).
    joined: bool,
}

/// The chain host's per-app state: built-in factory, live unit registry, departing owners, waiting
/// reload candidates, per-slot call serialization, editor affinity, parked tone tokens, and shutdown
/// latch.
pub(crate) struct Chains {
    factory: Arc<dyn BuiltinFactory>,
    /// The scan a player's plugin must be in on JACK ([`Chains::admits`]); `None` only in tests, whose
    /// fakes are in none.
    #[cfg(target_os = "linux")]
    scan: Option<Scan>,
    registry: Mutex<BTreeMap<UnitId, Arc<Entry>>>,
    gone: Mutex<GoneState>,
    pending_reloads: Mutex<Vec<PendingReload>>,
    order: [Mutex<()>; SLOT_COUNT],
    /// A recall (`rig/recall.rs`) has the slot: it holds no lock across its waits, so the player's add,
    /// removal, move and reload there are refused until it ends. Set and read under `order[slot]`.
    recalled: [AtomicBool; SLOT_COUNT],
    /// Serializes cross-slot `host.unit` reservations against `remove`/`move` slot verification so a
    /// freed id cannot move to the other slot between slot lookup and mutation.
    /// Lock order: `order[slot]` -> `id_guard` -> `slots` -> `host.core.ports` -> `host.core.state`;
    /// separately `registry` -> `pending_reloads` -> `gone` -> `host.core.state` (leaf) / `affinity` (leaf).
    id_guard: Mutex<()>,
    affinity: Mutex<Affinity>,
    tokens: Mutex<ToneTokens>,
    /// The exit latch of every load attempt an add minted, by its install token, registered at the
    /// mint (`exited`) and kept once set (one entry per add). A leaf lock.
    exits: Mutex<BTreeMap<InstallToken, ExitLatch>>,
    /// The error kind last logged for each tone file a forget left (`forget_files`): the restore asks
    /// again each turn, so a lasting failure is logged once per kind, not every ~100 ms. A leaf lock.
    forget_left: Mutex<BTreeMap<String, std::io::ErrorKind>>,
    closing: AtomicBool,
    #[cfg(test)]
    fail_next_spawn: AtomicBool,
    #[cfg(test)]
    fail_next_late_drop_spawn: AtomicBool,
    #[cfg(test)]
    before_register_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Test-only: run on the adding thread with the attempt's token right after its mint, before its
    /// latch is registered.
    #[cfg(test)]
    after_mint_hook: Mutex<Option<Box<dyn FnOnce(InstallToken) + Send>>>,
    /// Test-only: run at every turn of the next built-in owner's loop.
    #[cfg(test)]
    builtin_turn_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Test-only: run on the next built-in owner's thread after its serving ended, before the thread does.
    #[cfg(test)]
    builtin_end_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    before_reload_poll_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    after_retire_remove_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    after_take_pending_reload_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    after_slot_lookup_hook: Mutex<Option<Arc<dyn Fn(usize) + Send + Sync>>>,
}

impl Chains {
    /// Production state: built-ins from `lf_engine::units` ([`Builtins`]).
    pub(crate) fn new() -> Self {
        Self::with_factory(Arc::new(Builtins))
    }

    /// Built-ins from `factory` (the tests' fakes).
    pub(crate) fn with_factory(factory: Arc<dyn BuiltinFactory>) -> Self {
        Chains {
            factory,
            #[cfg(target_os = "linux")]
            scan: None,
            registry: Mutex::new(BTreeMap::new()),
            gone: Mutex::new(GoneState::default()),
            pending_reloads: Mutex::new(Vec::new()),
            order: std::array::from_fn(|_| Mutex::new(())),
            recalled: std::array::from_fn(|_| AtomicBool::new(false)),
            id_guard: Mutex::new(()),
            affinity: Mutex::new(Affinity::default()),
            tokens: Mutex::new(ToneTokens::default()),
            exits: Mutex::new(BTreeMap::new()),
            forget_left: Mutex::new(BTreeMap::new()),
            closing: AtomicBool::new(false),
            #[cfg(test)]
            fail_next_spawn: AtomicBool::new(false),
            #[cfg(test)]
            fail_next_late_drop_spawn: AtomicBool::new(false),
            #[cfg(test)]
            before_register_hook: Mutex::new(None),
            #[cfg(test)]
            after_mint_hook: Mutex::new(None),
            #[cfg(test)]
            builtin_turn_hook: Mutex::new(None),
            #[cfg(test)]
            builtin_end_hook: Mutex::new(None),
            #[cfg(test)]
            before_reload_poll_hook: Mutex::new(None),
            #[cfg(test)]
            after_retire_remove_hook: Mutex::new(None),
            #[cfg(test)]
            after_take_pending_reload_hook: Mutex::new(None),
            #[cfg(test)]
            after_slot_lookup_hook: Mutex::new(None),
        }
    }

    /// Resolve any reload candidates held aside, move finished registry entries into `gone`, drop
    /// finished `gone` entries whose last `Arc` lives here (instant join), and settle their editor
    /// affinity instances once their owner threads have ended ([`Self::settle_affinity`]).
    fn sweep(&self, host: Option<&EngineHost>) {
        if let Some(host) = host {
            let checks: Vec<(usize, UnitId, InstallToken, InstallToken, u64, u64)> = {
                let pending = self.pending_reloads.lock().unwrap_or_else(|e| e.into_inner());
                pending
                    .iter()
                    .map(|c| (c.slot, c.unit, c.old_token, c.candidate_token, c.start_gen, c.inst))
                    .collect()
            };
            for (slot, unit, old_token, candidate_token, start_gen, inst) in checks {
                match reload_outcome(host, unit, old_token, candidate_token, start_gen) {
                    ReloadOutcome::Standing => {}
                    ReloadOutcome::Reloaded => {
                        let _ = self.promote_pending_reload(host, unit, inst, candidate_token);
                    }
                    ReloadOutcome::Failed { why, .. } => {
                        if let Some(waiter) = self.retire_pending_reload(inst) {
                            log::warn!("[chain_cmds] slot {slot} unit {unit} reload failed: {why}");
                            if !waiter {
                                forget_reload_refusal(host, candidate_token);
                            }
                        }
                    }
                }
            }
        }
        let mut drop_now = Vec::new();
        {
            let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
            let finished: Vec<UnitId> = reg
                .iter()
                .filter_map(|(&id, entry)| entry.owner.is_finished().then_some(id))
                .collect();
            for id in finished {
                if let Some(entry) = reg.remove(&id) {
                    gone.entries.push(entry);
                }
            }
            let mut i = 0;
            while i < gone.entries.len() {
                if gone.entries[i].owner.is_finished() && Arc::strong_count(&gone.entries[i]) == 1 {
                    drop_now.push(gone.entries.swap_remove(i));
                } else {
                    i += 1;
                }
            }
        }
        let settle_after: Vec<(u64, String, ExitLatch)> = drop_now
            .iter()
            .filter_map(|entry| entry.owner.affinity_handle())
            .collect();
        drop(drop_now);
        self.settle_affinity(settle_after);
    }

    /// Wait, at most `within`, until every unit that left its chain and that `named` picks has ended;
    /// whether they did. A removal answers when the engine let go of the unit, while its owner still saves
    /// the tone and tears the plugin down. A load begun before that reads the slot's tone from before the
    /// last edit, and never owns the file's editor ([`Affinity`]); an add under the same id is refused.
    /// Takes no lock across the wait; call it before the slot's order lock.
    fn wait_departing(&self, host: &EngineHost, within: Duration, named: impl Fn(&Entry) -> bool) -> bool {
        let deadline = Instant::now() + within;
        loop {
            self.sweep(Some(host));
            if !self.gone.lock().unwrap_or_else(|e| e.into_inner()).entries.iter().any(|e| named(e)) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Wait until the owners of the installs a recall took out ([`Self::taken_out`]'s tokens) have ended,
    /// their tones saved. A plugin stuck in its teardown costs [`RECALL_DEPART_WAIT`]; the recall goes on,
    /// though not to load that file again ([`Self::add_plugin`]).
    pub(crate) fn wait_departed(&self, host: &EngineHost, taken: &[InstallToken]) {
        if !self.wait_departing(host, RECALL_DEPART_WAIT, |e| taken.contains(&e.token)) {
            log::warn!("[chain_cmds] a unit a recall took out is still closing after {} s; the recall goes on", RECALL_DEPART_WAIT.as_secs());
        }
    }

    /// Give `slot` to one recall until the answer drops: refused while another has it. Waits for an add or
    /// a removal under way there (its order lock).
    pub(crate) fn begin_recall(&self, slot: usize) -> Result<RecalledSlot<'_>, String> {
        let _order = self.order[slot].lock().unwrap_or_else(|e| e.into_inner());
        self.not_recalled(slot)?;
        self.recalled[slot].store(true, Release);
        Ok(RecalledSlot(&self.recalled[slot]))
    }

    /// Refuse the player's edit of a slot a recall has. Under `order[slot]`.
    fn not_recalled(&self, slot: usize) -> Result<(), String> {
        if self.recalled[slot].load(Acquire) {
            return Err("a sound is loading in this slot; try again in a moment".to_string());
        }
        Ok(())
    }

    /// The production state on JACK: a player's plugin must be in `scan`.
    #[cfg(target_os = "linux")]
    pub(crate) fn with_scan(self, scan: Scan) -> Self {
        Chains { scan: Some(scan), ..self }
    }

    /// Whether this host can seat a unit of `spec` at all, asked before a recall changes anything. On JACK a
    /// plugin must also be one the scan reads at its path now (from its cache where the binary is unchanged,
    /// else in a scan child), of any role: no foreign code runs in the app for a bundle no scan child loaded
    /// first. The rig's restore adds past this ([`Self::add_as_host`]): it scans for itself.
    pub(crate) fn admits(&self, spec: &UnitSpec) -> Result<(), String> {
        let Some(plugin) = &spec.plugin else { return Ok(()) };
        check_plugin_format(plugin)?;
        #[cfg(target_os = "linux")]
        if let Some(scan) = &self.scan {
            let found = scan(std::slice::from_ref(&plugin.path))?;
            if !found.iter().any(|p| p.path == plugin.path && p.format == plugin.format && p.id == plugin.id) {
                return Err("the plugin is not in this launch's plugin scan".to_string());
            }
        }
        Ok(())
    }

    /// Whether a tone of `plugin` is parked under `token`.
    pub(crate) fn tone_parked(&self, token: u32, plugin: &PluginRef) -> bool {
        self.tokens.lock().unwrap_or_else(|e| e.into_inner()).holds(token, plugin)
    }

    /// End the affinity instances of owners that were joined: released where the owner's latch set, leaked
    /// where it left its unit in the engine ([`ExitLatch::abandon`]): its plugin stays loaded and may still
    /// process, so the next instance of that file must not take its editor.
    fn settle_affinity(&self, joined: Vec<(u64, String, ExitLatch)>) {
        if joined.is_empty() {
            return;
        }
        let mut aff = self.affinity.lock().unwrap_or_else(|e| e.into_inner());
        for (inst, path, exit) in joined {
            if exit.is_set() {
                aff.release(inst, &path);
            } else {
                aff.leak(inst, &path);
            }
        }
    }

    /// Hand `entry` to `gone` while holding `gone` (and any source table lock in
    /// `registry -> pending_reloads -> gone` order). If `join_all` already completed, returns
    /// `Some(entry)` so the caller drops all table locks and any slot `order` mutex before calling
    /// [`Self::dispose_late_entry`].
    fn push_gone_locked(gone: &mut GoneState, entry: Arc<Entry>) -> Option<Arc<Entry>> {
        if gone.joined {
            Some(entry)
        } else {
            gone.entries.push(entry);
            None
        }
    }

    /// Stop and drop an entry that arrived after `join_all` already ran. Never called while holding
    /// table locks or a slot's `order` mutex; bounds the wait so a command thread never joins
    /// without a deadline, and leaks the entry rather than dropping it on the caller if spawning
    /// `lf-chain-late-drop` fails.
    fn dispose_late_entry(&self, entry: Arc<Entry>) {
        let aff_handle = entry.owner.affinity_handle();
        entry.owner.request_stop();
        let (entry_tx, entry_rx) = std::sync::mpsc::sync_channel::<Arc<Entry>>(1);
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let task = move || {
            if let Ok(entry) = entry_rx.recv() {
                entry.owner.join();
                drop(entry);
            }
            let _ = done_tx.try_send(());
        };
        #[cfg(test)]
        let spawned = if self.fail_next_late_drop_spawn.swap(false, Acquire) {
            Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "injected late-drop spawn failure"))
        } else {
            std::thread::Builder::new()
                .name("lf-chain-late-drop".to_string())
                .spawn(task)
        };
        #[cfg(not(test))]
        let spawned = std::thread::Builder::new()
            .name("lf-chain-late-drop".to_string())
            .spawn(task);
        let finished = match spawned {
            Ok(_) => match entry_tx.send(entry) {
                Ok(()) => done_rx.recv_timeout(LATE_JOIN_TIMEOUT).is_ok(),
                Err(std::sync::mpsc::SendError(entry)) => {
                    log::error!(
                        "[chain_cmds] lf-chain-late-drop exited before taking slot {} entry; leaking it",
                        entry.slot
                    );
                    std::mem::forget(entry);
                    false
                }
            },
            Err(e) => {
                log::error!(
                    "[chain_cmds] could not spawn lf-chain-late-drop for slot {} entry: {e}; leaking it",
                    entry.slot
                );
                std::mem::forget(entry);
                false
            }
        };
        if let Some((inst, path, exit)) = aff_handle {
            if finished {
                self.settle_affinity(vec![(inst, path, exit)]);
            } else {
                self.affinity.lock().unwrap_or_else(|e| e.into_inner()).leak(inst, &path);
            }
        }
    }

    /// Move reload candidate `inst` from `pending_reloads` into `registry` (or into `gone` if
    /// closing or superseded), holding `registry -> pending_reloads -> gone` throughout so neither
    /// `join_all` nor a waiting `reload()` can observe an entry outside the tables. Returns `true`
    /// only when promotion did not install `new_token` (closing, superseded or retired before promotion).
    /// A candidate no call waits on has no reader after this: its record goes (`forget_reload_refusal`).
    fn promote_pending_reload(&self, host: &EngineHost, unit: UnitId, inst: u64, new_token: InstallToken) -> bool {
        let (late_entry, aborted, unwaited) = {
            let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            let mut pending = self.pending_reloads.lock().unwrap_or_else(|e| e.into_inner());
            let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
            let Some(pos) = pending.iter().position(|c| c.inst == inst) else {
                // Another caller already moved the candidate: it landed only if the registry holds it
                // (a sweep that promoted it); a candidate retired meanwhile (a removal, a rebuild,
                // shutdown) never reached the registry, so the reload did not land.
                return !reg.get(&unit).is_some_and(|e| e.token == new_token);
            };
            let cand = pending.swap_remove(pos);
            let unwaited = !cand.waiter;
            #[cfg(test)]
            if let Some(hook) = self.after_take_pending_reload_hook.lock().unwrap_or_else(|e| e.into_inner()).take() {
                hook();
            }
            let entry = Arc::new(Entry {
                slot: cand.slot,
                token: new_token,
                owner: Owner::Plugin(PluginOwner {
                    plugin: cand.plugin,
                    inst: cand.inst,
                    owner: cand.owner,
                }),
            });
            if self.closing.load(Acquire) {
                (Self::push_gone_locked(&mut gone, entry), true, unwaited)
            } else if reg.get(&cand.unit).is_some_and(|e| e.token != cand.old_token) {
                // Another load already replaced `old_token`: retire this candidate rather than clobbering it.
                (Self::push_gone_locked(&mut gone, entry), true, unwaited)
            } else if let Some(old_entry) = reg.insert(cand.unit, entry) {
                (Self::push_gone_locked(&mut gone, old_entry), false, unwaited)
            } else {
                (None, false, unwaited)
            }
        };
        if unwaited {
            forget_reload_refusal(host, new_token);
        }
        if let Some(late) = late_entry {
            self.dispose_late_entry(late);
        }
        aborted
    }

    /// Retire pending reload `inst` to `gone`: `Some(waiter)` (whether its call still waits on it, see
    /// [`PendingReload::waiter`]) if this call took it, `None` if another already had.
    fn retire_pending_reload(&self, inst: u64) -> Option<bool> {
        let (retired, late_entry) = {
            let mut pending = self.pending_reloads.lock().unwrap_or_else(|e| e.into_inner());
            let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
            let Some(pos) = pending.iter().position(|c| c.inst == inst) else {
                return None;
            };
            let cand = pending.swap_remove(pos);
            let waiter = cand.waiter;
            let entry = Arc::new(Entry {
                slot: cand.slot,
                token: 0,
                owner: Owner::Plugin(PluginOwner {
                    plugin: cand.plugin,
                    inst: cand.inst,
                    owner: cand.owner,
                }),
            });
            (Some(waiter), Self::push_gone_locked(&mut gone, entry))
        };
        if let Some(late) = late_entry {
            self.dispose_late_entry(late);
        }
        retired
    }

    /// The `reload` call waiting on pending reload `inst` stops waiting with it still standing: a sweep
    /// reads its outcome from now on. False if a sweep already took it (and left its cause to this call).
    fn leave_pending_reload_to_sweep(&self, inst: u64) -> bool {
        let mut pending = self.pending_reloads.lock().unwrap_or_else(|e| e.into_inner());
        match pending.iter_mut().find(|c| c.inst == inst) {
            Some(cand) => {
                cand.waiter = false;
                true
            }
            None => false,
        }
    }

    /// Move `unit`'s registry entry to `gone` if it still matches `token` (or any entry if `None`),
    /// holding `registry -> gone` across the move so `join_all` can never miss it.
    fn retire_to_gone(&self, unit: UnitId, token: Option<InstallToken>) {
        let late_entry = {
            let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
            let matches = reg.get(&unit).is_some_and(|e| token.is_none_or(|t| e.token == t));
            if matches {
                if let Some(entry) = reg.remove(&unit) {
                    #[cfg(test)]
                    if let Some(hook) = self.after_retire_remove_hook.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        hook();
                    }
                    Self::push_gone_locked(&mut gone, entry)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(late) = late_entry {
            self.dispose_late_entry(late);
        }
    }

    /// Add a unit (built-in or plugin) to `slot` at plate index `at`: `chain_add`'s wire over
    /// [`Self::add_unit`], `Added` or the failure's reason.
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
        #[cfg(target_os = "linux")]
        self.admits(&spec)?;
        // After the scan, which may take seconds: the page may have been replaced meanwhile.
        current_document(doc.0, doc.1)?;
        match self.add_unit(host, slots, tones, slot, unit, spec, at, tone_token, sink, open) {
            Ok(AddOk { state: AddState::Waiting, .. }) => Ok(Added::Waiting),
            // `Matched` is the host add's answer (D9), never the player's.
            Ok(AddOk { state: AddState::Seated | AddState::Matched, .. }) => Ok(Added::Seated),
            Err(fail) => Err(fail_why(fail)),
        }
    }

    /// The typed add (D5): what [`Self::add`] answers the player, before its wire. A failure says who
    /// refused it ([`AddFail`]), with the install token `EngineHost::unit` minted for this attempt (none
    /// for a refusal before the mint) and whether the unit's owner had ended at the answer; the owner's
    /// latch stays readable by that token afterwards ([`Self::exited`]). `AddOk.token` is the plate's
    /// `added_by`. No document check: the rig's restore adds through here too (CP3a part 2).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_unit<E: Into<LoadFail>>(
        &self,
        host: &EngineHost,
        slots: &Mutex<[EngineSlot; SLOT_COUNT]>,
        tones: Option<&ToneStore>,
        slot: usize,
        unit: UnitId,
        spec: UnitSpec,
        at: usize,
        tone_token: Option<u32>,
        sink: EventSink,
        open: Open<'_, E>,
    ) -> Result<AddOk, AddFail> {
        self.add_at(host, slots, tones, slot, unit, spec, At::Index(at), None, tone_token.map_or(LoadTone::Stored, LoadTone::Parked), sink, open)
    }

    /// The rig's restore add (D9, `RestoreHost::add`): [`Self::add_unit`] at `place` instead of a plate
    /// index, with no tone token. Under the slot's order lock and the model's `state`, before the mint
    /// (`EngineHost::host_unit`): a live, applied plate of that slot that is the unit (its id, kind and
    /// plugin identity) answers `Matched` with that plate's token, adding nothing; any other plate under
    /// the id refuses (`Host`, no token). Its place resolves under `state` at the mint
    /// (`Model::host_place`), and its install never replaces a source at the slot's head
    /// (`AddFail::SourceTaken`). Refused before the mint once the host is closing, and, with `engine`
    /// (the engine generation the restore's seed barrier passed, D1), while another engine runs
    /// (`Retry::Device`, no token): checked under the slot's order lock, so a rebuild while the add waited
    /// for it mints nothing into an engine that has not taken the seed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_as_host<E: Into<LoadFail>>(
        &self,
        host: &EngineHost,
        slots: &Mutex<[EngineSlot; SLOT_COUNT]>,
        tones: Option<&ToneStore>,
        slot: usize,
        unit: UnitId,
        spec: UnitSpec,
        place: &lf_rig::Place,
        engine: Option<u64>,
        sink: EventSink,
        open: Open<'_, E>,
    ) -> Result<AddOk, AddFail> {
        self.add_at(host, slots, tones, slot, unit, spec, At::Place(place), engine, LoadTone::Stored, sink, open)
    }

    /// A recall's load (`rig/recall.rs`): [`Self::add_unit`] up to where the unit would enter the engine. It
    /// has no plate, and answers `Waiting`, until [`Self::exchange`] seats it or [`Self::unstage`] ends it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stage<E: Into<LoadFail>>(
        &self,
        host: &EngineHost,
        slots: &Mutex<[EngineSlot; SLOT_COUNT]>,
        tones: Option<&ToneStore>,
        slot: usize,
        unit: UnitId,
        spec: UnitSpec,
        load_tone: LoadTone,
        sink: EventSink,
        open: Open<'_, E>,
    ) -> Result<AddOk, AddFail> {
        self.add_at(host, slots, tones, slot, unit, spec, At::Staged, None, load_tone, sink, open)
    }

    /// End those of `ids` that were staged ([`Self::taken_out`]), one the engine refused included.
    pub(crate) fn unstage(&self, host: &EngineHost, ids: &[UnitId]) -> Vec<InstallToken> {
        for &id in ids.iter().filter(|&&id| host.staged(id)) {
            if let Err(why) = host.remove_unit(id) {
                log::warn!("[chain_cmds] prepared unit {id} was not let go: {why}");
            }
        }
        self.taken_out(ids)
    }

    /// A recall's exchange in the slot it has ([`EngineHost::exchange`]).
    pub(crate) fn exchange(&self, host: &EngineHost, slot: usize, into: &[(UnitId, Option<bool>)], gain: f32) -> Result<Option<(Op, Vec<UnitId>)>, String> {
        let _order = self.order[slot].lock().unwrap_or_else(|e| e.into_inner());
        let _id_guard = self.id_guard.lock().unwrap_or_else(|e| e.into_inner());
        host.exchange(slot, into, gain)
    }

    /// The units `ids` have left their chain, or never came to one: answers the owners that end
    /// ([`Self::wait_departed`]).
    pub(crate) fn taken_out(&self, ids: &[UnitId]) -> Vec<InstallToken> {
        let token = |id: &UnitId| lock_registry(&self.registry).get(id).map(|e| e.token);
        let taken: Vec<_> = ids.iter().filter_map(|id| token(id).map(|token| (*id, token))).collect();
        taken.into_iter().map(|(id, token)| { self.retire_to_gone(id, Some(token)); token }).collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn add_at<E: Into<LoadFail>>(
        &self,
        host: &EngineHost,
        slots: &Mutex<[EngineSlot; SLOT_COUNT]>,
        tones: Option<&ToneStore>,
        slot: usize,
        unit: UnitId,
        spec: UnitSpec,
        at: At<'_>,
        engine: Option<u64>,
        load_tone: LoadTone,
        sink: EventSink,
        open: Open<'_, E>,
    ) -> Result<AddOk, AddFail> {
        self.sweep(Some(host));
        let (spec, bypassed) = spec.into_spec().map_err(refused)?;
        match spec {
            Spec::Legacy => Err(refused("legacy unit spec is not valid for chain_add".to_string())),
            Spec::Builtin { kind, params } => {
                self.add_builtin(host, slots, slot, unit, kind, params, at, engine, bypassed)
            }
            Spec::Plugin(plugin) => {
                self.add_plugin(host, slots, tones, slot, unit, plugin, at, engine, bypassed, load_tone, sink, open)
            }
        }
    }

    /// Whether the load attempt that minted `token` has ended (D5, D6): its exit latch
    /// ([`ExitLatch`]), from any thread. Registered unset right after the mint, before any unit code
    /// runs; it stays false while the owner runs and for good when it left its unit in the engine, and
    /// reads true once set, for the rest of the process. A token with no latch here reads false: one
    /// read between its plate's insert and the registration (a `rig_view` may find it there), and one
    /// this host never minted for an add (a reload's candidate included; the rig reads only an add's,
    /// its plate's `added_by`).
    #[cfg(test)]
    pub(crate) fn exited(&self, token: InstallToken) -> bool {
        self.exit_known(token).unwrap_or(false)
    }

    /// [`Self::exited`] for a token this host registered a latch for; `None` for one it never did (no
    /// add minted it, or it is read before its registration).
    pub(crate) fn exit_known(&self, token: InstallToken) -> Option<bool> {
        let exits = self.exits.lock().unwrap_or_else(|e| e.into_inner());
        exits.get(&token).map(ExitLatch::is_set)
    }

    /// A crash marker quarantines the unit. Move its files out of the restore path under
    /// `id_guard`, which each add takes before reserving an id. Never move a live unit's files
    /// or the ones shutdown keeps. A sharing violation leaves them for the driver's next turn.
    pub(crate) fn forget_files(&self, host: &EngineHost, id: UnitId, tones_dir: Option<&std::path::Path>) -> Forgot {
        let _id_guard = self.id_guard.lock().unwrap_or_else(|e| e.into_inner());
        {
            let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.closing.load(Acquire) || host.core.closing.load(Acquire) {
                return Forgot::Held;
            }
            if state.table.is_id_reserved(id) || state.model.has_live_plate(id) || state.model.has_pending_remove(id) {
                return Forgot::Held;
            }
        }
        let mut left = false;
        if let Some(dir) = tones_dir {
            for name in [crate::host::tone::ToneIdentity::unit_file_name(id), crate::host::tone::ToneIdentity::unit_pin_name(id)] {
                let failed = match set_aside_tone(dir, &name) {
                    Ok(()) => None,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) => Some(e),
                };
                let mut logged = self.forget_left.lock().unwrap_or_else(|e| e.into_inner());
                match failed {
                    None => {
                        logged.remove(&name);
                    }
                    Some(e) => {
                        left = true;
                        if logged.insert(name.clone(), e.kind()) != Some(e.kind()) {
                            log::warn!("[chain_cmds] unit {id}: the forgotten unit's {name} could not be set aside ({e}); tried again later, logged once");
                        }
                    }
                }
            }
        }
        if left {
            Forgot::Held
        } else {
            Forgot::Cleared
        }
    }

    /// Track `token`'s attempt by `exit` and answer the latch that stands for it now: registered at the
    /// mint, and again with the latch the opener answered (the same one in production, `hand_exit`). A
    /// registered latch still unset is never replaced by a set one: that is a string opener's
    /// (`LoadFail::from`), which names no owner, while the owner that took the minted one may still run.
    fn track_exit(&self, token: InstallToken, exit: &ExitLatch) -> ExitLatch {
        let mut exits = self.exits.lock().unwrap_or_else(|e| e.into_inner());
        match exits.get(&token) {
            Some(held) if !held.is_set() && exit.is_set() => held.clone(),
            _ => {
                exits.insert(token, exit.clone());
                exit.clone()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_plugin<E: Into<LoadFail>>(
        &self,
        host: &EngineHost,
        slots: &Mutex<[EngineSlot; SLOT_COUNT]>,
        tones: Option<&ToneStore>,
        slot: usize,
        unit: UnitId,
        plugin: PluginRef,
        at: At<'_>,
        engine: Option<u64>,
        bypassed: bool,
        load_tone: LoadTone,
        sink: EventSink,
        open: Open<'_, E>,
    ) -> Result<AddOk, AddFail> {
        let format = check_plugin_format(&plugin).map_err(refused)?;
        if slot >= SLOT_COUNT {
            return Err(refused(format!("no slot {slot}")));
        }

        // A plugin stuck in its teardown costs the player's add this wait, never the add itself. A recalled
        // unit's window would be lost beside it: the recall fails, and the sound the player had comes back.
        if !self.wait_departing(host, DEPART_WAIT, |e| matches!(&e.owner, Owner::Plugin(p) if p.plugin.path == plugin.path)) {
            if matches!(at, At::Staged) && binds_window(&plugin) {
                return Err(refused("The plugin it needs is still closing. Try again in a moment.".to_string()));
            }
            log::warn!("[chain_cmds] {} is still closing after {} s; loading it again beside it", plugin.path, DEPART_WAIT.as_secs());
        }
        let order = self.order[slot].lock().unwrap_or_else(|e| e.into_inner());
        if self.closing.load(Acquire) {
            return Err(refused("the host is closing".to_string()));
        }
        engine_kept(host, engine)?;

        // Lock order: order[slot] -> id_guard -> slots -> host.core.state.
        let unit_host = match self.mint(host, slots, slot, unit, Spec::Plugin(plugin.clone()), at, bypassed)? {
            HostMint::New(unit_host) => unit_host,
            HostMint::Matched(token) => return Ok(AddOk { state: AddState::Matched, token }),
        };
        let token = unit_host.install_token();
        #[cfg(test)]
        if let Some(hook) = self.after_mint_hook.lock().unwrap_or_else(|e| e.into_inner()).take() {
            hook(token);
        }
        // The attempt's latch, known from the mint on and handed to the owner the opener spawns.
        let minted = ExitLatch::new();
        self.track_exit(token, &minted);

        // A requested sound is part of the add. Refuse before opening an instance with
        // different settings if the token expired or the store could not accept it.
        let mut redeemed = None;
        let tone = match (tones, load_tone) {
            (None, LoadTone::Stored) => None,
            (store, load_tone) => {
                let prepare = || -> Result<ToneBinding, String> {
                    let store = store.ok_or_else(|| "no app-local data folder to keep tones in".to_string())?;
                    let key = ToneKey::Unit { unit, slot, identity: plugin.clone() };
                    let imported = if let LoadTone::Parked(tok) = load_tone {
                        let parked = self.tokens.lock().unwrap_or_else(|e| e.into_inner()).take(tok, &plugin)
                            .ok_or_else(|| format!("tone token {tok} is not parked for {}", plugin.path))?;
                        Some(store.redeem(&key, parked)?)
                    } else {
                        None
                    };
                    Ok(ToneBinding { store: store.clone(), key, imported, required: load_tone == LoadTone::Required })
                };
                match prepare() {
                    Ok(binding) => {
                        if let (LoadTone::Parked(tok), Some(imported)) = (load_tone, &binding.imported) {
                            redeemed = Some((tok, imported.tone.clone()));
                        }
                        Some(binding)
                    }
                    Err(why) => {
                        unit_host.failed(why.clone());
                        unit_host.release();
                        minted.end();
                        return Err(AddFail::Host { why, retry: Retry::Launch, token: Some(token) });
                    }
                }
            }
        };

        let inst = self.affinity.lock().unwrap_or_else(|e| e.into_inner()).claim(&plugin.path);
        let opened = {
            let handed = unit_owner::hand_exit(&minted);
            let opened = open(format, &plugin, unit_host, sink, tone).map_err(Into::into);
            if !handed.taken() {
                // No owner took it, so none runs with it (an opener that spawned none).
                minted.end();
            }
            opened
        };
        match opened {
            Ok((owner, answer)) => {
                let exit = self.track_exit(token, owner.exit_latch());
                self.affinity
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .landed(inst, &plugin.path, unit);
                let entry = Arc::new(Entry {
                    slot,
                    token,
                    owner: Owner::Plugin(PluginOwner { plugin, inst, owner }),
                });
                #[cfg(test)]
                if let Some(hook) = self.before_register_hook.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    hook();
                }
                // The plugin's code ran: closing now refuses the seat, not the load (D5), and its owner may
                // still run (it ends with `join_all`).
                let closing = || (FailClass::Seat, "the host is closing".to_string());
                let (outcome_err, late_entry) = {
                    let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
                    let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
                    if self.closing.load(Acquire) {
                        (Some(closing()), Self::push_gone_locked(&mut gone, entry))
                    } else if !state.table.active_row_for_id(unit).is_some_and(|r| r.token == token) {
                        let why = late_add_refusal_reason(&state, unit, token);
                        (Some((FailClass::Seat, why)), Self::push_gone_locked(&mut gone, entry))
                    } else {
                        let late = reg
                            .insert(unit, entry)
                            .and_then(|prev| Self::push_gone_locked(&mut gone, prev));
                        let err = late.as_ref().map(|_| closing());
                        (err, late)
                    }
                };
                if let Some(late) = late_entry {
                    drop(order);
                    self.dispose_late_entry(late);
                }
                if let Some((class, why)) = outcome_err {
                    return Err(add_fail(class, why, token, exit.is_set()));
                }
                match answer {
                    Answer::Seated { .. } => Ok(AddOk { state: AddState::Seated, token }),
                    Answer::Waiting { .. } => Ok(AddOk { state: AddState::Waiting, token }),
                    Answer::Unanswered => Err(AddFail::Unresolved {
                        why: format!(
                            "the audio engine did not answer within 30 s: unit {unit} stays loading and seats if the engine answers"
                        ),
                        token,
                        exited: exit.is_set(),
                    }),
                }
            }
            Err(LoadFail { why, class, exit }) => {
                let exit = self.track_exit(token, &exit);
                {
                    let mut aff = self.affinity.lock().unwrap_or_else(|e| e.into_inner());
                    // The owner may still be in plugin code, or left its unit in the engine: its module
                    // stays loaded.
                    if !exit.is_set() {
                        aff.leak(inst, &plugin.path);
                    } else {
                        aff.release(inst, &plugin.path);
                    }
                }
                if let Some((tok, tone)) = redeemed {
                    self.tokens.lock().unwrap_or_else(|e| e.into_inner()).repark(tok, tone);
                }
                Err(add_fail(class, why, token, exit.is_set()))
            }
        }
    }

    /// Reserve `unit` under `order[slot]` (held by the caller) and mint its install token
    /// (`EngineHost::unit`, or `EngineHost::host_unit` for a host add's place, which may match a plate
    /// instead): refused at once for a legacy plugin slot in this run, for the player while a recall has the
    /// slot, or as the host says (no slot, closing, the id reserved or still leaving, a full chain), each
    /// before any unit code ran.
    #[allow(clippy::too_many_arguments)]
    fn mint(
        &self,
        host: &EngineHost,
        slots: &Mutex<[EngineSlot; SLOT_COUNT]>,
        slot: usize,
        unit: UnitId,
        spec: Spec,
        at: At<'_>,
        bypassed: bool,
    ) -> Result<HostMint, AddFail> {
        if matches!(at, At::Index(_)) {
            self.not_recalled(slot).map_err(refused)?;
        }
        let _id_guard = self.id_guard.lock().unwrap_or_else(|e| e.into_inner());
        let slots_guard = slots.lock().map_err(|_| refused("engine slots poisoned".to_string()))?;
        for (s, entry) in slots_guard.iter().enumerate() {
            if !matches!(entry, EngineSlot::Empty) {
                return Err(refused(format!(
                    "a plugin is loaded in slot {s} through the plugin slot: restart the app to use chains"
                )));
            }
        }
        let minted = match at {
            At::Index(at) => host.unit(slot, unit, spec, at, bypassed).map(HostMint::New),
            At::Place(place) => host.host_unit(slot, unit, spec, place, bypassed),
            At::Staged => host.stage_unit(slot, unit, spec, bypassed),
        };
        minted.map_err(|why| {
            if !host.core.closing.load(Acquire) && is_unit_leaving(host, unit) {
                refused(format!(
                    "unit {unit} is still leaving its chain (a take holds its removal); add it again when the take ends"
                ))
            } else {
                refused(why)
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn add_builtin(
        &self,
        host: &EngineHost,
        slots: &Mutex<[EngineSlot; SLOT_COUNT]>,
        slot: usize,
        unit: UnitId,
        kind: UnitKind,
        params: unit_host::Params,
        at: At<'_>,
        engine: Option<u64>,
        bypassed: bool,
    ) -> Result<AddOk, AddFail> {
        if slot >= SLOT_COUNT {
            return Err(refused(format!("no slot {slot}")));
        }

        let order = self.order[slot].lock().unwrap_or_else(|e| e.into_inner());
        if self.closing.load(Acquire) {
            return Err(refused("the host is closing".to_string()));
        }
        engine_kept(host, engine)?;

        // Lock order: order[slot] -> id_guard -> slots -> host.core.state.
        let unit_host = match self.mint(host, slots, slot, unit, Spec::Builtin { kind, params: params.clone() }, at, bypassed)? {
            HostMint::New(unit_host) => unit_host,
            HostMint::Matched(token) => return Ok(AddOk { state: AddState::Matched, token }),
        };
        let token = unit_host.install_token();
        #[cfg(test)]
        if let Some(hook) = self.after_mint_hook.lock().unwrap_or_else(|e| e.into_inner()).take() {
            hook(token);
        }
        // The attempt's latch, known from the mint on: the owner thread holds its guard first and drops it
        // last; a refusal before the owner's spawn sets it (no owner ran), as does a thread that never
        // starts (its closure drops the guard).
        let exit = ExitLatch::new();
        self.track_exit(token, &exit);
        // A refusal after the mint, of the host's (no engine, the owner's spawn, closing): the token is the attempt's.
        let host_fail = |why: String, retry: Retry| AddFail::Host { why, retry, token: Some(token) };

        let Some(terms) = unit_host.terms() else {
            let why = "no audio device is open".to_string();
            unit_host.failed(why.clone());
            unit_host.release();
            exit.end();
            return Err(host_fail(why, Retry::Device));
        };

        let (boxed, clamped) = match self.factory.build(kind, &params, terms) {
            Ok(built) => built,
            Err(why) => {
                unit_host.failed(why.clone());
                unit_host.release();
                exit.end();
                return Err(AddFail::Plugin { why, token, exited: true });
            }
        };

        let info = boxed.info();
        unit_host.committed(clamped);
        unit_host.activated(Activated {
            name: builtin_display_name(kind).to_string(),
            source: info.source,
            latency: info.latency,
        });

        // Spawn the owner BEFORE submitting to the engine; hand `(unit_host, boxed, terms)` across
        // only AFTER registering in `self.registry` so spawn failure cleanly drops/releases and
        // shutdown can never snapshot `registry` after `submit()` has handed the box to the engine.
        let (start_tx, start_rx) = std::sync::mpsc::sync_channel::<(UnitHost, Unit, unit_host::Terms, Instant)>(1);
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<BuiltinFirst>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Arc::new((Mutex::new(()), Condvar::new()));
        let owner_stop = stop.clone();
        let owner_wake = wake.clone();
        let rebuild = Rebuild { factory: self.factory.clone(), kind, host: host.clone() };
        let exit_guard = exit.guard();
        let owner_exit = exit.clone();
        #[cfg(test)]
        let end_hook = self.builtin_end_hook.lock().unwrap_or_else(|e| e.into_inner()).take();
        #[cfg(test)]
        let turn_hook = self.builtin_turn_hook.lock().unwrap_or_else(|e| e.into_inner()).take();
        let main = move || {
            let _exit = exit_guard;
            #[cfg(test)]
            BUILTIN_TURN.with(|t| *t.borrow_mut() = turn_hook);
            serve_builtin(start_rx, ready_tx, owner_stop, owner_wake, rebuild, owner_exit);
            #[cfg(test)]
            if let Some(hook) = end_hook {
                hook();
            }
        };
        #[cfg(test)]
        let spawned = if self.fail_next_spawn.swap(false, Acquire) {
            drop(main);
            Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "injected spawn failure"))
        } else {
            std::thread::Builder::new().name(format!("lf-builtin-unit-{unit}")).spawn(main)
        };
        #[cfg(not(test))]
        let spawned = std::thread::Builder::new().name(format!("lf-builtin-unit-{unit}")).spawn(main);

        let handle = match spawned {
            Ok(h) => h,
            Err(e) => {
                drop(boxed);
                let why = format!("could not spawn owner for built-in unit {unit}: {e}");
                unit_host.failed(why.clone());
                unit_host.release();
                return Err(host_fail(why, Retry::Launch));
            }
        };

        let entry = Arc::new(Entry {
            slot,
            token,
            owner: Owner::Builtin(BuiltinOwner {
                stop,
                wake,
                join: Mutex::new(Some(handle)),
            }),
        });

        #[cfg(test)]
        if let Some(hook) = self.before_register_hook.lock().unwrap_or_else(|e| e.into_inner()).take() {
            hook();
        }

        enum BuiltinRegErr {
            Closing,
            Inactive(String),
        }
        let (reg_err, late_entry) = {
            let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
            let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.closing.load(Acquire) {
                (Some(BuiltinRegErr::Closing), Self::push_gone_locked(&mut gone, entry))
            } else if !state.table.active_row_for_id(unit).is_some_and(|r| r.token == token) {
                let why = late_add_refusal_reason(&state, unit, token);
                (Some(BuiltinRegErr::Inactive(why)), Self::push_gone_locked(&mut gone, entry))
            } else {
                let late = reg
                    .insert(unit, entry.clone())
                    .and_then(|prev| Self::push_gone_locked(&mut gone, prev));
                let err = late.as_ref().map(|_| BuiltinRegErr::Closing);
                (err, late)
            }
        };
        if let Some(err) = reg_err {
            // Drop `start_tx` so the idle owner thread exits without ever touching the engine.
            drop(start_tx);
            drop(boxed);
            let fail = match err {
                BuiltinRegErr::Closing => {
                    unit_host.failed("the host is closing".to_string());
                    host_fail("the host is closing".to_string(), Retry::Launch)
                }
                BuiltinRegErr::Inactive(why) => {
                    AddFail::Seat { why, token, exited: wait_exit(&exit, BUILTIN_EXIT_WAIT) }
                }
            };
            unit_host.release();
            drop(order);
            if let Some(late) = late_entry {
                self.dispose_late_entry(late);
            }
            return Err(fail);
        }

        // The caller's wait starts here, and the owner's first-answer bound with it.
        let asked = Instant::now();
        if let Err(std::sync::mpsc::SendError((unit_host, boxed, _, _))) = start_tx.send((unit_host, boxed, terms, asked)) {
            drop(boxed);
            let why = format!("built-in unit {unit} owner exited before starting");
            unit_host.failed(why.clone());
            unit_host.release();
            self.retire_to_gone(unit, Some(token));
            return Err(host_fail(why, Retry::Launch));
        }

        match ready_rx.recv_timeout(BUILTIN_ADD_TIMEOUT.saturating_sub(asked.elapsed())) {
            Ok(Ok(Added::Seated)) => Ok(AddOk { state: AddState::Seated, token }),
            Ok(Ok(Added::Waiting)) => Ok(AddOk { state: AddState::Waiting, token }),
            Ok(Err((class, why))) => {
                // A failed first answer is the owner's last act: its latch sets as its thread ends, waited
                // for within a bound (never a join under `order`), and read as it stands then.
                let exited = wait_exit(&exit, BUILTIN_EXIT_WAIT);
                self.retire_to_gone(unit, Some(token));
                Err(add_fail(class, why, token, exited))
            }
            Err(_) => Err(AddFail::Unresolved {
                why: format!("built-in unit {unit} did not answer within {} s", BUILTIN_ADD_TIMEOUT.as_secs()),
                token,
                exited: exit.is_set(),
            }),
        }
    }

    /// Remove `unit` from its chain, as the player asked. Resolves the slot and unit under the slot's order
    /// mutex (and `id_guard`, so a freed id reused in the other slot cannot be mutated under the wrong lock),
    /// then releases `order` before waiting across a take, however long that take is.
    pub(crate) fn remove(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        unit: UnitId,
    ) -> Result<(), String> {
        current_document(doc.0, doc.1)?;
        self.sweep(Some(host));
        let (order, token, removal) = loop {
            let slot = find_unit_slot(host, unit)?;
            #[cfg(test)]
            if let Some(hook) = self.after_slot_lookup_hook.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                hook(slot);
            }
            let order = self.order[slot].lock().unwrap_or_else(|e| e.into_inner());
            let _id_guard = self.id_guard.lock().unwrap_or_else(|e| e.into_inner());
            let still_in_slot = {
                let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
                match state.model.find_plate(unit) {
                    Some((_, p)) if p.legacy => {
                        return Err(format!("unit {unit} belongs to a legacy plugin slot, not a chain"));
                    }
                    Some((s, _)) if s == slot => true,
                    Some(_) => false,
                    None => return Err(format!("unit {unit} not found")),
                }
            };
            if !still_in_slot {
                continue;
            }
            let token = {
                let reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                reg.get(&unit).map(|e| e.token)
            };
            self.not_recalled(slot)?;
            break (order, token, host.remove_unit(unit)?);
        };
        match removal {
            Removal::Plate if token.is_none() => return Ok(()),
            Removal::Plate => drop(order),
            Removal::Sent(op) => removal_applied(unit, wait_ordered(host, order, op, REMOVE_TIMEOUT)?)?,
        }
        self.retire_to_gone(unit, token);
        Ok(())
    }

    /// Move `unit` to plate index `to` within its own slot. Resolves the slot and unit under the
    /// slot's order mutex (and `id_guard`), then releases `order` before waiting across a take.
    pub(crate) fn move_unit(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        unit: UnitId,
        to: usize,
    ) -> Result<(), String> {
        current_document(doc.0, doc.1)?;
        self.sweep(Some(host));
        let (order, op) = loop {
            let slot = find_unit_slot(host, unit)?;
            #[cfg(test)]
            if let Some(hook) = self.after_slot_lookup_hook.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                hook(slot);
            }
            let order = self.order[slot].lock().unwrap_or_else(|e| e.into_inner());
            let _id_guard = self.id_guard.lock().unwrap_or_else(|e| e.into_inner());
            let still_in_slot = {
                let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
                match state.model.find_plate(unit) {
                    Some((_, p)) if p.legacy => {
                        return Err(format!("unit {unit} belongs to a legacy plugin slot, not a chain"));
                    }
                    Some((s, _)) if s == slot => true,
                    Some(_) => false,
                    None => return Err(format!("unit {unit} not found")),
                }
            };
            if !still_in_slot {
                continue;
            }
            self.not_recalled(slot)?;
            let op = host.move_unit(unit, to)?;
            break (order, op);
        };
        let state = wait_ordered(host, order, op, REMOVE_TIMEOUT)?;
        match state {
            OpState::Applied => Ok(()),
            OpState::Refused(why) => Err(format!("moving unit {unit} was refused: {}", refusal_reason(why))),
            OpState::Held => Err(format!("moving unit {unit} was interrupted by shutdown")),
            other => Err(format!("moving unit {unit} did not apply ({other:?})")),
        }
    }

    /// On shutdown, while the device still plays: atomically mark closing under the registry locks
    /// (so no add can slip past the snapshot), sweep finished entries, send a removal for every
    /// registered or in-flight non-legacy chain unit, and wait for all of them under one 2 s deadline
    /// (held ops return at once with the host closing). Each removal is the shutdown's
    /// (`EngineHost::remove_unit_keeping_tone`): a plugin unit it ends keeps `unit-<id>.tone` for the next
    /// launch's restore under its id, and the slot's file stays as it was; one already leaving (the
    /// player's removal, a source replacement) or whose removal is refused keeps its own end.
    pub(crate) fn unload_all(&self, host: &EngineHost) {
        host.set_closing();
        let mut ids = BTreeSet::new();
        {
            let reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            let pending = self.pending_reloads.lock().unwrap_or_else(|e| e.into_inner());
            self.closing.store(true, Release);
            ids.extend(reg.keys().copied());
            ids.extend(pending.iter().map(|c| c.unit));
        }
        self.sweep(Some(host));
        {
            let mut state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
            let rev = state.model.snapshot();
            for chain in rev.chains.iter() {
                for u in &chain.units {
                    ids.insert(u.id);
                }
            }
        }
        let mut ops = Vec::new();
        for id in ids {
            match host.remove_unit_keeping_tone(id) {
                Ok(Removal::Plate) => {}
                Ok(Removal::Sent(op)) => ops.push((id, op)),
                Err(why) => log::warn!("[chain_cmds] shutdown remove unit {id}: {why}"),
            }
        }
        let deadline = Instant::now() + SHUTDOWN_UNLOAD_TIMEOUT;
        for (id, op) in ops {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match host.wait_op(op, remaining) {
                Ok(OpState::Applied | OpState::Held) => {}
                Ok(other) => log::warn!("[chain_cmds] shutdown remove unit {id} ended {other:?}"),
                Err(why) => log::warn!("[chain_cmds] shutdown wait unit {id}: {why}"),
            }
        }
    }

    /// After `host.shutdown()`: drain `registry`, `pending_reloads` and `gone` atomically (marking
    /// `gone.joined` so any late command knows device teardown already ran), signal stop to every
    /// remaining owner and join their threads.
    pub(crate) fn join_all(&self) {
        let mut entries = Vec::new();
        {
            let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            let mut pending = self.pending_reloads.lock().unwrap_or_else(|e| e.into_inner());
            let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
            entries.extend(reg.values().cloned());
            reg.clear();
            for cand in pending.drain(..) {
                entries.push(Arc::new(Entry {
                    slot: cand.slot,
                    token: 0,
                    owner: Owner::Plugin(PluginOwner {
                        plugin: cand.plugin,
                        inst: cand.inst,
                        owner: cand.owner,
                    }),
                }));
            }
            entries.append(&mut gone.entries);
            gone.joined = true;
        }
        for entry in &entries {
            entry.owner.request_stop();
        }
        for entry in &entries {
            entry.owner.join();
        }
        let settle_after: Vec<(u64, String, ExitLatch)> = entries
            .iter()
            .filter_map(|e| e.owner.affinity_handle())
            .collect();
        drop(entries);
        self.settle_affinity(settle_after);
    }

    /// Reload `unit` with a fresh instance of `plugin` applying `tone_token`, if `unit` is still that
    /// seated plugin and was not re-added since `since`.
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
        #[cfg(target_os = "linux")]
        self.admits(&UnitSpec { kind: UnitKind::Plugin, plugin: Some(plugin.clone()), params: None, bypass: false })?;
        // After the scan, as in [`Self::add`].
        current_document(doc.0, doc.1)?;
        self.sweep(Some(host));
        let format = check_plugin_format(&plugin)?;

        let (slot, order, old, start_gen, unit_host) = loop {
            let slot = {
                let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
                match state.model.find_plate(unit) {
                    Some((_, p)) if p.legacy => {
                        return Err(format!("unit {unit} belongs to a legacy plugin slot, not a chain"));
                    }
                    Some((s, _)) => s,
                    None => return Ok(Reloaded::Moved),
                }
            };
            let order = self.order[slot].lock().unwrap_or_else(|e| e.into_inner());
            if self.closing.load(Acquire) {
                return Err("the host is closing".to_string());
            }
            self.not_recalled(slot)?;
            let _id_guard = self.id_guard.lock().unwrap_or_else(|e| e.into_inner());
            let old = {
                let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
                let Some((plate_slot, plate)) = state.model.find_plate(unit) else {
                    return Ok(Reloaded::Moved);
                };
                if plate.legacy {
                    return Err(format!("unit {unit} belongs to a legacy plugin slot, not a chain"));
                }
                if plate_slot != slot {
                    continue;
                }
                if plate.kind != UnitKind::Plugin
                    || plate.plugin.as_ref() != Some(&plugin)
                    || plate.state != PlateState::Seated
                {
                    return Ok(Reloaded::Moved);
                }
                match plate.told_seq {
                    Some(told) if told <= since => {}
                    _ => return Ok(Reloaded::Moved),
                }
                match state.table.active_row_for_id(unit) {
                    Some(row) => row.token,
                    None => {
                        log::warn!("[chain_cmds] slot {slot} unit {unit} reload failed: active row missing");
                        return Ok(Reloaded::Failed);
                    }
                }
            };
            let start_gen = host.core.engine_gen.load(Acquire);
            let unit_host = match host.reload_unit(unit, plugin.clone()) {
                Ok(u) => u,
                Err(why) => {
                    log::warn!("[chain_cmds] slot {slot} unit {unit} reload failed: {why}");
                    return Ok(Reloaded::Failed);
                }
            };
            break (slot, order, old, start_gen, unit_host);
        };
        let new_token = unit_host.install_token();

        let Some(store) = tones else {
            let why = "no app-local data folder to keep tones in".to_string();
            log::warn!("[chain_cmds] slot {slot} unit {unit} reload failed: {why}");
            unit_host.failed(why);
            unit_host.release();
            return Ok(Reloaded::Failed);
        };
        let Some(tone) = self.tokens.lock().unwrap_or_else(|e| e.into_inner()).take(tone_token, &plugin) else {
            let why = format!("tone token {tone_token} is not parked for {}", plugin.path);
            log::warn!("[chain_cmds] slot {slot} unit {unit} reload failed: {why}");
            unit_host.failed(why);
            unit_host.release();
            return Ok(Reloaded::Failed);
        };
        let key = ToneKey::Unit { unit, slot, identity: plugin.clone() };
        // The redeem lands before the open, so the fresh instance's load restores it; a fresh instance
        // that never seats puts back what it replaced (`ToneKeeper::undo_load`), so the old instance,
        // still seated, saves again, and a failure this call answers parks the tone again (but for a
        // candidate that applied and left before its outcome was read: its load used the tone).
        let redeemed = tone.clone();
        let imported = match store.redeem(&key, tone) {
            Ok(imp) => imp,
            Err(why) => {
                log::warn!("[chain_cmds] slot {slot} unit {unit} reload failed: redeem tone: {why}");
                unit_host.failed(why);
                unit_host.release();
                return Ok(Reloaded::Failed);
            }
        };
        let binding = ToneBinding { store: store.clone(), key, imported: Some(imported), required: false };

        let inst = self.affinity.lock().unwrap_or_else(|e| e.into_inner()).claim(&plugin.path);
        match open(format, &plugin, unit_host, sink, Some(binding)).map_err(Into::into) {
            Err(LoadFail { why, exit, .. }) => {
                // The candidate's owner released it before answering: no outcome is read after this.
                forget_reload_refusal(host, new_token);
                {
                    let mut aff = self.affinity.lock().unwrap_or_else(|e| e.into_inner());
                    // The owner may still be in plugin code, or left its unit in the engine: its module
                    // stays loaded.
                    if !exit.is_set() {
                        aff.leak(inst, &plugin.path);
                    } else {
                        aff.release(inst, &plugin.path);
                    }
                }
                self.tokens.lock().unwrap_or_else(|e| e.into_inner()).repark(tone_token, redeemed);
                log::warn!("[chain_cmds] slot {slot} unit {unit} reload failed: {why}");
                Ok(Reloaded::Failed)
            }
            Ok((owner, Answer::Seated { .. })) => {
                // The candidate applied before the open answered: no outcome is read after this.
                forget_reload_refusal(host, new_token);
                self.affinity
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .landed(inst, &plugin.path, unit);
                let entry = Arc::new(Entry {
                    slot,
                    token: new_token,
                    owner: Owner::Plugin(PluginOwner { plugin, inst, owner }),
                });
                let (closing, late_entry) = {
                    let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
                    if self.closing.load(Acquire) {
                        (true, Self::push_gone_locked(&mut gone, entry))
                    } else {
                        let late = reg
                            .insert(unit, entry)
                            .and_then(|old_entry| Self::push_gone_locked(&mut gone, old_entry));
                        (false, late)
                    }
                };
                if let Some(late) = late_entry {
                    drop(order);
                    self.dispose_late_entry(late);
                }
                if closing {
                    return Err("the host is closing".to_string());
                }
                Ok(Reloaded::Reloaded)
            }
            Ok((owner, Answer::Waiting { .. })) => {
                self.affinity
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .landed(inst, &plugin.path, unit);
                let (closing, late_entry) = {
                    let mut pending = self.pending_reloads.lock().unwrap_or_else(|e| e.into_inner());
                    let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
                    if self.closing.load(Acquire) {
                        let entry = Arc::new(Entry {
                            slot,
                            token: new_token,
                            owner: Owner::Plugin(PluginOwner { plugin, inst, owner }),
                        });
                        (true, Self::push_gone_locked(&mut gone, entry))
                    } else {
                        pending.push(PendingReload {
                            unit,
                            slot,
                            old_token: old,
                            candidate_token: new_token,
                            start_gen,
                            plugin,
                            inst,
                            owner,
                            waiter: true,
                        });
                        (false, None)
                    }
                };
                if closing {
                    drop(order);
                    if let Some(late) = late_entry {
                        self.dispose_late_entry(late);
                    }
                    forget_reload_refusal(host, new_token);
                    return Err("the host is closing".to_string());
                }
                drop(order);

                let mut unheld = Duration::ZERO;
                let mut last = Instant::now();
                loop {
                    #[cfg(test)]
                    if let Some(hook) = self.before_reload_poll_hook.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        hook();
                    }
                    match reload_outcome(host, unit, old, new_token, start_gen) {
                        ReloadOutcome::Reloaded => {
                            let aborted = self.promote_pending_reload(host, unit, inst, new_token);
                            forget_reload_refusal(host, new_token);
                            if aborted {
                                log::warn!(
                                    "[chain_cmds] slot {slot} unit {unit} reload interrupted before promotion"
                                );
                                return Ok(Reloaded::Failed);
                            }
                            return Ok(Reloaded::Reloaded);
                        }
                        ReloadOutcome::Failed { why, applied } => {
                            // This call answers the failure, so it logs its cause, whoever retired the
                            // candidate: a sweep that got there first left the cause for this read.
                            self.retire_pending_reload(inst);
                            log::warn!("[chain_cmds] slot {slot} unit {unit} reload failed: {why}");
                            forget_reload_refusal(host, new_token);
                            // A candidate that applied (and left before this poll, its unit removed) used
                            // the session's tone, and its owner keeps the redeem: the token stays spent.
                            if !applied {
                                self.tokens.lock().unwrap_or_else(|e| e.into_inner()).repark(tone_token, redeemed);
                            }
                            return Ok(Reloaded::Failed);
                        }
                        ReloadOutcome::Standing => {}
                    }
                    if self.closing.load(Acquire) || host.core.closing.load(Acquire) {
                        self.retire_pending_reload(inst);
                        forget_reload_refusal(host, new_token);
                        log::warn!(
                            "[chain_cmds] slot {slot} unit {unit} reload interrupted by shutdown"
                        );
                        return Ok(Reloaded::Failed);
                    }
                    let now = Instant::now();
                    let dt = now.saturating_duration_since(last);
                    last = now;
                    let slot_held = {
                        let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
                        state.model.slot_held(slot)
                    };
                    if !slot_held {
                        unheld += dt;
                        if unheld >= RELOAD_WAIT_TIMEOUT {
                            if !self.leave_pending_reload_to_sweep(inst) {
                                forget_reload_refusal(host, new_token);
                            }
                            return Err(format!(
                                "unit {unit} reload did not settle within {} s",
                                RELOAD_WAIT_TIMEOUT.as_secs()
                            ));
                        }
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            Ok((owner, Answer::Unanswered)) => {
                self.affinity
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .landed(inst, &plugin.path, unit);
                let (closing, late_entry) = {
                    let mut pending = self.pending_reloads.lock().unwrap_or_else(|e| e.into_inner());
                    let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
                    if self.closing.load(Acquire) {
                        let entry = Arc::new(Entry {
                            slot,
                            token: new_token,
                            owner: Owner::Plugin(PluginOwner { plugin, inst, owner }),
                        });
                        (true, Self::push_gone_locked(&mut gone, entry))
                    } else {
                        pending.push(PendingReload {
                            unit,
                            slot,
                            old_token: old,
                            candidate_token: new_token,
                            start_gen,
                            plugin,
                            inst,
                            owner,
                            waiter: false,
                        });
                        (false, None)
                    }
                };
                if closing {
                    drop(order);
                    if let Some(late) = late_entry {
                        self.dispose_late_entry(late);
                    }
                    forget_reload_refusal(host, new_token);
                    return Err("the host is closing".to_string());
                }
                Err(format!(
                    "the audio engine did not answer within 30 s: unit {unit} reload stays loading and seats if the engine answers"
                ))
            }
        }
    }

    pub(crate) fn open_editor(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        unit: UnitId,
    ) -> Result<(), String> {
        current_document(doc.0, doc.1)?;
        reject_if_legacy(host, unit)?;
        self.sweep(Some(host));
        let entry = {
            let reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            reg.get(&unit).cloned()
        }
        .ok_or_else(|| format!("unit {unit} not found"))?;
        match &entry.owner {
            Owner::Builtin(_) => Err(format!("unit {unit} has no plugin editor")),
            Owner::Plugin(p) => {
                if binds_window(&p.plugin) {
                    let aff = self.affinity.lock().unwrap_or_else(|e| e.into_inner());
                    aff.check(&p.plugin.path, p.inst)?;
                }
                p.owner.open_editor()
            }
        }
    }

    pub(crate) fn close_editor(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        unit: UnitId,
    ) -> Result<(), String> {
        current_document(doc.0, doc.1)?;
        reject_if_legacy(host, unit)?;
        self.sweep(Some(host));
        let entry = {
            let reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            reg.get(&unit).cloned()
        };
        let Some(entry) = entry else {
            return Ok(());
        };
        match &entry.owner {
            Owner::Builtin(_) => Ok(()),
            Owner::Plugin(p) => {
                if p.owner.is_finished() {
                    Ok(())
                } else {
                    p.owner.close_editor()
                }
            }
        }
    }

    pub(crate) fn list_params(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        unit: UnitId,
    ) -> Result<Vec<ParamDesc>, String> {
        current_document(doc.0, doc.1)?;
        reject_if_legacy(host, unit)?;
        self.sweep(Some(host));
        let entry = {
            let reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            reg.get(&unit).cloned()
        }
        .ok_or_else(|| format!("unit {unit} not found"))?;
        match &entry.owner {
            Owner::Builtin(_) => Err(format!("unit {unit} is not a plugin unit")),
            Owner::Plugin(p) => p.owner.list_params(),
        }
    }

    pub(crate) fn set_param(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        unit: UnitId,
        param_id: u32,
        value: f64,
    ) -> Result<(), String> {
        current_document(doc.0, doc.1)?;
        reject_if_legacy(host, unit)?;
        self.sweep(Some(host));
        let entry = {
            let reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            reg.get(&unit).cloned()
        };
        let Some(entry) = entry else {
            return Ok(());
        };
        if is_unit_leaving(host, unit) {
            return Ok(());
        }
        match &entry.owner {
            Owner::Builtin(_) => Err(format!("unit {unit} is not a plugin unit")),
            Owner::Plugin(p) => {
                if p.owner.is_finished() {
                    Ok(())
                } else {
                    p.owner.set_param(param_id, value)?;
                    // The plugin takes it at its next block; with no device running, here, so a tone
                    // taken right after holds it.
                    unit_host::service_if_idle(&host.core);
                    Ok(())
                }
            }
        }
    }

    pub(crate) fn tone_take(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        unit: UnitId,
    ) -> Result<Vec<u8>, String> {
        current_document(doc.0, doc.1)?;
        self.save_tone(host, unit).map(|saved| saved.bytes)
    }

    /// Save `unit`'s tone now, through its owner, and answer what the save did. A failed write is an error
    /// (`ToneKeeper::save`).
    pub(crate) fn save_tone(&self, host: &EngineHost, unit: UnitId) -> Result<Saved, String> {
        reject_if_legacy(host, unit)?;
        self.sweep(Some(host));
        let entry = {
            let reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            reg.get(&unit).cloned()
        }
        .ok_or_else(|| format!("unit {unit} not found"))?;
        match &entry.owner {
            Owner::Builtin(_) => Err(format!("unit {unit} is not a plugin unit")),
            Owner::Plugin(p) => p.owner.save_tone(),
        }
    }

    /// A named sound is about to add a fresh instance, even when no plugin is seated.
    pub(crate) fn park_named(
        &self,
        doc: (&PluginHostState, u32),
        tones: Option<&ToneStore>,
        slot: usize,
        bytes: &[u8],
        plugin: &PluginRef,
    ) -> Result<ChainToneImport, String> {
        current_document(doc.0, doc.1)?;
        if slot >= SLOT_COUNT {
            return Err(format!("no slot {slot}"));
        }
        tones.ok_or_else(|| "no app-local data folder to keep tones in".to_string())?;
        let tone = ToneStore::check(bytes, plugin)?;
        let name = tone.name.clone();
        let token = self.tokens.lock().unwrap_or_else(|e| e.into_inner()).park(tone);
        Ok(ChainToneImport { token: Some(token), name, matches: Vec::new() })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tone_import(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        tones: Option<&ToneStore>,
        slot: usize,
        bytes: &[u8],
        plugin: &PluginRef,
        hinted_unit: Option<UnitId>,
    ) -> Result<ChainToneImport, String> {
        current_document(doc.0, doc.1)?;
        if slot >= SLOT_COUNT {
            return Err(format!("no slot {slot}"));
        }
        let store = tones.ok_or_else(|| "no app-local data folder to keep tones in".to_string())?;
        let tone = ToneStore::check(bytes, plugin)?;

        let rev = {
            let mut state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
            state.model.snapshot()
        };
        let is_match = |u: &super::chain::UnitState| {
            u.kind == UnitKind::Plugin
                && u.state == PlateState::Seated
                && u.plugin.as_ref() == Some(plugin)
        };
        let mut matches = Vec::new();
        if let Some(hint) = hinted_unit {
            let found = rev
                .chains
                .iter()
                .flat_map(|c| c.units.iter())
                .find(|u| u.id == hint && is_match(u));
            if found.is_some() {
                matches.push(hint);
            }
        }
        for u in &rev.chains[slot].units {
            if is_match(u) && !matches.contains(&u.id) {
                matches.push(u.id);
            }
        }

        let name = tone.name.clone();
        if matches.is_empty() {
            store.import(slot, bytes, plugin)?;
            Ok(ChainToneImport { token: None, name, matches })
        } else {
            let token = self.tokens.lock().unwrap_or_else(|e| e.into_inner()).park(tone);
            Ok(ChainToneImport { token: Some(token), name, matches })
        }
    }

    pub(crate) fn tone_forget(&self, doc: (&PluginHostState, u32), token: u32) -> Result<(), String> {
        current_document(doc.0, doc.1)?;
        self.tokens.lock().unwrap_or_else(|e| e.into_inner()).forget(token);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn affinity_held(&self, path: &str) -> bool {
        self.affinity.lock().unwrap_or_else(|e| e.into_inner()).is_held(path)
    }

    #[cfg(test)]
    pub(crate) fn set_before_reload_poll_hook(&self, hook: Box<dyn FnOnce() + Send>) {
        *self.before_reload_poll_hook.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
    }

    #[cfg(test)]
    pub(crate) fn take_parked_tone(&self, token: u32, identity: &PluginRef) -> Option<crate::host::tone::Tone> {
        self.tokens.lock().unwrap_or_else(|e| e.into_inner()).take(token, identity)
    }

    #[cfg(test)]
    pub(crate) fn active_entries(&self) -> usize {
        let r = self.registry.lock().unwrap_or_else(|e| e.into_inner()).len();
        let g = self.gone.lock().unwrap_or_else(|e| e.into_inner()).entries.len();
        r + g
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReloadOutcome {
    Standing,
    Reloaded,
    /// The reload did not land; `applied`: its candidate applied in some engine all the same
    /// (`Table::reload_applied`), so its load used the tone it was given.
    Failed { why: String, applied: bool },
}

fn reload_outcome(
    host: &EngineHost,
    unit: UnitId,
    old: InstallToken,
    candidate: InstallToken,
    start_gen: u64,
) -> ReloadOutcome {
    unit_host::service_if_idle(&host.core);
    unit_host::drain_if_stale(&host.core);
    let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
    if state
        .table
        .row(candidate)
        .is_some_and(|r| r.is_reload && !r.released && !r.superseded)
    {
        return ReloadOutcome::Standing;
    }
    if state.table.active_row_for_id(unit).is_some_and(|r| r.token == candidate) {
        return ReloadOutcome::Reloaded;
    }
    // The refusal is read from the table's own record first: the candidate's owner may have released
    // its row (and with it `settled`) before this poll.
    let why = if let Some(why) = state.table.reload_refusal(candidate) {
        format!("engine refused reload: {}", refusal_reason(why))
    } else if let Some(row) = state.table.row(candidate) {
        if let Some(why) = row.settled.values().find_map(|s| match s {
            OpState::Refused(why) => Some(*why),
            _ => None,
        }) {
            format!("engine refused reload: {}", refusal_reason(why))
        } else if row.settled.values().any(|s| matches!(s, OpState::Rebuilt)) {
            "cancelled by engine rebuild".to_string()
        } else if host.core.closing.load(Acquire) {
            "interrupted by shutdown".to_string()
        } else if host.core.engine_gen.load(Acquire) != start_gen {
            "cancelled by engine rebuild".to_string()
        } else {
            describe_missing_reload_cause(&state, unit, old, candidate)
        }
    } else if host.core.closing.load(Acquire) {
        "interrupted by shutdown".to_string()
    } else if host.core.engine_gen.load(Acquire) != start_gen {
        "cancelled by engine rebuild".to_string()
    } else {
        describe_missing_reload_cause(&state, unit, old, candidate)
    };
    ReloadOutcome::Failed { why, applied: state.table.reload_applied(candidate) }
}

/// The reload of `candidate` has no reader left (`Table::forget_reload_refusal`): its call returned
/// without leaving it to the sweep, or the one that retired it logged its cause.
fn forget_reload_refusal(host: &EngineHost, candidate: InstallToken) {
    let mut state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
    state.table.forget_reload_refusal(candidate);
}

fn describe_missing_reload_cause(
    state: &unit_host::HostState,
    unit: UnitId,
    old: InstallToken,
    candidate: InstallToken,
) -> String {
    match state.model.find_plate(unit) {
        None => "unit was removed or replaced before reload seated".to_string(),
        Some((_, plate)) if plate.state == PlateState::Leaving => {
            "unit removal started before reload seated".to_string()
        }
        Some(_) => {
            if state
                .table
                .active_row_for_id(unit)
                .is_some_and(|r| r.token != candidate && r.token != old)
            {
                "another load superseded the unit before reload seated".to_string()
            } else {
                "reload candidate was refused or cancelled before seating".to_string()
            }
        }
    }
}

fn late_add_refusal_reason(state: &unit_host::HostState, unit: UnitId, token: InstallToken) -> String {
    if let Some(row) = state.table.row(token) {
        if let Some(why) = row.settled.values().find_map(|s| match s {
            OpState::Refused(why) => Some(*why),
            _ => None,
        }) {
            return refusal_reason(why);
        }
        if row.superseded {
            return submit_error_reason(SubmitError::Superseded);
        }
        if row.leave.is_leaving() {
            return submit_error_reason(SubmitError::Removing);
        }
    }
    if let Some((_, plate)) = state.model.find_plate(unit) {
        if plate.state == PlateState::Failed {
            if let Some(err) = &plate.error {
                return err.clone();
            }
        }
    }
    format!("unit {unit} was refused or replaced before registration")
}

/// Wait up to `bound` for `exit` to set, polled: whether it did.
fn wait_exit(exit: &ExitLatch, bound: Duration) -> bool {
    let deadline = Instant::now() + bound;
    while !exit.is_set() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    exit.is_set()
}

/// A refusal before the mint (D5's `Host`): no unit, no token, no owner; tried again at the next launch.
fn refused(why: String) -> AddFail {
    AddFail::Host { why, retry: Retry::Launch, token: None }
}

/// A host add's engine check under the slot's order lock ([`Chains::add_as_host`]): refused for the device
/// while an engine other than `engine` runs (or none); `None` checks nothing (the player's add).
fn engine_kept(host: &EngineHost, engine: Option<u64>) -> Result<(), AddFail> {
    match engine {
        Some(gen) if host.device() != Some(gen) => {
            Err(AddFail::Host { why: "the engine changed since the slot levels were taken".to_string(), retry: Retry::Device, token: None })
        }
        _ => Ok(()),
    }
}

/// A failed add of the attempt `token`, by its class; `exited` is its owner's latch at the answer.
fn add_fail(class: FailClass, why: String, token: InstallToken, exited: bool) -> AddFail {
    match class {
        FailClass::Host(retry) => AddFail::Host { why, retry, token: Some(token) },
        FailClass::SourceTaken => AddFail::SourceTaken { why, token, exited },
        FailClass::Seat => AddFail::Seat { why, token, exited },
        FailClass::Plugin => AddFail::Plugin { why, token, exited },
        FailClass::Unresolved => AddFail::Unresolved { why, token, exited },
    }
}

/// The reason `chain_add`'s wire carries for a failed add.
pub(super) fn fail_why(fail: AddFail) -> String {
    match fail {
        AddFail::Host { why, .. }
        | AddFail::SourceTaken { why, .. }
        | AddFail::Seat { why, .. }
        | AddFail::Plugin { why, .. }
        | AddFail::Unresolved { why, .. } => why,
    }
}

fn check_plugin_format(plugin: &PluginRef) -> Result<PluginFormat, String> {
    let format = PluginFormat::of_path(std::path::Path::new(&plugin.path))
        .ok_or_else(|| format!("{}: not a .clap, .vst3 or .dll plugin", plugin.path))?;
    if format.as_str() != plugin.format {
        return Err(format!(
            "{}: plugin format {:?} does not match path extension ({})",
            plugin.path,
            plugin.format,
            format.as_str()
        ));
    }
    // Refused before the mint: a VST2 in a restored record is held at its place, with no failed plate.
    #[cfg(target_os = "linux")]
    if format == PluginFormat::Vst2 {
        return Err("the JACK chain supports CLAP and VST3 plugins, not VST2".to_string());
    }
    Ok(format)
}

/// Whether any chain unit (or non-legacy plate) exists in this run; called under the legacy slots lock
/// (`plugins::LoadTarget::reserve`) to enforce run-wide exclusion between legacy plugin slots and chains.
pub(super) fn chain_units_exist(host: &EngineHost) -> bool {
    let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
    state.table.has_any_chain() || state.model.has_non_legacy_plate()
}

/// A request from a replaced WebView document is refused: its `frontendEpoch` is no longer the one
/// `host_init` last answered. Checked before a call changes anything (after JACK's scan of a player's
/// plugin, [`Chains::admits`]); a call past it finishes.
pub(super) fn current_document(state: &PluginHostState, frontend_epoch: u32) -> Result<(), String> {
    let current = state.frontend_epoch.load(Relaxed);
    if frontend_epoch == current {
        Ok(())
    } else {
        Err(format!("stale frontend epoch {frontend_epoch} (current {current})"))
    }
}

fn reject_if_legacy(host: &EngineHost, unit: UnitId) -> Result<(), String> {
    let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.model.find_plate(unit).is_some_and(|(_, p)| p.legacy) {
        return Err(format!("unit {unit} belongs to a legacy plugin slot, not a chain"));
    }
    Ok(())
}

fn find_unit_slot(host: &EngineHost, unit: UnitId) -> Result<usize, String> {
    let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
    match state.model.find_plate(unit) {
        Some((_, p)) if p.legacy => Err(format!("unit {unit} belongs to a legacy plugin slot, not a chain")),
        Some((s, _)) => Ok(s),
        None => Err(format!("unit {unit} not found")),
    }
}

fn is_unit_leaving(host: &EngineHost, unit: UnitId) -> bool {
    let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
    match state.model.find_plate(unit) {
        Some((_, p)) if p.legacy => false,
        Some((s, p)) => p.state == PlateState::Leaving || state.model.pending_remove_op(s, unit).is_some(),
        None => state.model.has_pending_remove(unit),
    }
}

fn lock_registry(registry: &Mutex<BTreeMap<UnitId, Arc<Entry>>>) -> std::sync::MutexGuard<'_, BTreeMap<UnitId, Arc<Entry>>> {
    registry.lock().unwrap_or_else(|e| e.into_inner())
}

/// How the removal of `unit` settled, for its caller.
fn removal_applied(unit: UnitId, state: OpState) -> Result<(), String> {
    match state {
        OpState::Applied => Ok(()),
        OpState::Refused(why) => Err(format!("removing unit {unit} was refused: {}", refusal_reason(why))),
        OpState::Held => Err(format!("removing unit {unit} was interrupted by shutdown")),
        other => Err(format!("removing unit {unit} did not apply ({other:?})")),
    }
}

/// Wait on `op` while holding `order` until it settles or becomes `Held`; on `Held`, release `order`
/// first so other calls on the slot are never blocked across a take, then finish with `host.wait_op`.
fn wait_ordered(
    host: &EngineHost,
    order: std::sync::MutexGuard<'_, ()>,
    op: Op,
    bound: Duration,
) -> Result<OpState, String> {
    let first = unit_host::wait_op_inner(&host.core, op, bound, true)?;
    drop(order);
    if first == OpState::Held {
        host.wait_op(op, bound)
    } else {
        Ok(first)
    }
}

fn builtin_display_name(kind: UnitKind) -> &'static str {
    match kind {
        UnitKind::Ott => "OTT",
        UnitKind::Echo => "ECHO",
        UnitKind::Reverb => "REVERB",
        UnitKind::Ring => "RING MOD",
        UnitKind::Synth => "SYNTH",
        UnitKind::Plugin => "PLUGIN",
    }
}

pub(super) fn refusal_reason(why: SeatRefusal) -> String {
    match why {
        SeatRefusal::Full => "the chain already seats the maximum number of units (Full)".to_string(),
        SeatRefusal::Latency => "the chain latency exceeds the maximum allowed (Latency)".to_string(),
        SeatRefusal::Id => "the unit id is invalid or already seated (Id)".to_string(),
        SeatRefusal::Placement => "the unit cannot be placed at that position in the chain (Placement)".to_string(),
        SeatRefusal::Unknown => "the engine refused the unit (Unknown)".to_string(),
    }
}

fn submit_error_reason(err: SubmitError) -> String {
    match err {
        SubmitError::Stale => "engine terms changed before submit".to_string(),
        SubmitError::PortFull => "the slot's engine port is full".to_string(),
        SubmitError::Superseded => "the unit was superseded before seating".to_string(),
        SubmitError::Replaced => "a newer source replaced this unit".to_string(),
        SubmitError::Behind => "a newer source is queued ahead of this unit".to_string(),
        SubmitError::Refused(why) => refusal_reason(why),
        SubmitError::Late => "built-in unit could not submit before timeout".to_string(),
        SubmitError::Removing => "the unit is being removed".to_string(),
        SubmitError::Reloading => "the unit is reloading".to_string(),
        SubmitError::Closing => "the audio host is closing".to_string(),
        SubmitError::NoEngine => "no audio device is open".to_string(),
        SubmitError::SourceTaken => unit_owner::SOURCE_TAKEN.to_string(),
    }
}

/// Where a built-in unit's box stands relative to the engine.
enum BuiltinSeat {
    Owed { unit: Unit },
    Installing { op: Op },
    Seated,
    Parked { unit: Unit },
    Removing { unit: Unit },
    Closing { unit: Unit },
    InTransit,
}

impl BuiltinSeat {
    fn take_unit(&mut self) -> Option<Unit> {
        match std::mem::replace(self, BuiltinSeat::InTransit) {
            BuiltinSeat::Owed { unit }
            | BuiltinSeat::Parked { unit }
            | BuiltinSeat::Removing { unit }
            | BuiltinSeat::Closing { unit } => Some(unit),
            other => {
                *self = other;
                None
            }
        }
    }
}

/// A built-in owner's seat, watched for an unwind (D5, D6): a panic while the engine may hold its box
/// (installing, seated, or out of the seat for a submit) abandons the attempt's latch and the unit's row,
/// so `exited` never reads set and a late box leaks, as `serve_unit`'s caught panic does
/// (`abandon_in_engine`); a box in hand drops with the unwind. Either way the reservation ends.
struct WatchedSeat {
    seat: BuiltinSeat,
    exit: ExitLatch,
    host: UnitHost,
}

impl Drop for WatchedSeat {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        if matches!(self.seat, BuiltinSeat::Installing { .. } | BuiltinSeat::Seated | BuiltinSeat::InTransit) {
            self.exit.abandon();
            self.host.abandon();
        }
        self.host.clone().release();
    }
}

#[cfg(test)]
thread_local! {
    /// Test-only: on a built-in owner's thread, run at every turn of its loop (`Chains::builtin_turn_hook`).
    static BUILTIN_TURN: std::cell::RefCell<Option<Arc<dyn Fn() + Send + Sync>>> = const { std::cell::RefCell::new(None) };
}

/// A built-in owner's first answer: the install's, or its failure with its class (D5).
type BuiltinFirst = Result<Added, (FailClass, String)>;

fn send_first_answer(ready: &mut Option<SyncSender<BuiltinFirst>>, answer: BuiltinFirst) {
    if let Some(tx) = ready.take() {
        let _ = tx.try_send(answer);
    }
}

/// What a built-in owner builds its box again from when the engine runs at another rate: the factory
/// that built it, its kind, and the host that holds its params: its plate's, or a staged unit's own.
struct Rebuild {
    factory: Arc<dyn BuiltinFactory>,
    kind: UnitKind,
    host: EngineHost,
}

impl Rebuild {
    /// A box at `terms`' rate with the params the model holds as applied (the engine's last answers;
    /// a rebuild reads the old engine's unanswered ones into it first, `unit_host::rebuild_handoff`),
    /// or those a recall prepared it with ([`unit_host::Table::staged_params`]), so a SYNTH keeps its pick
    /// and levels. The model's answer is unchanged: the same values again.
    fn build(&self, id: UnitId, terms: unit_host::Terms) -> Result<Unit, String> {
        let params = {
            let state = self.host.core.state.lock().unwrap_or_else(|e| e.into_inner());
            state.table.staged_params(id).or_else(|| state.model.find_plate(id).and_then(|(_, p)| p.params.clone())).unwrap_or_default()
        };
        self.factory.build(self.kind, &params, terms).map(|(unit, _)| unit)
    }
}

/// Built-in unit owner loop (`lf-builtin-unit-{id}`): receives its host and box after registration,
/// performs the first submit, answers the caller once (`Seated` / `Waiting` / `Err`), resubmits the
/// same box after evictions/withdrawals at the rate it was built at, builds it again from its applied
/// params for an engine at another rate (its DSP is built for one rate), parks on post-seat refusal
/// or a failed rebuild, drops the box off the RT thread on terminal return, and drains/abandons
/// cleanly on stop; a panic is settled by its seat ([`WatchedSeat`]).
fn serve_builtin(
    start_rx: std::sync::mpsc::Receiver<(UnitHost, Unit, unit_host::Terms, Instant)>,
    ready_tx: SyncSender<BuiltinFirst>,
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<()>, Condvar)>,
    rebuild: Rebuild,
    exit: ExitLatch,
) {
    let Ok((host, boxed, initial_terms, asked)) = start_rx.recv() else {
        return;
    };
    let mut built_rate = initial_terms.rate;
    let mut ready = Some(ready_tx);
    let mut ever_seated = false;
    // Counted from where the caller's wait started, not from this thread's start.
    let initial_deadline = asked + BUILTIN_INITIAL_SUBMIT_TIMEOUT;

    // Bounded like every push while the first answer is owed: delayed on the way (the port's lock),
    // it sends nothing once its caller may have stopped waiting.
    // Watched from before the first submit: from there the engine may hold the box.
    let mut seat = WatchedSeat { seat: BuiltinSeat::InTransit, exit, host: host.clone() };
    seat.seat = match host.submit_before(boxed, initial_terms, initial_deadline) {
        Ok(op) => BuiltinSeat::Installing { op },
        Err((returned, SubmitError::Stale | SubmitError::Reloading | SubmitError::Behind)) => BuiltinSeat::Owed { unit: returned },
        Err((returned, SubmitError::Closing)) => {
            drop(returned);
            host.release();
            send_first_answer(&mut ready, Err((FailClass::Host(Retry::Launch), "the host is closing".to_string())));
            return;
        }
        // A host add's SYNTH never replaces the player's source (D9).
        Err((returned, SubmitError::SourceTaken)) => {
            drop(returned);
            host.failed(unit_owner::SOURCE_TAKEN.to_string());
            host.release();
            send_first_answer(&mut ready, Err((FailClass::SourceTaken, unit_owner::SOURCE_TAKEN.to_string())));
            return;
        }
        Err((returned, err)) => {
            // PortFull, NoEngine, Removing, Superseded, Late on initial submit: fail immediately so the
            // caller releases the slot's order mutex and no background retry can enqueue out of order.
            drop(returned);
            let why = submit_error_reason(err);
            if !matches!(err, SubmitError::Superseded | SubmitError::Replaced | SubmitError::Removing) {
                host.failed(why.clone());
            }
            host.release();
            let class = if err == SubmitError::NoEngine { FailClass::Host(Retry::Device) } else { FailClass::Seat };
            send_first_answer(&mut ready, Err((class, why)));
            return;
        }
    };

    while !stop.load(Acquire) {
        #[cfg(test)]
        if let Some(hook) = BUILTIN_TURN.with(|t| t.borrow().clone()) {
            hook();
        }
        while let Some(back) = host.take_back() {
            match back {
                Back::Removed(unit) | Back::Superseded(unit) => {
                    drop(seat.seat.take_unit());
                    drop(unit);
                    host.release();
                    send_first_answer(&mut ready, Err((FailClass::Seat, "unit left before seating".to_string())));
                    return;
                }
                Back::Dismissed => {
                    drop(seat.seat.take_unit());
                    host.release();
                    send_first_answer(&mut ready, Err((FailClass::Seat, "unit dismissed before seating".to_string())));
                    return;
                }
                Back::Refused { unit, why } => {
                    let msg = refusal_reason(why);
                    if !ever_seated {
                        drop(seat.seat.take_unit());
                        drop(unit);
                        host.failed(msg.clone());
                        host.release();
                        send_first_answer(&mut ready, Err((FailClass::Seat, msg)));
                        return;
                    }
                    host.parked(msg);
                    seat.seat = BuiltinSeat::Parked { unit };
                }
                Back::Withdrawn { unit, .. } => {
                    ever_seated = true;
                    seat.seat = BuiltinSeat::Owed { unit };
                }
                Back::Evicted { unit, .. } => {
                    if matches!(seat.seat, BuiltinSeat::Installing { op } if host.poll(op) == OpState::Applied) {
                        ever_seated = true;
                        send_first_answer(&mut ready, Ok(Added::Seated));
                    }
                    seat.seat = BuiltinSeat::Owed { unit };
                }
            }
        }

        if matches!(seat.seat, BuiltinSeat::Owed { .. }) {
            let unit = seat.seat.take_unit().expect("checked Owed");
            // Only an add still owed its first answer fails fast: one answered `Waiting` was accepted
            // (its caller moved on), so a box a rebuild returns is offered to the new engine like a
            // seated one's, whenever that comes; a full port there keeps its place (`UnitHost::submit`).
            let answering = ready.is_some();
            if !ever_seated && answering && Instant::now() >= initial_deadline {
                drop(unit);
                let why = "built-in unit could not submit before timeout".to_string();
                host.failed(why.clone());
                host.release();
                send_first_answer(&mut ready, Err((FailClass::Seat, why)));
                return;
            }
            let terms = host.terms();
            let unit = match terms {
                Some(terms) if terms.rate != built_rate => match rebuild.build(host.id(), terms) {
                    Ok(rebuilt) => {
                        drop(unit);
                        built_rate = terms.rate;
                        rebuilt
                    }
                    Err(why) => {
                        let why = format!("could not build the unit again at {} Hz: {why}", terms.rate);
                        log::warn!("[chain_cmds] built-in unit {}: {why}", host.id());
                        if !ever_seated {
                            drop(unit);
                            host.failed(why.clone());
                            host.release();
                            send_first_answer(&mut ready, Err((FailClass::Plugin, why)));
                            return;
                        }
                        host.parked(why);
                        seat.seat = BuiltinSeat::Parked { unit };
                        continue;
                    }
                },
                _ => unit,
            };
            match terms {
                None => {
                    if !ever_seated && answering {
                        drop(unit);
                        let why = "no audio device is open".to_string();
                        host.failed(why.clone());
                        host.release();
                        send_first_answer(&mut ready, Err((FailClass::Host(Retry::Device), why)));
                        return;
                    }
                    seat.seat = BuiltinSeat::Owed { unit };
                }
                // While the first answer is owed the bound is judged where the push happens, under the
                // port's lock: an owner delayed on its way here (the lock, the box built again above)
                // never sends once its caller may have stopped waiting and released the slot's order.
                Some(terms) => match if !ever_seated && answering {
                    host.submit_before(unit, terms, initial_deadline)
                } else {
                    host.submit(unit, terms)
                } {
                    Ok(op) => {
                        seat.seat = BuiltinSeat::Installing { op };
                    }
                    Err((returned, err @ SubmitError::Late)) => {
                        drop(returned);
                        let why = submit_error_reason(err);
                        host.failed(why.clone());
                        host.release();
                        send_first_answer(&mut ready, Err((FailClass::Seat, why)));
                        return;
                    }
                    Err((returned, SubmitError::Refused(why))) => {
                        let msg = refusal_reason(why);
                        if !ever_seated {
                            drop(returned);
                            host.failed(msg.clone());
                            host.release();
                            send_first_answer(&mut ready, Err((FailClass::Seat, msg)));
                            return;
                        }
                        host.parked(msg);
                        seat.seat = BuiltinSeat::Parked { unit: returned };
                    }
                    Err((returned, err @ (SubmitError::PortFull | SubmitError::NoEngine))) if !ever_seated && answering => {
                        drop(returned);
                        let why = "the slot's engine port is full".to_string();
                        host.failed(why.clone());
                        host.release();
                        let class = if err == SubmitError::NoEngine { FailClass::Host(Retry::Device) } else { FailClass::Seat };
                        send_first_answer(&mut ready, Err((class, why)));
                        return;
                    }
                    Err((returned, SubmitError::Stale | SubmitError::NoEngine | SubmitError::PortFull | SubmitError::Reloading | SubmitError::Behind)) => {
                        seat.seat = BuiltinSeat::Owed { unit: returned };
                    }
                    Err((returned, SubmitError::Removing)) => {
                        if !ever_seated {
                            drop(returned);
                            host.release();
                            send_first_answer(&mut ready, Err((FailClass::Seat, submit_error_reason(SubmitError::Removing))));
                            return;
                        }
                        seat.seat = BuiltinSeat::Removing { unit: returned };
                    }
                    Err((returned, SubmitError::Closing)) => {
                        if !ever_seated {
                            drop(returned);
                            host.release();
                            send_first_answer(&mut ready, Err((FailClass::Host(Retry::Launch), "the host is closing".to_string())));
                            return;
                        }
                        seat.seat = BuiltinSeat::Closing { unit: returned };
                    }
                    Err((returned, SubmitError::SourceTaken)) => {
                        if !ever_seated {
                            drop(returned);
                            host.failed(unit_owner::SOURCE_TAKEN.to_string());
                            host.release();
                            send_first_answer(&mut ready, Err((FailClass::SourceTaken, unit_owner::SOURCE_TAKEN.to_string())));
                            return;
                        }
                        host.parked(unit_owner::SOURCE_TAKEN.to_string());
                        seat.seat = BuiltinSeat::Parked { unit: returned };
                    }
                    Err((returned, err @ (SubmitError::Superseded | SubmitError::Replaced))) => {
                        drop(returned);
                        host.release();
                        send_first_answer(&mut ready, Err((FailClass::Seat, submit_error_reason(err))));
                        return;
                    }
                },
            }
        }

        if let BuiltinSeat::Installing { op } = seat.seat {
            match host.poll(op) {
                OpState::Applied => {
                    seat.seat = BuiltinSeat::Seated;
                    ever_seated = true;
                    send_first_answer(&mut ready, Ok(Added::Seated));
                }
                OpState::Held => {
                    send_first_answer(&mut ready, Ok(Added::Waiting));
                }
                OpState::Pending if host.held() => {
                    send_first_answer(&mut ready, Ok(Added::Waiting));
                }
                OpState::Pending | OpState::Refused(_) | OpState::Rebuilt => {}
            }
        }

        let poll = if ready.is_some() { Duration::from_millis(1) } else { BUILTIN_POLL };
        let guard = wake.0.lock().unwrap_or_else(|e| e.into_inner());
        if !stop.load(Acquire) {
            let _ = wake.1.wait_timeout(guard, poll);
        }
    }

    // Stop requested: drain anything returned (or held in Leave::Pending), waiting up to
    // `BUILTIN_STOP_RETURN_TIMEOUT` while an engine still runs so a removed unit finishing its
    // fade-out is collected rather than abandoned, then release the reservation.
    let pending_op = match seat.seat {
        BuiltinSeat::Installing { op } => Some(op),
        _ => None,
    };
    let mut have_box = seat.seat.take_unit().is_some();
    let mut dismissed = false;
    let drain_shutdown = |have_box: &mut bool, dismissed: &mut bool| {
        while let Some(back) = host.take_back_for_shutdown() {
            match back {
                Back::Removed(u)
                | Back::Superseded(u)
                | Back::Withdrawn { unit: u, .. }
                | Back::Evicted { unit: u, .. }
                | Back::Refused { unit: u, .. } => {
                    drop(u);
                    *have_box = true;
                }
                Back::Dismissed => {
                    *dismissed = true;
                }
            }
        }
    };
    if let Some(op) = pending_op {
        let _ = host.poll(op);
    }
    drain_shutdown(&mut have_box, &mut dismissed);
    if !have_box && !dismissed && host.terms().is_some() && host.removal_in_flight() {
        let deadline = Instant::now() + BUILTIN_STOP_RETURN_TIMEOUT;
        while !have_box && !dismissed && Instant::now() < deadline {
            if let Some(op) = pending_op {
                let _ = host.poll(op);
            }
            drain_shutdown(&mut have_box, &mut dismissed);
            if have_box || dismissed || host.terms().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        drain_shutdown(&mut have_box, &mut dismissed);
    }
    if !have_box && !dismissed {
        // The box stays in the engine: this attempt's latch never sets (D5, D6).
        seat.exit.abandon();
        host.abandon();
    }
    host.release();
    send_first_answer(&mut ready, Err((FailClass::Host(Retry::Launch), "the host is closing".to_string())));
}

/// A command's work on the runtime's blocking pool, reading the one shared `PluginHostState` there (as
/// `host/commands.rs`' `blocking`). A task that failed (it panicked) is the host's fault.
async fn blocking<T: Send + 'static>(
    app: tauri::AppHandle,
    op: &'static str,
    work: impl FnOnce(&'static EngineApp, &PluginHostState) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        work(engine()?, &app.state::<PluginHostState>())
    })
    .await
    .map_err(|e| format!("{op} task: {e}"))?
}

fn window_sink(window: tauri::WebviewWindow, unit: UnitId) -> EventSink {
    Arc::new(move |event| {
        let (name, payload) = chain_event(unit, event);
        let _ = window.emit(name, payload);
    })
}

/// Reserve `unit` across both slots, build it, hand it over at plate index `at` (a source goes to the
/// head, replacing a seated one); settles on the engine's answer. Rejects at once for a reserved id or a
/// full chain, and on a failed load, or if the first answer does not arrive in time.
#[tauri::command]
pub async fn chain_add(
    slot: u8,
    unit: UnitId,
    spec: UnitSpec,
    at: usize,
    tone_token: Option<u32>,
    frontend_epoch: u32,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<Added, String> {
    blocking(app, "chain_add", move |app, state| {
        let host = app.host()?;
        // The main window's handle (a floating CLAP editor's transient parent); Linux passes none.
        #[cfg(windows)]
        let parent = window.hwnd().map(|h| h.0 as usize).unwrap_or(0);
        #[cfg(not(windows))]
        let parent = 0;
        let sink = window_sink(window, unit);
        let open = |format: PluginFormat, plugin: &PluginRef, unit_host: UnitHost, sink: EventSink, tone: Option<ToneBinding>| {
            unit_owner::load_unit(format, plugin.path.clone(), plugin.id.clone(), unit_host, parent, sink, tone)
        };
        let added = app.chains.add(
            &host,
            (state, frontend_epoch),
            &app.slots,
            app.tones.as_ref(),
            usize::from(slot),
            unit,
            spec,
            at,
            tone_token,
            sink,
            &open,
        );
        // The slot's seated SYNTH may have changed (a source replaces the head; the id may be one a
        // removed SYNTH had): native MIDI's router forgets the picks it kept, whatever the outcome, so the
        // next pick is sent (an extra one only re-sends what the SYNTH already plays).
        forget_picks(app, Some(slot), unit);
        if added.is_ok() {
            app.rig.let_go(usize::from(slot));
        }
        added
    })
    .await
}

/// A slot's seated SYNTH may have changed: native MIDI's router forgets the picks it kept for `slot` and
/// for `unit` (`MidiHost::forget_picks`). Nothing when native MIDI does not run.
pub(crate) fn forget_picks(app: &EngineApp, slot: Option<u8>, unit: UnitId) {
    let _ = app.with_midi(|midi| midi.forget_picks(slot, unit));
}

/// Remove `unit`; settles on the removal's `Applied` (a failed add's plate goes at once).
#[tauri::command]
pub async fn chain_remove(unit: UnitId, frontend_epoch: u32, app: tauri::AppHandle) -> Result<(), String> {
    blocking(app, "chain_remove", move |app, state| {
        let host = app.host()?;
        let slot = find_unit_slot(&host, unit);
        let removed = app.chains.remove(&host, (state, frontend_epoch), unit);
        forget_picks(app, None, unit);
        if let (Ok(()), Ok(slot)) = (&removed, slot) {
            app.rig.let_go(slot);
        }
        removed
    })
    .await
}

/// A fresh instance of `plugin` under the same id, place and bypass, if `unit` is still that plugin and
/// was not re-added since `since` (a `chains` frame's `seq`, `EngineHost::told`); the load applies
/// `tone_token`.
#[tauri::command]
pub async fn chain_reload(
    unit: UnitId,
    plugin: PluginRef,
    since: u64,
    tone_token: u32,
    frontend_epoch: u32,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<Reloaded, String> {
    blocking(app, "chain_reload", move |app, state| {
        let host = app.host()?;
        // The main window's handle (a floating CLAP editor's transient parent); Linux passes none.
        #[cfg(windows)]
        let parent = window.hwnd().map(|h| h.0 as usize).unwrap_or(0);
        #[cfg(not(windows))]
        let parent = 0;
        let sink = window_sink(window, unit);
        let open = |format: PluginFormat, plugin: &PluginRef, unit_host: UnitHost, sink: EventSink, tone: Option<ToneBinding>| {
            unit_owner::load_unit(format, plugin.path.clone(), plugin.id.clone(), unit_host, parent, sink, tone)
        };
        app.chains.reload(
            &host,
            (state, frontend_epoch),
            app.tones.as_ref(),
            unit,
            plugin,
            since,
            tone_token,
            sink,
            &open,
        )
    })
    .await
}

/// Move `unit` to plate index `to` in its own chain (no move across slots).
#[tauri::command]
pub async fn chain_move(unit: UnitId, to: usize, frontend_epoch: u32, app: tauri::AppHandle) -> Result<(), String> {
    blocking(app, "chain_move", move |app, state| {
        let host = app.host()?;
        app.chains.move_unit(&host, (state, frontend_epoch), unit, to)
    })
    .await
}

/// Open `unit`'s editor on its owner thread (one editor per plugin file at a time: the affinity table).
#[tauri::command]
pub async fn chain_open_editor(unit: UnitId, frontend_epoch: u32, app: tauri::AppHandle) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    crate::host::place_editor_windows(&app).await;
    blocking(app, "chain_open_editor", move |app, state| {
        let host = app.host()?;
        app.chains.open_editor(&host, (state, frontend_epoch), unit)
    })
    .await
}

/// Close `unit`'s editor. Idempotent.
#[tauri::command]
pub async fn chain_close_editor(unit: UnitId, frontend_epoch: u32, app: tauri::AppHandle) -> Result<(), String> {
    blocking(app, "chain_close_editor", move |app, state| {
        let host = app.host()?;
        app.chains.close_editor(&host, (state, frontend_epoch), unit)
    })
    .await
}

/// `unit`'s plugin parameters (stable ids, ranges, live values), from its owner thread.
#[tauri::command]
pub async fn chain_list_params(
    unit: UnitId,
    frontend_epoch: u32,
    app: tauri::AppHandle,
) -> Result<Vec<ParamDesc>, String> {
    blocking(app, "chain_list_params", move |app, state| {
        let host = app.host()?;
        app.chains.list_params(&host, (state, frontend_epoch), unit)
    })
    .await
}

/// Set one of `unit`'s plugin parameters; `param_id` must be one it listed.
#[tauri::command]
pub async fn chain_set_param(
    unit: UnitId,
    param_id: u32,
    value: f64,
    frontend_epoch: u32,
    app: tauri::AppHandle,
) -> Result<(), String> {
    blocking(app, "chain_set_param", move |app, state| {
        let host = app.host()?;
        app.chains.set_param(&host, (state, frontend_epoch), unit, param_id, value)
    })
    .await
}

/// Save `unit`'s tone now, through its owner, and answer the tone file's bytes as the raw response
/// (empty: the plugin keeps no state).
#[tauri::command]
pub async fn chain_tone_take(
    unit: UnitId,
    frontend_epoch: u32,
    app: tauri::AppHandle,
) -> Result<tauri::ipc::Response, String> {
    let bytes: Vec<u8> = blocking(app, "chain_tone_take", move |app, state| {
        let host = app.host()?;
        app.chains.tone_take(&host, (state, frontend_epoch), unit)
    })
    .await?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Park a session's tone for the units it may go to. The raw request body is the tone file's bytes;
/// headers: `slot`, `plugin` (`{ format, path, id }` as JSON, ASCII with `\u` escapes, as
/// `plugin_tone_import`), `unit` (optional: the unit the session saved it for), `epoch`. The tone is
/// checked against `plugin` and nothing is written unless no unit matches (then it becomes the slot's
/// file, token `null`). With `named: 1` the tone is always parked for a new unit instead.
#[tauri::command]
pub async fn chain_tone_import(request: tauri::ipc::Request<'_>, app: tauri::AppHandle) -> Result<ChainToneImport, String> {
    let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok());
    let named = header("named") == Some("1");
    let slot: u8 = header("slot").and_then(|v| v.parse().ok()).ok_or("chain_tone_import needs a slot header")?;
    let plugin: PluginRef = header("plugin")
        .and_then(|v| serde_json::from_str(v).ok())
        .ok_or("chain_tone_import needs the plugin the session names (a plugin header)")?;
    let unit: Option<UnitId> = match header("unit") {
        Some(v) => Some(v.parse().map_err(|_| "chain_tone_import's unit header is no unit id")?),
        None => None,
    };
    let epoch: u32 = header("epoch").and_then(|v| v.parse().ok()).ok_or("chain_tone_import needs an epoch header")?;
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("chain_tone_import takes the tone file's bytes as the raw request body".to_string());
    };
    let bytes = bytes.clone();
    blocking(app, "chain_tone_import", move |app, state| {
        let host = app.host()?;
        if named {
            return app.chains.park_named((state, epoch), app.tones.as_ref(), usize::from(slot), &bytes, &plugin);
        }
        app.chains
            .tone_import(&host, (state, epoch), app.tones.as_ref(), usize::from(slot), &bytes, &plugin, unit)
    })
    .await
}

/// The reload a tone import answered `token` for did not happen: drop the tone parked for it.
#[tauri::command]
pub async fn chain_tone_forget(token: u32, frontend_epoch: u32, app: tauri::AppHandle) -> Result<(), String> {
    blocking(app, "chain_tone_forget", move |app, state| {
        app.chains.tone_forget((state, frontend_epoch), token)
    })
    .await
}
