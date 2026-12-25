//! The writer (D3) and the close (D7): each [`lf_rig::TICK`] on the rig thread, and once more at
//! shutdown, a fresh copy of the slot gains and the chains, fed to the restore and then projected with
//! its plan, handed to the store. The store decides what is due ([`lf_rig::Store::tick`]: a structure
//! change at once, values after [`lf_rig::SAVE_QUIET`], a failed write again at the next tick); the
//! tick runs every time, whether or not the chain moved, so a failed write is retried and a value
//! change is stored once quiet while nothing else happens. A tick is also the restore driver's turn
//! (`restore.rs`): its inputs before the copy, its actions after the write. The close's order: the
//! module doc of `rig` and [`Rig::close`].

use std::cell::RefCell;
use std::sync::atomic::Ordering::{AcqRel, Acquire};
use std::time::{Duration, Instant};

use lf_engine::Command;
use lf_rig::marker::{self, Cleared};
use lf_rig::{Action, Commit, Event, PlateState, RigRecord, RigStatus, RigView, Store, Volumes};

use super::disk::FileDisk;
use super::restore::Turn;
use super::{lock, Rig};
use super::super::chain::STASH_AFTER;
use super::super::mode::SHUTDOWN_WAIT;
use super::super::EngineHost;

/// How long close waits for each feed pass it needs, from before its first read of the count: the time
/// after which the model already calls the feed stopped and drains the ring itself (`chain::STASH_AFTER`).
/// The feed drains every frame (~17 ms), so a running feed answers within two frames; a feed that is
/// held or gone costs this once, at exit, and the close goes on with the model as it is.
const FEED_PASS_WAIT: Duration = STASH_AFTER;

/// How long close waits for the device's next two blocks: two of the longest a device runs (a JACK
/// period of 8192 frames at 44.1 kHz, 186 ms) fit in it. A device that renders none in it (one stalled)
/// costs this once, at exit.
const BLOCKS_WAIT: Duration = Duration::from_millis(500);

/// What the rig reads of the chain model and the settings (D2, D3), and close's wait for the feed. The
/// app's [`EngineHost`] is one; the restore's host (`restore::RestoreHost`) is one too, so a test's
/// fake host is the model the writer and the restore read.
pub(crate) trait RigModel {
    /// Each slot's gain as the settings memory holds it (D2), taken under `settings` and released.
    fn gains(&self) -> Volumes;
    /// A fresh copy of the chains ([`lf_rig::RigView`]), taken under `state` and released.
    fn view(&self) -> RigView;
    /// Close's wait, bounded, for the feed to bring what the engine applied before it began into the
    /// model (D7).
    fn wait_feed(&self) {}
    /// Which slots still wait for saved units ([`super::super::chain::ChainState::restoring`]).
    fn restoring(&self, slots: [bool; 2]);
}

impl RigModel for EngineHost {
    fn gains(&self) -> Volumes {
        slot_gains(self)
    }

    fn view(&self) -> RigView {
        view(self)
    }

    fn wait_feed(&self) {
        wait_published(self);
    }

    fn restoring(&self, slots: [bool; 2]) {
        lock(&self.core.state).model.set_restoring(slots);
    }
}

/// Each slot's gain as the settings memory holds it (D2): what a gesture or the rig's seed last set in
/// this process, `None` for a slot it holds none for. Taken under `settings` and released.
pub(super) fn slot_gains(host: &EngineHost) -> Volumes {
    let mut held = [None; 2];
    for command in host.settings() {
        if let Command::SetSlotGain(slot, gain) = command {
            if let Some(h) = held.get_mut(usize::from(slot)) {
                *h = Some(f64::from(gain));
            }
        }
    }
    held
}

/// The settings' gains as the record spells them: the engine keeps a gain as an `f32`, so a gain that
/// is the record's volume at that precision keeps the record's spelling (no write for a widened 0.8).
fn spelled(held: Volumes, record: &RigRecord) -> Volumes {
    std::array::from_fn(|s| held[s].map(|g| if record.slots[s].volume as f32 == g as f32 { record.slots[s].volume } else { g }))
}

/// The chains as the rig reads them, copied under `state` and released.
pub(super) fn view(host: &EngineHost) -> RigView {
    lock(&host.core.state).model.rig_view()
}

