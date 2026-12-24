//! OWNS: recalling a named sound («My sounds», `chain_recall`): a slot's whole chain exchanged for a saved
//! one, in one call. Either the new sound plays whole, or the old chain is back under its own unit ids with
//! its latest tones and values, and no plugin's slot default moved. The page sends the saved units and
//! draws what the feed says.
//!
//! **The order.** What can be refused is refused first, with nothing changed. Then the new sound is
//! prepared beside the old one, which plays on, live input included: every unit is loaded with its settings and
//! activated on its own owner thread, and waits there with no plate ([`Chains::stage`]). One that fails here is
//! put away with the rest, and the old chain was never touched. Then every old plugin's tone
//! is saved through its owner (one that answers no settings refuses the recall: it could not come back as it
//! was), the slot is projected as it stands and written at once, and the rig holds that record ([`Hold`]):
//! from here on every projection, a tick's and close's alike, writes the old chain for the slot, so a crash,
//! a kill or a quit in the middle restores it at the next launch. Then the exchange: every old unit out, its
//! files kept, and every new one in, in one block of the engine, with its own crossfades
//! ([`EngineHost::exchange`]). The slot's level goes with it; a lower one goes [`LEVEL_LEAD`] ahead, so the new
//! sound never enters at the old one's.
//!
//! - **It worked:** the hold goes, and with it every unit the restore still kept there with no plate (its
//!   plugin was missing at launch), so none of them comes back ahead of the sound. The new chain is written,
//!   and only once that write is confirmed, and the old owners ended behind the sound that already plays, do
//!   the old units' tones retire into the slot's files, as a removal's do. A write that failed leaves the old
//!   files (the tick tries the record again), and the sound stays.
//! - **It failed:** what was added goes with its files, and the old units that left come back from the held
//!   record under their own ids, each loading its own file, as a prepared sound does. If one of
//!   them cannot, its own settings refused included, the hold stands: a restart restores the old chain,
//!   unless the player adds or removes a unit in the slot first ([`Rig::let_go`]). An old plugin that
//!   already played without its stored settings may come back that way.
//!
//! **An editor's window comes first.** A plugin file the leaving chain holds may bind its editor to its first
//! load ([`binds_window`], D29): loaded beside it, the new unit would have no window. Such a unit is prepared
//! once the old chain has left and ended, so the slot is silent meanwhile, and the player's input must not be
//! live: [`Recall::run`] answers false, nothing changed, until its caller says the slot is `quiet`.
//!
//! **A take** that runs refuses the recall, up to the moment of the exchange. One that begins in the exchange's
//! own block delays it: it keeps the old chain whole, and the sound follows when it ends, however long it is; no wait
//! here counts the time a slot is held, but for one that a lost device leaves with no engine
//! ([`Recall::playing`]). While the recall runs, the player's edits of that slot's chain are refused
//! (`Chains::begin_recall`).
//!
//! **Locks.** None is held across a wait: the chain host's are its own calls', and the rig's `turn` covers
//! one projection and its write (`mod.rs`). A process with no record (another one owns it, no data folder)
//! recalls all the same, with nothing to protect it from a crash.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering::Acquire;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lf_engine::{Command, InstallToken, LaneState, TimedCommand, UnitId, UnitKind, MAX_UNITS, SLOT_COUNT, TRACK_COUNT};
use lf_rig::{Commit, Event, Plan, RigRecord, SlotRecord, UnitRecord, Version1};
use serde::Deserialize;

use super::host::{unit_spec, AppLoader, Loader};
use super::restore::Turn;
use super::super::chain::{PlateState, PluginRef, UnitSpec, UnitState};
use super::super::chain_cmds::{binds_window, current_document, fail_why, Chains, LoadTone};
use super::super::plugins::EngineSlot;
use super::super::unit_host::{drain_if_stale, service_if_idle, Spec, UnitHost, GATE_DEADLINE};
use super::super::EngineHost;
use super::{blocking, lock, Rig, RigModel};
use crate::host::engine_slot::{EventSink, PluginFormat};
use crate::host::tone::{NotStored, ToneBinding, ToneKey, ToneStore};
use crate::host::PluginHostState;

/// How long a recall waits for the launch's restore to end. A plugin's load leaves the crash marker
/// [`lf_rig::SETTLE`] after it seated.
const RESTORE_WAIT: Duration = Duration::from_secs(5);
/// How often a wait here looks again.
const POLL: Duration = Duration::from_millis(10);
/// How long a lower slot level goes ahead of the sound it belongs to: the engine glides to it (12 ms).
const LEVEL_LEAD: Duration = Duration::from_millis(30);

