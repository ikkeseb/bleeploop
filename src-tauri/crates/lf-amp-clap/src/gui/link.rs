//! What the editor (main thread) and the audio thread share besides the parameter values: the
//! player's edits on their way to the host, which knobs are held, and the meter peaks. No locks, and
//! nothing here allocates after construction.
//!
//! Edits cross on a fixed ring. One the ring or the host's list cannot take marks its parameter in
//! `resync`; the next drain then sends that parameter's current value, inside a gesture that is
//! ended unless the knob is still held. An end the list refused is retried alone, so even a list
//! that takes one event a call gets there. No overflow leaves a gesture open or a final value
//! unsent.

use std::cell::UnsafeCell;
use std::sync::atomic::{
    AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

use clap_sys::events::{
    clap_event_header, clap_event_param_gesture, clap_event_param_value, clap_output_events,
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END,
    CLAP_EVENT_PARAM_VALUE,
};

use super::view::Edit;
use crate::params::PARAM_COUNT;

pub(crate) const CAPACITY: usize = 256;
const _: () = assert!(PARAM_COUNT <= u32::BITS as usize);

pub(crate) struct Link {
    /// Main thread only.
    tx: UnsafeCell<rtrb::Producer<Edit>>,
    /// `process` or `params.flush` only, which CLAP never runs concurrently.
    rx: UnsafeCell<rtrb::Consumer<Edit>>,
    /// One bit per parameter: the player holds it.
    held: AtomicU32,
    /// One bit per parameter: the host has had its gesture begin and no end. The drain's own.
    open: AtomicU32,
    /// One bit per parameter: an edit of it was not delivered.
    resync: AtomicU32,
    /// One bit per parameter: the host's list refused its gesture end. The drain's own.
    unended: AtomicU32,
    /// Input and output linear peaks since the editor last took them, as `f32` bits (for values
    /// without a sign bit, bit order is numeric order).
    peaks: [AtomicU32; 2],
}

impl Link {
    pub fn new() -> Self {
        let (tx, rx) = rtrb::RingBuffer::new(CAPACITY);
        Self {
            tx: UnsafeCell::new(tx),
            rx: UnsafeCell::new(rx),
            held: AtomicU32::new(0),
            open: AtomicU32::new(0),
            resync: AtomicU32::new(0),
            unended: AtomicU32::new(0),
            peaks: Default::default(),
        }
    }

    pub fn is_held(&self, index: usize) -> bool {
        self.held.load(Acquire) & (1 << index) != 0
    }

    /// An edit or a gesture end the host's list refused waits for the next drain.
    pub fn pending(&self) -> bool {
        (self.resync.load(Acquire) | self.unended.load(Relaxed)) != 0
    }

    /// The held parameters, as indices.
    pub fn held(&self) -> impl Iterator<Item = usize> {
        indices(self.held.load(Acquire))
    }

    /// Queue one edit. The caller has already stored a `Set`'s value where the drain reads it.
    ///
    /// # Safety
    /// Main thread only.
    pub unsafe fn send(&self, edit: Edit) {
        let index = match edit {
            Edit::Begin(index) => {
                self.held.fetch_or(1 << index, Release);
                index
            }
            Edit::Set(index, _) => index,
            Edit::End(index) => {
                self.held.fetch_and(!(1 << index), Release);
                index
            }
        };
        if unsafe { (*self.tx.get()).push(edit) }.is_err() {
            self.resync.fetch_or(1 << index, Release);
        }
    }

    /// Write what is queued to the host's output events, at frame 0. Without a list the edits wait.
    ///
    /// # Safety
    /// Only from `process` or `params.flush`; `out` is null or the host's list for that call.
    pub unsafe fn drain(&self, out: *const clap_output_events, value: impl Fn(usize) -> f64) {
        let Some(push) = (unsafe { out.as_ref() }).and_then(|out| out.try_push) else {
            return;
        };
        let rx = unsafe { &mut *self.rx.get() };
        let gesture = |index: usize, type_| {
            let event = clap_event_param_gesture {
                header: header::<clap_event_param_gesture>(type_),
                param_id: index as u32 + 1,
            };
            unsafe { push(out, &event.header) }
        };
        let set = |index: usize, plain| {
            let event = clap_event_param_value {
                header: header::<clap_event_param_value>(CLAP_EVENT_PARAM_VALUE),
                param_id: index as u32 + 1,
                cookie: std::ptr::null_mut(),
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value: plain,
            };
            if !unsafe { push(out, &event.header) } {
                self.resync.fetch_or(1 << index, Release);
            }
        };
        let is_open = |index: usize| self.open.load(Relaxed) & (1 << index) != 0;
        let begin = |index: usize| {
            if !is_open(index) {
                if gesture(index, CLAP_EVENT_PARAM_GESTURE_BEGIN) {
                    self.open.fetch_or(1 << index, Relaxed);
                } else {
                    self.resync.fetch_or(1 << index, Release);
                }
            }
        };
        let end = |index: usize| {
            if is_open(index) {
                if gesture(index, CLAP_EVENT_PARAM_GESTURE_END) {
                    self.open.fetch_and(!(1 << index), Relaxed);
                } else {
                    self.unended.fetch_or(1 << index, Relaxed);
                }
            }
        };

        // Take the marks BEFORE the ring: every edit older than a mark is then ahead of its repair.
        let lost = self.resync.swap(0, Acquire);
        let unended = self.unended.swap(0, Relaxed);
        for _ in 0..rx.slots() {
            match rx.pop() {
                Ok(Edit::Begin(index)) => begin(index),
                // Of a run of values only the newest goes: a host takes few per turn.
                Ok(Edit::Set(index, plain)) => {
                    if !matches!(rx.peek(), Ok(Edit::Set(next, _)) if *next == index) {
                        set(index, plain);
                    }
                }
                Ok(Edit::End(index)) => end(index),
                Err(_) => break,
            }
        }
        for index in indices(unended & !lost) {
            if !self.is_held(index) {
                end(index);
            }
        }
        for index in indices(lost) {
            begin(index);
            set(index, value(index));
            if !self.is_held(index) {
                end(index);
            }
        }
    }

    /// Audio thread: raise meter `index` (0 input, 1 output) to the block's peak.
    pub fn publish_peak(&self, index: usize, channels: [&[f32]; 2]) {
        let peak = channels
            .into_iter()
            .flatten()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        self.peaks[index].fetch_max(peak.to_bits(), Relaxed);
    }

    /// Input and output peaks since the last call.
    pub fn take_peaks(&self) -> [f32; 2] {
        self.peaks
            .each_ref()
            .map(|peak| f32::from_bits(peak.swap(0, Relaxed)))
    }
}

fn header<T>(type_: u16) -> clap_event_header {
    clap_event_header {
        size: size_of::<T>() as u32,
        time: 0,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        type_,
        flags: 0,
    }
}

fn indices(bits: u32) -> impl Iterator<Item = usize> {
    (0..PARAM_COUNT).filter(move |index| bits & (1 << index) != 0)
}