/// The writer's loop on the rig thread: a tick every [`lf_rig::TICK`] (sooner when one of the restore's
/// timers is due) until the rig closes, or its record turns out to be one this process never writes.
pub(super) fn run(rig: &Rig, model: &(impl RigModel + ?Sized)) {
    loop {
        let wait = rig.next_due(Instant::now()).map_or(lf_rig::TICK, |due| due.min(lf_rig::TICK));
        std::thread::sleep(wait);
        if !rig.tick(model, Instant::now()) {
            break;
        }
    }
}

impl Rig {
    /// One tick (D3), the restore driver's turn: the restore's inputs (`Rig::inputs`), then a fresh
    /// copy fed to the restore and projected with its plan, handed to the store; then the restore's
    /// actions (`Rig::drive`), then which slots still wait and a notice not told yet told (`Rig::report`,
    /// `Rig::tell`). False once nothing will
    /// ever be written again (closing, or a record this process never writes: unreadable, unavailable).
    pub(crate) fn tick(&self, model: &(impl RigModel + ?Sized), now: Instant) -> bool {
        let began = Instant::now();
        let _turn = lock(&self.turn);
        match self.writable() {
            Some(true) => {}
            Some(false) => return true, // no record yet: the import makes the first
            None => return false,
        }
        let turn = self.inputs(now);
        // The copy is taken after the inputs: an add's answer is never fed after a view older than it.
        let held = model.gains();
        let view = model.view();
        // `None` with no record yet, or once close began (the plan is close's from then on).
        let Some(projected) = self.judge(turn, held, view, false) else { return !self.closing.load(Acquire) };
        // A `Commit` the restore queued writes this projection itself: the store is not handed it ahead
        // of that commit, which may fail and leave the plan as it was.
        if !self.commit_queued() {
            let (commit, seen) = {
                let mut disk = lock(&self.disk);
                if self.closing.load(Acquire) || disk.closed {
                    return false;
                }
                let Some(store) = disk.store.as_mut() else { return true };
                let commit = store.tick(projected, now);
                if commit == Some(Commit::Committed) {
                    disk.at += 1;
                }
                (commit, Rig::found(&disk))
            };
            match commit {
                Some(Commit::Committed) => {
                    self.keep(&seen, None);
                }
                Some(Commit::Failed { why, log: true }) => log::warn!("[rig] the rig record was not written ({why}); trying again at each tick"),
                _ => {}
            }
        }
        // The actions' timers (a load's settle above all) count from this turn's view, not from the
        // tick's start: `now` moves on by the real time the turn took so far.
        self.drive(model, now + began.elapsed());
        self.report(model);
        // A notice the turn raised (a leftover marker's forget, once its commit answered) reaches the
        // pages now: the open that started the restore answered before it (the module doc's notice).
        self.tell();
        true
    }