const CLOSING: &str = "the host is closing";
const RESTORING: &str = "BleepLoop is still restoring your rig. Try again in a moment.";
const UNSETTLED: &str = "Wait for the chain to settle or remove failed units first.";
const NO_DEVICE: &str = "No audio device is open.";
const TAKE: &str = "Finish the take first.";

/// One unit of the sound to recall: what `chain_add` takes, and the role the sound was saved with.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallUnit {
    pub(crate) id: UnitId,
    pub(crate) spec: UnitSpec,
    pub(crate) source: bool,
    /// A plugin's saved tone, parked (`chain_tone_import`, `named`).
    #[serde(default)]
    pub(crate) tone_token: Option<u32>,
}

/// What a slot is written as while a recall has it, whatever its plates show.
pub(super) struct Hold {
    /// The slot as the recall found it.
    pub(super) record: SlotRecord,
    /// Its units that had plates, in chain order: what comes back if the sound fails. A unit the restore
    /// keeps without a plate (its plugin is missing) is in `record` alone.
    back: Vec<UnitRecord>,
    /// The recall is over and could not put the old chain back.
    stands: bool,
}

/// The chain a recall replaces.
struct Old {
    /// [`Hold::back`].
    back: Vec<UnitRecord>,
    /// The rest of the held record, `pending` too: what a sound that works ends with no plate to take out.
    absent: Vec<UnitRecord>,
}

impl Rig {
    /// Whether the launch's restore is over and its crash marker gone from disk: one that still names an
    /// old unit would make the next launch forget it. True with no record to restore; false before the
    /// page opened the rig.
    fn restored(&self) -> bool {
        let opened = {
            let disk = lock(&self.disk);
            disk.store.is_some() || disk.closed
        };
        let inner = lock(&self.inner);
        match inner.stored {
            Some(_) => self.host.is_none() || inner.restore.done(),
            None => opened,
        }
    }

    /// Write `slot` as it stands now, and from here on, until [`Rig::release`]; answers the chain found
    /// there. An error leaves nothing held. A hold that still stands (an earlier recall could not put its
    /// old chain back) stays the one to go back to.
    fn hold(&self, host: &EngineHost, slot: usize) -> Result<Old, String> {
        let _turn = lock(&self.turn);
        let (held, view) = (RigModel::gains(host), RigModel::view(host));
        let plates: Vec<UnitId> = view.slots[slot].iter().map(|p| p.id).collect();
        let kept = lock(&self.inner).stored.is_some();
        let record = if kept {
            let record = self.judge(Turn::default(), held, view, false).ok_or(CLOSING)?;
            match self.store_now(&record) {
                Some(Commit::Committed) => record,
                Some(Commit::Failed { why, .. }) => return Err(format!("The chain in this slot could not be saved first: {why}")),
                Some(Commit::Refused(_)) | None => return Err(CLOSING.to_string()),
            }
        } else {
            let slot = || SlotRecord { volume: 1.0, units: Vec::new(), pending: Vec::new() };
            lf_rig::project(&RigRecord { version: Version1, slots: [slot(), slot()] }, &Plan::default(), &view, held)
        };
        let found = &record.slots[slot];
        if plates.iter().any(|id| found.units.iter().all(|u| u.id != *id)) {
            return Err(UNSETTLED.to_string());
        }
        let mut inner = lock(&self.inner);
        let hold = inner.holds[slot].get_or_insert_with(|| Hold {
            record: found.clone(),
            back: found.units.iter().filter(|u| plates.contains(&u.id)).cloned().collect(),
            stands: false,
        });
        hold.stands = false;
        let SlotRecord { units, pending, .. } = &hold.record;
        let absent = units.iter().chain(pending).filter(|u| hold.back.iter().all(|b| b.id != u.id)).cloned().collect();
        Ok(Old { back: hold.back.clone(), absent })
    }

