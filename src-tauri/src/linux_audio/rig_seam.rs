//! What the shared rig record (`engine_io/rig/`) asks JACK's device for: whether one runs, and the block
//! clock close's wait reads (`block_clock`; the Windows writer reads `feed_anchor`).

use std::sync::atomic::Ordering::Acquire;
use std::sync::{MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use super::{lock, Run};
use crate::engine_io::rig::BlockClock;
use crate::engine_io::EngineHost;

impl EngineHost {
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
