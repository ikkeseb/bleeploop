//! OWNS: what the UI draws from the looper, shared with a reader that never takes the engine lock (the
//! host's feed thread, and its device owner's check that the engine holds audio): the master grid's
//! anchor, each lane's state, buffer, orientation and frames, each buffer's waveform peaks, and each
//! plugin slot's live flag as the engine applied it (GO LIVE: the UI shows it from here, invariant 3). The
//! looper stores into it (relaxed atomic stores and bit sets: it never allocates, locks or waits); a
//! reader polls it ([`EngineHandle::overview`](crate::EngineHandle)). Each value is current on its own:
//! a reader may see one lane's update a chunk before another's, and a bin a chunk before the lane's
//! frames that reach it.
//!
//! Peaks belong to buffers, not lanes: one min/max pair per [`PEAK_FRAMES`] frames (the web looper's
//! `PEAK_FRAMES`), recomputed wherever a buffer is written (a take's capture, an overdub's sum, AUTO's
//! onset, the block jobs) and marked dirty for the reader. An undo, a kept RETAKE pass or a reverse
//! writes nothing: the lane shows another buffer, or the same one backwards ([`LaneView`]).

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering::{Acquire, Relaxed, Release}};

use crate::api::{LaneState, SLOT_COUNT, TRACK_COUNT};
use crate::grid::Frame;

/// Frames per waveform bin.
pub const PEAK_FRAMES: usize = 1024;

pub struct Overview {
    grid: AtomicI64,
    record_level: AtomicU32,
    keep: [AtomicI64; 5],
    keep_revision: AtomicU64,
    lanes: [LaneCell; TRACK_COUNT],
    /// Each plugin slot's live flag, as the last applied `Command::SetSlotLive` left it.
    slots_live: [AtomicBool; SLOT_COUNT],
    /// Each slot's live gate passes input (live, or still ramping out), as the last rendered block left it.
    slots_open: [AtomicBool; SLOT_COUNT],
    /// The commands the engine had taken off its ring when the last rendered block ended, published after
    /// `slots_open` (release): a reader that sees a count sees the gates of that block or a later one.
    commands_taken: AtomicU64,
    buffers: Box<[Peaks]>,
    capacity: usize,
}

#[derive(Default)]
struct LaneCell {
    buf: AtomicU32,
    frames: AtomicI64,
    reversed: AtomicBool,
    /// The lane's state, as `state_code` stores it.
    state: AtomicU8,
}

/// One buffer's bins: min and max as f32 bits, a dirty bit per bin since the reader last took it, and
/// how many writes the buffer has seen (a session snapshot checks it did not change under the copy).
struct Peaks {
    min: Box<[AtomicU32]>,
    max: Box<[AtomicU32]>,
    dirty: Box<[AtomicU64]>,
    writes: AtomicU64,
}

impl Peaks {
    fn new(bins: usize) -> Peaks {
        // Built by writing every element: the pages are touched here, not in the callback.
        let words = |n: usize| (0..n).map(|_| AtomicU32::new(0)).collect::<Box<[AtomicU32]>>();
        Peaks { min: words(bins), max: words(bins), dirty: (0..bins.div_ceil(64)).map(|_| AtomicU64::new(0)).collect(), writes: AtomicU64::new(0) }
    }
}

/// One lane as the UI draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneView {
    /// Anything but EMPTY holds audio, or will: a loop, a take in flight or armed, a kept RETAKE pass
    /// (whose `frames` read 0 until the next pass captures).
    pub state: LaneState,
    /// The buffer the lane shows (its live one): an undo or a kept RETAKE pass changes it.
    pub buf: usize,
    /// What it holds: the frames captured so far while it records a take, its loop once committed
    /// (overdubbing included), 0 while empty or waiting for its downbeat.
    pub frames: Frame,
    /// It plays its buffer backwards (the orientation REVERSE set, before the loop boundary swaps it in).
    pub reversed: bool,
}

impl Overview {
    /// For `buffers` buffers of `capacity` frames.
    pub(crate) fn new(buffers: usize, capacity: usize) -> Overview {
        let bins = capacity.div_ceil(PEAK_FRAMES);
        Overview {
            grid: AtomicI64::new(0),
            record_level: AtomicU32::new(0),
            keep: std::array::from_fn(|_| AtomicI64::new(0)),
            keep_revision: AtomicU64::new(0),
            lanes: std::array::from_fn(|_| LaneCell::default()),
            slots_live: std::array::from_fn(|_| AtomicBool::new(false)),
            slots_open: std::array::from_fn(|_| AtomicBool::new(false)),
            commands_taken: AtomicU64::new(0),
            buffers: (0..buffers).map(|_| Peaks::new(bins)).collect(),
            capacity,
        }
    }

