//! When a source sounds: the scheduling of Blink's `modules/webaudio/audio_scheduled_source_handler.cc`
//! at Chromium 153.0.8010.12, one for the oscillator ([`super::oscillator`]) and the buffer player
//! ([`super::buffer_source`]). Start and stop frames are rounded up; a start between two frames hands its
//! fraction to the source on its first quantum.
//!
//! Ported from Chromium (Blink), Copyright The Chromium Authors, BSD-3-Clause.

use std::ops::Range;

use super::param::{context_time, time_to_sample_frame, Rounding, QUANTUM};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlaybackState {
    Unscheduled,
    Scheduled,
    Playing,
    Finished,
}

pub(super) struct Schedule {
    sample_rate: f64,
    state: PlaybackState,
    start_time: f64,
    end_time: Option<f64>,
}

impl Schedule {
    pub(super) fn new(sample_rate: f32) -> Self {
        Schedule { sample_rate: sample_rate as f64, state: PlaybackState::Unscheduled, start_time: 0.0, end_time: None }
    }

    /// Back to a freshly built source's, not started.
    pub(super) fn reset(&mut self) {
        self.state = PlaybackState::Unscheduled;
        self.end_time = None;
    }

    /// Whether the source waits for its start or plays.
    pub(super) fn active(&self) -> bool {
        matches!(self.state, PlaybackState::Scheduled | PlaybackState::Playing)
    }

    /// `start(when)` on a freshly built source.
    pub(super) fn start(&mut self, when: f64, frame: u64) {
        debug_assert!(when >= 0.0, "start at a time >= 0");
        self.start_time = when.max(context_time(frame, self.sample_rate));
        self.end_time = None;
        self.state = PlaybackState::Scheduled;
    }

    /// `stop(when)`: the last call wins until the source has stopped.
    pub(super) fn stop(&mut self, when: f64) {
        if self.state == PlaybackState::Unscheduled || when < 0.0 {
            debug_assert!(false, "stop after start, at a time >= 0");
            return;
        }
        self.end_time = Some(when);
    }

    /// Withdraw a stop that has not been reached yet (Tone's cancelled stop timeout).
    pub(super) fn cancel_stop(&mut self) {
        if self.state != PlaybackState::Finished {
            self.end_time = None;
        }
    }

    fn start_frame(&self) -> u64 {
        time_to_sample_frame(self.start_time, self.sample_rate, Rounding::Up)
    }

    fn end_frame(&self) -> u64 {
        self.end_time.map_or(u64::MAX, |t| time_to_sample_frame(t, self.sample_rate, Rounding::Up))
    }

    /// The frames of the quantum at `quantum_start` that [`Schedule::update`] will have the source render,
    /// empty when none (only a source that renders reads its params, pulling what is connected to them).
    pub(super) fn frames(&self, quantum_start: u64) -> Range<usize> {
        if !self.active() {
            return 0..0;
        }
        let at = |frame: u64| frame.saturating_sub(quantum_start).min(QUANTUM as u64) as usize;
        at(self.start_frame())..at(self.end_frame())
    }

    /// `UpdateSchedulingInfo`: the frames the source renders in this quantum, and on its first one how far
    /// its start lies past the frame it is rounded to (before it, below 0). The source zeroes the rest.
    pub(super) fn update(&mut self, quantum_start: u64) -> (Range<usize>, f64) {
        let frames = self.frames(quantum_start);
        let quantum_end = quantum_start + QUANTUM as u64;
        let (start_frame, end_frame) = (self.start_frame(), self.end_frame());
        let mut start_offset = 0.0;
        if self.active() && end_frame > quantum_start && start_frame < quantum_end {
            if self.state == PlaybackState::Scheduled {
                self.state = PlaybackState::Playing;
                start_offset = self.start_time * self.sample_rate - start_frame as f64;
            }
            if end_frame <= quantum_end {
                self.state = PlaybackState::Finished;
            }
        } else if end_frame <= quantum_start {
            self.state = PlaybackState::Finished;
        }
        (frames, start_offset)
    }
}