    /// The recall is over: `slot` is written as its plates stand, now. If the sound plays (`worked`), the
    /// restore keeps nothing there any more; else it keeps what it kept. True once that is on disk, or when
    /// this process keeps no record. A failed write is the tick's to try again. Once close began nothing
    /// is let go: close writes the hold.
    fn release(&self, host: &EngineHost, slot: usize, worked: bool) -> bool {
        let _turn = lock(&self.turn);
        {
            let mut inner = lock(&self.inner);
            if self.closing.load(Acquire) {
                return false;
            }
            let hold = inner.holds[slot].take();
            if inner.stored.is_none() {
                return true;
            }
            // Under the same `inner` as the hold: a close that comes now writes both or neither.
            let over = if worked { Some(Event::Replaced { slot }) } else { hold.map(|h| Event::PutBack { slot, units: h.record.units }) };
            let actions = over.map(|event| inner.restore.handle(event));
            debug_assert!(actions.is_none_or(|a| a.is_empty()), "a recall's end answers no action");
        }
        let (held, view) = (RigModel::gains(host), RigModel::view(host));
        let Some(record) = self.judge(Turn::default(), held, view, false) else { return false };
        match self.store_now(&record) {
            Some(Commit::Committed) => true,
            Some(Commit::Failed { why, .. }) => {
                log::warn!("[rig] the chain after a recall was not written ({why}); trying again at each tick");
                false
            }
            Some(Commit::Refused(_)) | None => false,
        }
    }

    /// The old chain of `slot` could not be put back: its hold stands. Whether a restart brings it back.
    fn stand(&self, slot: usize) -> bool {
        let mut inner = lock(&self.inner);
        if let Some(hold) = &mut inner.holds[slot] {
            hold.stands = true;
        }
        inner.stored.is_some()
    }

    /// The player added or removed a unit in `slot`: a chain a recall could not put back gives way to what
    /// is there now, written at the next tick. A recall that runs keeps its hold.
    pub(crate) fn let_go(&self, slot: usize) {
        let mut inner = lock(&self.inner);
        if inner.holds.get(slot).is_some_and(|hold| hold.as_ref().is_some_and(|h| h.stands)) {
            inner.holds[slot] = None;
        }
    }
}

/// What a recall works on: the app's parts, or a test's.
pub(crate) struct Recall<'a> {
    pub(crate) rig: &'a Rig,
    pub(crate) host: &'a EngineHost,
    pub(crate) chains: &'a Chains,
    pub(crate) slots: &'a Mutex<[EngineSlot; SLOT_COUNT]>,
    pub(crate) tones: Option<&'a ToneStore>,
    pub(crate) loader: &'a dyn Loader,
}