    /// A torn window would draw the wrong cut. Skip that reading rather than spinning on the writer.
    pub fn keep_window(&self) -> Option<[Frame; 5]> {
        use std::sync::atomic::Ordering::SeqCst;
        let rev = self.keep_revision.load(SeqCst);
        if rev == 0 || rev % 2 != 0 {
            return None;
        }
        let window = std::array::from_fn(|i| self.keep[i].load(SeqCst));
        (rev == self.keep_revision.load(SeqCst)).then_some(window)
    }

    pub(crate) fn set_keep_window(&self, window: [Frame; 5]) {
        use std::sync::atomic::Ordering::SeqCst;
        self.keep_revision.fetch_add(1, SeqCst);
        for (cell, value) in self.keep.iter().zip(window) {
            cell.store(value, SeqCst);
        }
        self.keep_revision.fetch_add(1, SeqCst);
    }

    /// Loudest record tap since the feed last polled: stereo peak, or AUTO's linked RMS.
    pub fn take_record_level(&self) -> f32 {
        f32::from_bits(self.record_level.swap(0, Relaxed))
    }

    pub(crate) fn meter_record(&self, level: f32) {
        // Positive f32 bits sort as unsigned integers. At most one update per rendered block.
        if level > 0.0 && level.is_finite() {
            self.record_level.fetch_max(level.to_bits(), Relaxed);
        }
    }

    /// The master grid's anchor (`Looper::anchor`): loop position 0 plays at `grid + k * master`.
    pub fn grid(&self) -> Frame {
        self.grid.load(Relaxed)
    }

    /// Whether plugin slot `slot` is live (GO LIVE), as the engine applied it; false out of range.
    pub fn slot_live(&self, slot: usize) -> bool {
        self.slots_live.get(slot).is_some_and(|l| l.load(Relaxed))
    }

    pub(crate) fn set_slot_live(&self, slot: usize, live: bool) {
        if let Some(l) = self.slots_live.get(slot) {
            l.store(live, Relaxed);
        }
    }

    /// Whether plugin slot `slot`'s live gate is closed (not live, its ramp out ended) at the end of a
    /// block rendered after the engine took the first `taken` commands of its ring, or by an idle
    /// close ([`Engine::close_slot_idle`](crate::Engine::close_slot_idle)); false out of range. The
    /// host's unload asks it with the count of commands it had pushed up to its live-off
    /// (`engine_io::EngineHost::silence_slot`), so a gate closed before that live-off arrived never
    /// answers for it; once true, a removal crossfades the unit to silence.
    pub fn slot_gate_closed(&self, slot: usize, taken: u64) -> bool {
        let seen = self.commands_taken.load(Acquire);
        seen >= taken && self.slots_open.get(slot).is_some_and(|l| !l.load(Relaxed))
    }

    /// The commands the engine had taken off its ring when its last rendered block ended (0 before
    /// the first). A command the host pushed as the ring's `n`th was taken, and if unstamped applied,
    /// once this reads `n` or more: the rig's seed barrier (`engine_io::EngineHost::wait_taken`).
    pub fn commands_taken(&self) -> u64 {
        self.commands_taken.load(Acquire)
    }

    pub(crate) fn set_slot_gate_open(&self, slot: usize, open: bool) {
        if let Some(l) = self.slots_open.get(slot) {
            l.store(open, Relaxed);
        }
    }

    /// After a block's `set_slot_gate_open`s: the commands taken so far.
    pub(crate) fn set_commands_taken(&self, taken: u64) {
        self.commands_taken.store(taken, Release);
    }

    pub fn lane(&self, i: usize) -> LaneView {
        let c = &self.lanes[i];
        LaneView {
            state: state_of(c.state.load(Relaxed)),
            buf: c.buf.load(Relaxed) as usize,
            frames: c.frames.load(Relaxed),
            reversed: c.reversed.load(Relaxed),
        }
    }

    /// Bins a buffer holds.
    pub fn bins(&self) -> usize {
        self.buffers.first().map_or(0, |p| p.min.len())
    }

    /// Buffer `buf`'s bin `bin`: its (min, max).
    pub fn bin(&self, buf: usize, bin: usize) -> (f32, f32) {
        let p = &self.buffers[buf];
        (f32::from_bits(p.min[bin].load(Relaxed)), f32::from_bits(p.max[bin].load(Relaxed)))
    }

    /// Visit, and clear, buffer `buf`'s bins that changed since the last take. A bin written after its
    /// bit is cleared is marked again, so nothing is missed; its value may be seen twice.
    pub fn take_dirty(&self, buf: usize, mut visit: impl FnMut(usize)) {
        for (w, word) in self.buffers[buf].dirty.iter().enumerate() {
            let mut bits = word.swap(0, Acquire);
            while bits != 0 {
                visit(w * 64 + bits.trailing_zeros() as usize);
                bits &= bits - 1;
            }
        }
    }

    pub(crate) fn set_grid(&self, grid: Frame) {
        self.grid.store(grid, Relaxed);
    }

    pub(crate) fn set_lane(&self, i: usize, view: LaneView) {
        let c = &self.lanes[i];
        c.state.store(state_code(view.state), Relaxed);
        c.buf.store(view.buf as u32, Relaxed);
        c.frames.store(view.frames, Relaxed);
        c.reversed.store(view.reversed, Relaxed);
    }