    /// Close (D7), on the shutdown's thread before `run_shutdown`, once:
    /// 1. set `closing`: no write and no open starts after it; nothing here takes a slot's order lock or
    ///    waits for an add. A second close (the updater's shutdown, then the exit's) waits until the
    ///    first has finished, its write and the lock file's release, bounded by `SHUTDOWN_WAIT`, then
    ///    does nothing. Right after it, the restore's inputs (`Rig::closing_inputs`, under `calls`, which
    ///    waits for a forget in progress): the call's answer already in (the only one close feeds),
    ///    the add or scan whose thread has not passed its start gate cancelled, the latches already set;
    /// 2. under `disk`, whether there is a record to write: the store's status and record, not
    ///    `inner`'s copy (an import or a first open may have committed and not yet published it), which
    ///    is final now (every commit but this one checks `closing` under `disk`);
    /// 3. wait, bounded ([`wait_published`]), until the feed brought in what the engine applied before
    ///    this step: an install or a parameter the event ring still holds, or one the engine owes a full
    ///    ring (a pass frees it, a block after that offers it, a pass after that takes it); the feed
    ///    thread drains, never this one;
    /// 4. a fresh copy (the slot gains, then the chains), the store's record published to `inner`, the
    ///    plan judged at the full view, then projected with a `Leaving` plate dropped (the shutdown
    ///    retires its tone). No tick changes the plan after step 1, so close's view is the last one
    ///    that judges it;
    /// 5. commit it if it differs from what is stored;
    /// 6. the crash marker (D6, SEAT-C: `Loads::at_close`), as the restore answers `Closing` after that
    ///    view: a load whose add got no answer to trust (a panic, an unresolved timeout) stays named (the next
    ///    launch forgets it); a load that applied or whose setup answered goes, and so does one this
    ///    close withdrew, still in setup or never issued. A restore
    ///    that never wrote a marker answers nothing, so a marker an earlier launch left stays for the
    ///    next launch's open. Close never waits for the driver: an add in flight answers into a
    ///    restore that is closing, every write the driver tries after step 1 is refused under
    ///    `disk`, and every answer it would feed after step 1 is refused under `inner` (fed after
    ///    step 4 and before this one, it would queue an add `Closing` keeps as started);
    /// 7. release the lock file and set `closed`.
    pub(crate) fn close(&self, model: &(impl RigModel + ?Sized)) {
        if self.closing.swap(true, AcqRel) {
            self.wait_closed();
            return;
        }
        // Right after `closing`: what the driver's call already answered and the latches already set,
        // and the add or scan its thread has not started yet cancelled, before the feed wait and the
        // view (a call that passes its gate during the wait would load a plugin close never sees).
        let turn = self.closing_inputs();
        let found = Rig::found(&lock(&self.disk));
        let last = if found.stored.is_some() {
            model.wait_feed();
            let held = model.gains();
            let view = model.view();
            // A first sight of the record (no open published it) makes the plan; its seed is not sent.
            let _ = self.keep(&found, Some(&view));
            self.judge(turn, held, view, true)
        } else {
            None
        };
        #[cfg(test)]
        self.paused(super::restore::Pause::AfterJudge);
        let marker = lock(&self.inner).restore.handle(Event::Closing);
        let mut disk = lock(&self.disk);
        if let Some(mut store) = disk.store.take() {
            if let Some(last) = last {
                match store.close(&last) {
                    Commit::Failed { why, .. } => log::warn!("[rig] the rig record's last write failed at close ({why}); the file keeps the last one stored"),
                    Commit::Committed | Commit::Refused(_) => {}
                }
            }
            close_marker(&mut store, marker);
            // Dropping the store releases the lock file (D8), before `closed` says close is done.
            drop(store);
        }
        disk.closed = true;
        self.closed_cv.notify_all();
    }

    /// A second close: wait (`disk` released while waiting) until the first has set `closed`.
    fn wait_closed(&self) {
        let disk = lock(&self.disk);
        let (_disk, waited) = self.closed_cv.wait_timeout_while(disk, SHUTDOWN_WAIT, |d| !d.closed).unwrap_or_else(|e| e.into_inner());
        if waited.timed_out() {
            log::warn!("[rig] a second close gave up waiting for the first after {} s", SHUTDOWN_WAIT.as_secs());
        }
    }

    /// Whether a tick has anything to write: `Some(true)` with a record, `Some(false)` while the store
    /// waits for the import (or is not open yet), `None` when this process never writes the record.
    fn writable(&self) -> Option<bool> {
        if lock(&self.inner).stored.is_some() {
            return Some(true);
        }
        let disk = lock(&self.disk);
        match disk.store.as_ref().map(|s| s.status()) {
            _ if disk.closed => None,
            None | Some(RigStatus::Absent | RigStatus::Present) => Some(false),
            Some(RigStatus::Unreadable | RigStatus::Unavailable) => None,
        }
    }

    /// Test only: unit `id`'s disposition in the restore's plan (`None`: not in it). `Issued` with no
    /// token while its add's answer has not been fed.
    #[cfg(all(test, not(windows)))] // the JACK rig's tests (`linux_audio/rig_tests.rs`)
    pub(crate) fn disposition(&self, id: lf_rig::UnitId) -> Option<lf_rig::Disposition> {
        lock(&self.inner).restore.plan().dispositions.get(&id).cloned()
    }

    /// Test only: run `hook` on each blocking call's thread before its start gate (`Calls::before_gate`).
    #[cfg(all(test, not(windows)))] // the JACK rig's tests (`linux_audio/rig_tests.rs`)
    pub(crate) fn before_call(&self, hook: std::sync::Arc<dyn Fn() + Send + Sync>) {
        lock(&self.calls).before_gate = Some(hook);
    }

    /// Test only: run `hook` on each add's thread right after it passed its start gate, before the host
    /// call (`Calls::after_add_gate`).
    #[cfg(all(test, not(windows)))] // the JACK rig's tests (`linux_audio/rig_tests.rs`)
    pub(crate) fn after_add_gate(&self, hook: std::sync::Arc<dyn Fn() + Send + Sync>) {
        lock(&self.calls).after_add_gate = Some(hook);
    }