impl Recall<'_> {
    /// Exchange `slot`'s chain for `units` at `level` (the module doc): true once it plays, false if the slot
    /// must be `quiet` first. An error is the reason, for the player.
    pub(crate) fn run(&self, doc: (&PluginHostState, u32), slot: usize, units: &[RecallUnit], level: f64, quiet: bool) -> Result<bool, String> {
        current_document(doc.0, doc.1)?;
        if slot >= SLOT_COUNT {
            return Err(format!("no slot {slot}"));
        }
        let _slot = self.chains.begin_recall(slot)?;
        self.check(units)?;
        self.wait_restored()?;
        // Again: the scan in `check` and the wait may take seconds, and nothing is changed yet.
        current_document(doc.0, doc.1)?;
        let leaving = self.settled(slot)?;
        self.no_take()?;
        let binds = |unit: &&RecallUnit| {
            unit.spec.plugin.as_ref().is_some_and(|p| binds_window(p) && leaving.iter().any(|old| old.plugin.as_ref().is_some_and(|q| q.path == p.path)))
        };
        let (late, early): (Vec<&RecallUnit>, Vec<&RecallUnit>) = units.iter().partition(binds);
        if !late.is_empty() && !quiet {
            return Ok(false);
        }
        // The old plugins that play without their stored settings, which their load could not restore.
        let mut toneless = BTreeSet::new();
        let held = self.prepare(slot, &early).and_then(|()| self.save(slot, &mut toneless)).and_then(|()| {
            // An edit the engine applied and its event ring still holds is one of the old chain's values.
            RigModel::wait_feed(self.host);
            self.rig.hold(self.host, slot)
        });
        let old = match held {
            Ok(old) => old,
            Err(why) => {
                self.put_away(units, Vec::new());
                return Err(why);
            }
        };
        let before = self.level(slot);
        let mut taken = Vec::new();
        if let Err(why) = self.exchange(slot, units, &late, level, &mut taken) {
            return Err(self.put_back(slot, units, &old.back, &toneless, before, taken, why));
        }
        let stored = self.rig.release(self.host, slot, true);
        self.chains.wait_departed(self.host, &taken);
        if stored {
            // Last first, and the ones that played after the rest: of one plugin's tones the slot keeps the
            // last to end.
            self.retire(slot, old.absent.iter().rev().chain(old.back.iter().rev()));
        }
        Ok(true)
    }

    /// Save every old plugin's tone, so it can come back as it is.
    fn save(&self, slot: usize, toneless: &mut BTreeSet<UnitId>) -> Result<(), String> {
        for unit in self.settled(slot)?.iter().filter(|u| u.kind == UnitKind::Plugin) {
            if self.tones.is_none() {
                return Err("There is no folder to keep this slot's plugin settings in.".to_string());
            }
            let unsaved = |why: String| format!("{}'s settings could not be saved first: {why}", unit.name);
            let saved = self.chains.save_tone(self.host, unit.id).map_err(unsaved)?;
            match saved.not_stored {
                // No tone file at all: the plugin keeps no state. One that is empty is a state like any other.
                _ if saved.bytes.is_empty() => return Err(format!("{} did not provide its settings. The sound was not loaded.", unit.name)),
                Some(why @ NotStored::Superseded) => return Err(unsaved(why.to_string())),
                Some(NotStored::Unrestored) => _ = toneless.insert(unit.id),
                None => {}
            }
        }
        Ok(())
    }

    /// What `units` alone can be refused for (by the host's own rules, as `chain_add` asks them), and the engine.
    fn check(&self, units: &[RecallUnit]) -> Result<(), String> {
        if units.len() > MAX_UNITS {
            return Err(format!("a chain seats at most {MAX_UNITS} units"));
        }
        let mut ids = BTreeSet::new();
        for unit in units {
            self.chains.admits(&unit.spec)?;
            if let (Spec::Plugin(plugin), _) = unit.spec.clone().into_spec()? {
                if !unit.tone_token.is_some_and(|token| self.chains.tone_parked(token, &plugin)) {
                    return Err("The saved plugin settings were not handed over. Try again.".to_string());
                }
            }
            let state = lock(&self.host.core.state);
            if unit.id == 0 || !ids.insert(unit.id) || state.table.is_id_reserved(unit.id) || state.model.find_plate(unit.id).is_some() {
                return Err("A unit ID was already in use. Try again.".to_string());
            }
        }
        if self.closing() {
            return Err(CLOSING.to_string());
        }
        // The old chain would go and neither sound could load.
        if self.host.device().is_none() {
            return Err(NO_DEVICE.to_string());
        }
        Ok(())
    }

    fn wait_restored(&self) -> Result<(), String> {
        let deadline = Instant::now() + RESTORE_WAIT;
        while !self.rig.restored() {
            if self.closing() {
                return Err(CLOSING.to_string());
            }
            if Instant::now() >= deadline {
                return Err(RESTORING.to_string());
            }
            std::thread::sleep(POLL);
        }
        Ok(())
    }

    /// `slot`'s units, each of them in the engine with nothing under way.
    fn settled(&self, slot: usize) -> Result<Vec<UnitState>, String> {
        let chain = lock(&self.host.core.state).model.snapshot().chains[slot].clone();
        let settled = |u: &UnitState| u.state == PlateState::Seated && !u.held && !u.parked && !u.reloading;
        if chain.held || !chain.units.iter().all(settled) {
            return Err(UNSETTLED.to_string());
        }
        Ok(chain.units)
    }

    fn ids(&self, slot: usize) -> Vec<UnitId> {
        self.units(slot).iter().map(|u| u.id).collect()
    }

    fn units(&self, slot: usize) -> Vec<UnitState> {
        lock(&self.host.core.state).model.snapshot().chains[slot].units.clone()
    }

    /// The app closes: nothing more is changed.
    fn closing(&self) -> bool {
        self.rig.closing.load(Acquire) || self.host.core.closing.load(Acquire)
    }

    fn open(&self) -> Result<(), String> {
        if self.closing() { Err(CLOSING.to_string()) } else { Ok(()) }
    }

    /// Refused while a track records or overdubs, as the engine's last block left it.
    fn no_take(&self) -> Result<(), String> {
        let taking = lock(&self.host.core.ends).as_ref().is_some_and(|ends| {
            (0..TRACK_COUNT).any(|i| matches!(ends.overview.lane(i).state, LaneState::Recording | LaneState::Overdubbing))
        });
        if taking { Err(TAKE.to_string()) } else { Ok(()) }
    }

    fn level(&self, slot: usize) -> f64 {
        RigModel::gains(self.host)[slot].unwrap_or(1.0)
    }

    fn set_level(&self, slot: usize, level: f64) {
        // A full ring: the page sends the level again once the sound plays.
        if self.host.send(TimedCommand { frame: None, command: Command::SetSlotGain(slot as u8, level as f32) }).is_err() {
            log::warn!("[rig] slot {}: a sound's level was not taken", slot + 1);
        }
    }

    /// The old units out, the new ones in, `late` prepared in between. `taken`: the installs taken out so far.
    fn exchange(&self, slot: usize, units: &[RecallUnit], late: &[&RecallUnit], level: f64, taken: &mut Vec<InstallToken>) -> Result<(), String> {
        let ids: Vec<UnitId> = units.iter().map(|u| u.id).collect();
        if !late.is_empty() {
            self.no_take()?;
            self.swap(slot, &self.ids(slot), &[], None, taken)?;
            // The next load of a plugin file owns its editor once the ones before it ended.
            self.chains.wait_departed(self.host, taken);
            self.prepare(slot, late)?;
        }
        let old = self.ids(slot);
        if (level as f32) < self.level(slot) as f32 {
            self.set_level(slot, level);
            if !old.is_empty() {
                std::thread::sleep(LEVEL_LEAD);
            }
        }
        if late.is_empty() {
            self.no_take()?;
        }
        self.swap(slot, &old, &ids, Some(level), taken)?;
        self.playing(slot, &ids)
    }

    /// Load `units` in the background, each up to where it would enter the engine.
    fn prepare(&self, slot: usize, units: &[&RecallUnit]) -> Result<(), String> {
        for unit in units {
            self.stage(slot, unit.id, unit.spec.clone(), unit.tone_token.map_or(LoadTone::Stored, LoadTone::Parked))?;
            if let Some(found) = self.host.staged(unit.id).filter(|found| found.source != unit.source) {
                return Err(format!("{} no longer works the same way.", found.name));
            }
        }
        Ok(())
    }

    fn stage(&self, slot: usize, id: UnitId, spec: UnitSpec, load_tone: LoadTone) -> Result<(), String> {
        self.open()?;
        let open = |format: PluginFormat, plugin: &PluginRef, unit: UnitHost, sink: EventSink, tone: Option<ToneBinding>| {
            self.loader.open(format, plugin, unit, sink, tone, None)
        };
        self.chains.stage(self.host, self.slots, self.tones, slot, id, spec, load_tone, self.loader.sink(id), &open).map(drop).map_err(fail_why)
    }

    /// The units `out` of `slot` out and the prepared ones `into` in, with `level`, in one go once all are
    /// ready; answers when the ones that leave have left.
    fn swap(&self, slot: usize, out: &[UnitId], into: &[UnitId], level: Option<f64>, taken: &mut Vec<InstallToken>) -> Result<(), String> {
        let asked = Instant::now();
        let removed = loop {
            self.open()?;
            if let Some(removed) = self.chains.exchange(self.host, slot, out, into)? {
                break removed;
            }
            // A plugin that asks for a restart at every activation is never ready.
            if asked.elapsed() >= GATE_DEADLINE {
                return Err(if self.host.device().is_some() { "A plugin did not get ready in time." } else { NO_DEVICE }.to_string());
            }
            std::thread::sleep(POLL);
        };
        if let Some(level) = level {
            self.set_level(slot, level);
        }
        taken.extend(self.chains.taken_out(self.host, removed)?);
        out.iter().chain(into).for_each(|&id| self.loader.added(slot, id));
        Ok(())
    }

    /// Wait until each of `ids` plays, however long a take holds it. With no device for [`GATE_DEADLINE`] it
    /// is over: after a fault there is no engine to seat the unit, nor one whose edits expire its plate.
    fn playing(&self, slot: usize, ids: &[UnitId]) -> Result<(), String> {
        let mut device_seen = Instant::now();
        for &id in ids {
            loop {
                service_if_idle(&self.host.core);
                drain_if_stale(&self.host.core);
                match self.units(slot).into_iter().find(|u| u.id == id) {
                    Some(unit) if unit.state == PlateState::Seated => break,
                    Some(unit) if unit.state == PlateState::Failed => {
                        return Err(unit.error.unwrap_or_else(|| format!("{} did not load", unit.name)));
                    }
                    Some(_) => {}
                    None => return Err("A unit left the chain while it loaded.".to_string()),
                }
                self.open()?;
                if self.host.device().is_some() {
                    device_seen = Instant::now();
                } else if device_seen.elapsed() >= GATE_DEADLINE {
                    return Err(NO_DEVICE.to_string());
                }
                std::thread::sleep(POLL);
            }
        }
        Ok(())
    }

    /// End what is prepared of `units`, and wait for it and the owners of `taken`: the sound left no file, and
    /// the ids are free.
    fn put_away(&self, units: &[RecallUnit], mut taken: Vec<InstallToken>) {
        taken.extend(self.chains.unstage(self.host, units.iter().map(|u| u.id)));
        self.chains.wait_departed(self.host, &taken);
        if let Some(tones) = self.tones {
            units.iter().for_each(|unit| tones.discard(unit.id));
        }
    }

    /// The new chain is on disk: the tones of the `old` units end as a removal's do, in this order.
    fn retire<'u>(&self, slot: usize, old: impl Iterator<Item = &'u UnitRecord>) {
        let Some(tones) = self.tones else { return };
        for unit in old {
            let Some(identity) = unit_spec(unit).plugin else { continue };
            let key = ToneKey::Unit { unit: unit.id, slot, identity };
            if let Err(e) = tones.retire(&key, tones.revision_key(&key)) {
                log::warn!("[rig] unit {}'s tone was not retired after a recall: {e}", unit.id);
            }
        }
    }

    /// The sound failed for `why`: what left of the old chain back, each plugin with its own settings unless it
    /// already played without them (`toneless`), at the old `level`, and the answer for the player.
    #[allow(clippy::too_many_arguments)]
    fn put_back(&self, slot: usize, units: &[RecallUnit], old: &[UnitRecord], toneless: &BTreeSet<UnitId>, level: f64, mut taken: Vec<InstallToken>, why: String) -> String {
        if self.closing() {
            return why;
        }
        log::warn!("[rig] slot {}: a sound did not load ({why}); keeping the old chain", slot + 1);
        let back = || -> Result<(), String> {
            let (stayed, came): (Vec<UnitId>, Vec<UnitId>) = self.ids(slot).into_iter().partition(|id| old.iter().any(|u| u.id == *id));
            if !came.is_empty() {
                self.swap(slot, &came, &[], None, &mut taken)?;
            }
            self.put_away(units, taken);
            let mut gone = Vec::new();
            for unit in old.iter().filter(|u| !stayed.contains(&u.id)) {
                let load_tone = if toneless.contains(&unit.id) { LoadTone::Stored } else { LoadTone::Required };
                self.stage(slot, unit.id, unit_spec(unit), load_tone)?;
                gone.push(unit.id);
            }
            self.swap(slot, &[], &gone, Some(level), &mut Vec::new())?;
            self.playing(slot, &old.iter().map(|u| u.id).collect::<Vec<_>>())
        };
        match back() {
            Ok(()) => {
                self.rig.release(self.host, slot, false);
                why
            }
            Err(_) if self.closing() => why,
            Err(e) => {
                log::error!("[rig] slot {}: the old chain could not be put back ({e})", slot + 1);
                let restart = if self.rig.stand(slot) { " Restart BleepLoop to get it back." } else { "" };
                format!("{}. The previous sound could not be put back.{restart}", why.trim_end_matches('.'))
            }
        }
    }
}

/// Exchange `slot`'s chain for the saved sound `units`; settles once it plays, or once the old chain is back
/// (the module doc). False, with nothing changed: this one needs the slot's live input off, `quiet`.
#[tauri::command]
pub async fn chain_recall(slot: u8, units: Vec<RecallUnit>, level: f64, quiet: bool, frontend_epoch: u32, app: tauri::AppHandle) -> Result<bool, String> {
    blocking("chain_recall", move |engine_app| {
        use tauri::Manager;
        let host = engine_app.host()?;
        let loader = AppLoader { app: app.clone() };
        let recall = Recall {
            rig: &engine_app.rig,
            host: &host,
            chains: &engine_app.chains,
            slots: &engine_app.slots,
            tones: engine_app.tones.as_ref(),
            loader: &loader,
        };
        recall.run((&app.state::<PluginHostState>(), frontend_epoch), usize::from(slot), &units, level, quiet)
    })
    .await
}