    /// `data` (buffer `buf`) changed at positions `lo..hi`: recompute the bins they fall in from what the
    /// buffer holds up to `valid` (past it is an older take), and mark them for the reader.
    pub(crate) fn touch(&self, buf: usize, data: &[crate::api::Pair], lo: usize, hi: usize, valid: usize) {
        let p = &self.buffers[buf];
        if lo >= hi || p.min.is_empty() {
            return;
        }
        p.writes.fetch_add(1, Relaxed);
        let valid = valid.min(data.len());
        for bin in lo / PEAK_FRAMES..=((hi - 1) / PEAK_FRAMES).min(p.min.len() - 1) {
            let from = bin * PEAK_FRAMES;
            let to = (from + PEAK_FRAMES).min(valid);
            // A bin folds both channels: the lowest and the highest sample of either side.
            let (min, max) = data.get(from..to).unwrap_or(&[]).iter().fold((0.0f32, 0.0f32), |(lo, hi), &[l, r]| (lo.min(l.min(r)), hi.max(l.max(r))));
            p.min[bin].store(min.to_bits(), Relaxed);
            p.max[bin].store(max.to_bits(), Relaxed);
            p.dirty[bin / 64].fetch_or(1 << (bin % 64), Release);
        }
    }

    /// Buffer `buf`'s bins set whole, from `bins` ((min, max) from bin 0; the rest cleared), and
    /// marked for the reader: a session load, whose host computed them.
    pub(crate) fn set_bins(&self, buf: usize, bins: &[(f32, f32)]) {
        let p = &self.buffers[buf];
        p.writes.fetch_add(1, Relaxed);
        for (k, (min, max)) in p.min.iter().zip(p.max.iter()).enumerate() {
            let (lo, hi) = bins.get(k).copied().unwrap_or((0.0, 0.0));
            min.store(lo.to_bits(), Relaxed);
            max.store(hi.to_bits(), Relaxed);
        }
        for word in p.dirty.iter() {
            word.store(u64::MAX, Release);
        }
    }

    /// How many writes buffer `buf` has seen.
    pub(crate) fn writes(&self, buf: usize) -> u64 {
        self.buffers[buf].writes.load(Relaxed)
    }

    /// The frames a buffer holds.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Mark every bin of buffer `buf` taken (the reader sends the whole buffer instead).
    pub fn clear_dirty(&self, buf: usize) {
        for word in self.buffers[buf].dirty.iter() {
            word.swap(0, Acquire);
        }
    }
}

/// A lane state as an atomic holds it (`state_of` reads it back).
fn state_code(state: LaneState) -> u8 {
    match state {
        LaneState::Empty => 0,
        LaneState::Recording => 1,
        LaneState::Overdubbing => 2,
        LaneState::Playing => 3,
        LaneState::Stopped => 4,
    }
}

fn state_of(code: u8) -> LaneState {
    match code {
        1 => LaneState::Recording,
        2 => LaneState::Overdubbing,
        3 => LaneState::Playing,
        4 => LaneState::Stopped,
        _ => LaneState::Empty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_touch_recomputes_whole_bins_up_to_the_valid_end_and_marks_them_once() {
        let o = Overview::new(1, 4 * PEAK_FRAMES);
        let mut data = vec![[0.0f32; 2]; 4 * PEAK_FRAMES];
        data[10] = [-0.5, 0.0];
        data[PEAK_FRAMES + 3] = [0.0, 0.75]; // a bin folds both sides
        data[PEAK_FRAMES + 600] = [0.9, 0.9]; // past the valid end: an older take
        o.touch(0, &data, 5, PEAK_FRAMES + 4, PEAK_FRAMES + 500);
        assert_eq!(o.bin(0, 0), (-0.5, 0.0));
        assert_eq!(o.bin(0, 1), (0.0, 0.75), "the old take past the valid end is not drawn");
        let mut seen = Vec::new();
        o.take_dirty(0, |b| seen.push(b));
        assert_eq!(seen, [0, 1]);
        o.take_dirty(0, |b| seen.push(b));
        assert_eq!(seen, [0, 1], "taken once");
        o.touch(0, &data, 3 * PEAK_FRAMES, 4 * PEAK_FRAMES, 4 * PEAK_FRAMES);
        o.clear_dirty(0);
        o.take_dirty(0, |b| seen.push(b));
        assert_eq!(seen, [0, 1]);
    }

    #[test]
    fn a_lane_reads_back_every_state_it_was_given() {
        let o = Overview::new(1, PEAK_FRAMES);
        for state in [LaneState::Empty, LaneState::Recording, LaneState::Overdubbing, LaneState::Playing, LaneState::Stopped] {
            let view = LaneView { state, buf: 0, frames: 7, reversed: true };
            o.set_lane(1, view);
            assert_eq!(o.lane(1), view);
        }
    }
}