    /// The record the chains stand for now, as [`Rig::judge`] makes it with no other event first.
    #[cfg(all(test, windows))] // the CP2b tests' projection (`tests.rs`); the app's ticks and close judge a turn
    pub(super) fn project(&self, held: Volumes, view: RigView, at_close: bool) -> Option<RigRecord> {
        self.judge(Turn::default(), held, view, at_close)
    }

    /// The restore first, then the projection, at one view: under `inner`, the turn's inputs (in the
    /// order `Rig::fed` gives them; at close an add that never started is answered there) and then
    /// `ViewChanged(view)` go to the restore, whose actions are queued for the driver, and its plan
    /// (each id the view ends dropped) projects `view` with `held` (the slot gains, then the view, as
    /// the caller took them, each lock released before the next). At close (`at_close`) a `Leaving`
    /// plate is then dropped (the shutdown retires its tone), after the plan judged the full view. A slot
    /// a recall holds is written as that recall found it, whatever its plates show (`recall.rs`).
    /// `None` while there is no record, and for a tick once `closing` is set: checked under `inner`, so
    /// a tick changes the plan no more once close began, and close judges it at its own view (a tick
    /// that judged it before used a view older than close's). A turn refused here leaves its answer and
    /// its latches where close reads them.
    pub(super) fn judge(&self, turn: Turn, held: Volumes, mut view: RigView, at_close: bool) -> Option<RigRecord> {
        let mut inner = lock(&self.inner);
        let inner = &mut *inner;
        if !at_close && self.closing.load(Acquire) {
            return None;
        }
        inner.stored.as_ref()?;
        let events = self.fed(turn, &mut inner.actions, at_close);
        for event in events.into_iter().chain([Event::ViewChanged(view.clone())]) {
            let actions = inner.restore.handle(event);
            inner.actions.extend(actions);
        }
        if at_close {
            for plates in &mut view.slots {
                plates.retain(|p| p.state != PlateState::Leaving);
            }
        }
        let stored = inner.stored.as_ref()?;
        let mut record = lf_rig::project(stored, inner.restore.plan(), &view, spelled(held, stored));
        for (slot, hold) in record.slots.iter_mut().zip(&inner.holds) {
            if let Some(hold) = hold {
                *slot = hold.record.clone();
            }
        }
        Some(record)
    }

    /// Commit `record`, the caller's projection under its turn, now; `None` once close began.
    pub(super) fn store_now(&self, record: &RigRecord) -> Option<Commit> {
        let (commit, seen) = {
            let mut disk = lock(&self.disk);
            if self.closing.load(Acquire) || disk.closed {
                return None;
            }
            let commit = disk.store.as_mut()?.commit(record);
            if commit == Commit::Committed {
                disk.at += 1;
            }
            (commit, Rig::found(&disk))
        };
        if commit == Commit::Committed {
            self.keep(&seen, None);
        }
        Some(commit)
    }
}

/// Close's marker step: the restore's answer to `Closing`, run on the store before it drops.
fn close_marker(store: &mut Store<FileDisk>, actions: Vec<Action>) {
    for action in actions {
        match action {
            Action::CommitMarker(ids) => {
                if let Err(e) = store.write_marker(&marker::text(&ids)) {
                    log::warn!("[rig] the crash marker was not written at close ({e}); the next launch forgets what it named before");
                }
            }
            Action::RemoveMarker => {
                if clear_marker(store) == Cleared::Failed {
                    log::warn!("[rig] the crash marker was not removed at close; the next launch forgets the units it names");
                }
            }
            Action::Log(line) => log::info!("{line}"),
            _ => {}
        }
    }
}

/// [`marker::clear`] on the store: the unlink, else the empty marker in its place.
pub(super) fn clear_marker(store: &mut Store<FileDisk>) -> Cleared {
    let store = RefCell::new(store);
    marker::clear(|| store.borrow_mut().remove_marker(), |bytes| store.borrow_mut().write_marker(bytes))
}

