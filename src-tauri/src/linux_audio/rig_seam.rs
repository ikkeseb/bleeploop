//! The rig's engine seam on the JACK host: the members the shared rig record (`engine_io/rig/`) reads
//! of `EngineHost`, with the Windows signatures (`engine_io/mod.rs`): the restore's seed and its
//! barrier, whether a device runs, and the feed's completed passes (bumped in `drain_feed_taps`); and,
//! JACK's own, the block clock close's wait reads (`block_clock`; the Windows writer reads
//! `feed_anchor`). A child of `linux_audio`, so it reads `Core`'s private fields.

use std::sync::atomic::Ordering::Acquire;
use std::sync::{MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use lf_engine::{Command, TimedCommand, SLOT_COUNT};

use super::{lock, Run};
use crate::engine_io::rig::{BlockClock, SeedTaken};
use crate::engine_io::EngineHost;

impl EngineHost {
    /// The rig restore's seed (D1, D2): each slot's level from `volumes` (A, B) as a `SetSlotGain`, but
    /// for a slot whose gain the settings memory already holds (a gesture's, or an earlier seed's that
    /// the ring took), and the four input sends off, pushed as one batch. Decided and pushed under one
    /// `settings` (`send`'s order: `settings → ends → state`), so a gesture is never overwritten, before
    /// or between retries, and no rebuild's replay lands inside it (`new_engine` takes `settings`).
    /// `Ok(mark)`: the ring took it whole; the mark is the engine generation and the ring's count through
    /// the batch, `None` with no engine (the settings memory keeps it, and the next engine replays it).
    /// `Err` when the ring refused it or took part of it: a part it took is kept (its levels then count
    /// as held, the same values), and the caller sends it again.
    pub(crate) fn seed(&self, volumes: [f64; 2]) -> Result<Option<(u64, u64)>, String> {
        let mut settings = lock(&self.core.settings);
        let mut held = [false; SLOT_COUNT];
        for command in settings.replay() {
            if let Command::SetSlotGain(slot, _) = command {
                if let Some(h) = held.get_mut(usize::from(slot)) {
                    *h = true;
                }
            }
        }
        let gains = (0..SLOT_COUNT).filter(|&s| !held[s]).map(|s| Command::SetSlotGain(s as u8, volumes.get(s).copied().unwrap_or(1.0) as f32));
        let sends = lf_engine::InputSend::ALL.into_iter().map(|send| Command::SetInputSend(send, false));
        for command in gains.chain(sends) {
            self.send_locked(&mut settings, TimedCommand { frame: None, command }).map_err(|()| "the engine's command ring is full".to_string())?;
        }
        // Still under `settings`, which a new engine and a retirement both hold while they move the
        // generation and the ends: the mark is the batch's engine.
        let ends = lock(&self.core.ends);
        Ok(ends.as_ref().map(|ends| (self.core.engine_gen.load(Acquire), ends.pushed)))
    }

    /// The running engine's generation (`Core::engine_gen`), `None` while no device runs (none opened, a
    /// close that kept its engine idle, a device whose callback faulted) or no engine exists (the
    /// interval after a fault). Read under `run`, then `ends` (the documented order), so the generation
    /// is the running device's engine's.
    pub(crate) fn device(&self) -> Option<u64> {
        let run = lock(&self.core.jack.run);
        let runs = run.device.as_ref().is_some_and(|device| device.fault().is_none());
        #[cfg(test)]
        let runs = runs || self.core.jack.test.device.load(Acquire);
        let ends = lock(&self.core.ends);
        (runs && ends.is_some()).then(|| self.core.engine_gen.load(Acquire))
    }

    /// Wait, at most `within`, until the engine now running took the seed `mark` names (D1's barrier):
    /// the engine generation and the ring's count the answer must reach, read off that engine's overview
    /// (`Overview::commands_taken`, which only a rendered block moves: an idle engine's service takes no
    /// command). The mark moves with the engine: a generation other than its own re-targets it to the new
    /// ring's count now, whose replay carries the seed (the settings memory kept it), and answers `Moved`
    /// at once; a mark of `None` (a seed sent with no engine) is set at the first engine seen. `Taken`
    /// once that engine's blocks took the ring up to the mark; `Pending` when neither happened in time.
    pub(crate) fn wait_taken(&self, mark: &mut Option<(u64, u64)>, within: Duration) -> SeedTaken {
        let deadline = Instant::now() + within;
        loop {
            {
                let ends = lock(&self.core.ends);
                let gen = self.core.engine_gen.load(Acquire);
                if let Some(ends) = ends.as_ref() {
                    match *mark {
                        Some((at, _)) if at != gen => {
                            *mark = Some((gen, ends.pushed));
                            return SeedTaken::Moved { gen };
                        }
                        None => *mark = Some((gen, ends.pushed)),
                        Some(_) => {}
                    }
                    if mark.is_some_and(|(_, target)| ends.overview.commands_taken() >= target) {
                        return SeedTaken::Taken { gen };
                    }
                }
            }
            if Instant::now() >= deadline {
                return SeedTaken::Pending;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The feed's completed drains (`Core::feed_passes`), read under `settings`, so no drain is midway:
    /// the count moves next by a drain that takes every event the engine published before this call.
    pub(crate) fn feed_passes(&self) -> u64 {
        #[cfg(test)]
        self.core.feed_at(super::FeedAt::Read);
        let _settings = lock(&self.core.settings);
        self.core.feed_passes.load(Acquire)
    }

    /// Close's read of the engine's block clock (`rig/writer.rs` `wait_blocks`), under `run`, which it
    /// waits for until `by` at most (`Unread` past it: a step holding `run` that long, a rate rebuild
    /// stalled in an old plugin's `stop`, or the feed spinning on a stamp left mid-write): a running
    /// device's last stamp (its read given up at `by`, then `None`); with no device, an idle engine's
    /// owed answers offered to the event ring right here, under this `run` (what the feed's
    /// `publish_if_idle` does), so the next feed pass takes them whichever device takes the engine
    /// next: `Idle`, which no engine (`ends` empty) answers too. `Between` while no device runs and no
    /// engine is idle though one exists: a device's stop joining its callback, or a start handing the
    /// engine over (`stop_device`, `install`); the engine and what it owes are out of reach until one
    /// of the other two takes over.
    pub(crate) fn block_clock(&self, by: Instant) -> BlockClock {
        #[cfg(test)]
        self.core.feed_at(super::FeedAt::Clock);
        let Some(mut run) = self.run_by(by) else {
            return BlockClock::Unread;
        };
        if let Some(device) = run.device.as_ref() {
            return BlockClock::Runs(device.stamp_by(by));
        }
        #[cfg(test)]
        if let Some(frame) = *lock(&self.core.jack.test.anchor) {
            return BlockClock::Runs(Some(frame));
        }
        if let Some(engine) = run.idle.as_mut() {
            engine.publish_idle();
            return BlockClock::Idle;
        }
        if lock(&self.core.ends).is_none() {
            BlockClock::Idle
        } else {
            BlockClock::Between
        }
    }

    /// `run`, waited for until `by` at most: `None` past it.
    fn run_by(&self, by: Instant) -> Option<MutexGuard<'_, Run>> {
        loop {
            match self.core.jack.run.try_lock() {
                Ok(run) => return Some(run),
                Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
                Err(TryLockError::WouldBlock) if Instant::now() >= by => return None,
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_micros(200)),
            }
        }
    }

    /// Test-only: count a device as running while an engine exists ([`EngineHost::device`]).
    #[cfg(test)]
    pub(super) fn set_test_device(&self, runs: bool) {
        self.core.jack.test.device.store(runs, std::sync::atomic::Ordering::Release);
    }
}