/// Close's wait (D7) until the model holds what the engine applied before this call, each step bounded:
/// 1. a feed pass that began after this call: it takes what the engine published, and frees the event
///    ring;
/// 2. the engine's next offer of what it owed a full ring ([`wait_blocks`]): while a device runs, two
///    new stamps of its block clock (one callback at a time): a whole block began after that pass, and
///    its first offer put in the ring what the engine owed (the slots' replies go first,
///    `lf_engine::Engine::process_inputs`). A device block can outlast several feed frames (a
///    4096-frame JACK period at 48 kHz is 85 ms), so passes alone do not cover it. With no device, the
///    idle engine offers it: on JACK close's own read of the clock does that under `run`; on Windows
///    the feed's next tick does, ahead of its drain (`publish_if_idle`). On JACK an engine neither
///    running nor idle (a device's stop joining its callback, a start handing it over) is waited out;
/// 3. a feed pass that began after that, which takes it.
///
/// A step that runs out of time ends the wait (a feed that is gone answers no pass); the close then takes
/// the chains as the model holds them.
fn wait_published(host: &EngineHost) {
    if wait_pass(host) {
        wait_blocks(host);
        wait_pass(host);
    }
}

/// Wait until the feed completes a pass that began after this call, [`FEED_PASS_WAIT`] at most, its
/// deadline taken before the count's first read (which waits for `settings`). The count is read under
/// `settings`, and polled lock-free after it: a drain holds `settings` from its start to its count, so
/// one under way at the read is in `since`, and the next count is a drain that took `settings` after
/// it. False when none came in time.
fn wait_pass(host: &EngineHost) -> bool {
    let deadline = Instant::now() + FEED_PASS_WAIT;
    let since = host.feed_passes();
    while host.core.feed_passes.load(Acquire) == since {
        if Instant::now() >= deadline {
            log::info!("[rig] no feed pass within {} ms; the close takes the chains as the model holds them", FEED_PASS_WAIT.as_millis());
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

/// The engine's block clock as close's wait reads it ([`wait_blocks`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockClock {
    /// A device runs: the frame of its last stamp, `None` before its first (or a read given up at the
    /// deadline).
    Runs(Option<i64>),
    /// No device runs, and the idle engine's owed answers are in the ring or will be by the feed's next
    /// tick, or no engine exists.
    Idle,
    /// No device runs and no engine is idle, though one exists (JACK only): it is changing hands.
    #[cfg_attr(windows, allow(dead_code))]
    Between,
    /// The read gave up at its deadline before it could look (JACK only: `run` held past it).
    #[cfg_attr(windows, allow(dead_code))]
    Unread,
}

/// Wait until the engine offered again what it owed, [`BLOCKS_WAIT`] at most, the clock's read itself
/// given up at that deadline: two new stamps of a running device's block clock, counted from the first
/// read that saw it run (a block that began after this call has ended: a stamp is a callback's entry on
/// JACK, its end on the Windows test device, so two cover both; a first stamp after a read that saw none
/// is new too); at once on an idle engine; an engine changing hands is waited for, and a device that
/// starts after it counts from its own first read.
fn wait_blocks(host: &EngineHost) {
    let deadline = Instant::now() + BLOCKS_WAIT;
    let mut seen: Option<Option<i64>> = None;
    let mut moved = 0;
    loop {
        match block_clock(host, deadline) {
            BlockClock::Idle => return,
            BlockClock::Between => {
                seen = None;
                moved = 0;
            }
            BlockClock::Unread => {}
            BlockClock::Runs(stamp) => match seen {
                Some(last) if last != stamp => {
                    seen = Some(stamp);
                    moved += 1;
                    if moved == 2 {
                        return;
                    }
                }
                Some(_) => {}
                None => seen = Some(stamp),
            },
        }
        if Instant::now() >= deadline {
            log::info!("[rig] the engine offered nothing new within {} ms; the close goes on", BLOCKS_WAIT.as_millis());
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The block clock: JACK's own read (`linux_audio/rig_seam.rs` `EngineHost::block_clock`).
#[cfg(not(windows))]
fn block_clock(host: &EngineHost, by: Instant) -> BlockClock {
    host.block_clock(by)
}

/// The block clock: the feed's anchor, `Idle` with none (the feed's next tick serves the idle engine).
#[cfg(windows)]
fn block_clock(host: &EngineHost, _by: Instant) -> BlockClock {
    match host.feed_anchor() {
        Some((frame, ..)) => BlockClock::Runs(Some(frame)),
        None => BlockClock::Idle,
    }
}
