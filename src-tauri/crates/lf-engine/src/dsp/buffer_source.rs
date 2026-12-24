//! Buffer playback: Blink's AudioBufferSourceNode as the app plays it, a whole buffer looping forward from
//! an offset ([`LoopSource`]), and Tone's looped-table `Noise` ([`Noise`]) on top of it.
//!
//! [`LoopSource`] ports `modules/webaudio/audio_buffer_source_handler.cc` and the scheduling of
//! `audio_scheduled_source_handler.cc` (plus `TimeToSampleFrame` from
//! `platform/audio/audio_utilities.cc`) at Chromium 153.0.8010.12: a start frame rounded up, a
//! sub-frame start carried into the read index, an offset rounded to a frame when `playbackRate` is at
//! its default (else read at a fractional index with linear interpolation), and a rate fixed at the start
//! (the buffer's rate over the context's, times `playbackRate`). One call renders one quantum. Not ported:
//! what no client asks for, which is a stop at the buffer's end or after a duration, loop points inside
//! the buffer, detune, playing backwards and a rate that moves while it plays.
//!
//! [`Noise`] ports `source/Noise.js` with the start/stop state of `source/Source.js`, over Tone
//! 15.1.22's `source/buffer/ToneBufferSource.js` with its `source/OneShotSource.js` gain (no fades: 1
//! from the start, 0 from the stop). Tone stops the native source from its clock's next tick after the
//! stop time; here the native stop lands on the first quantum boundary past it, which renders the same
//! (the gain is at zero from the stop time on). Every start plays the table from
//! a random offset, `random * (duration - 0.001)`, with `random` a draw the caller makes (Tone's
//! `Math.random`); a start while playing stops the old source and starts a new one.
//!
//! Tone builds a node per start; this module keeps a fixed pool and resets a finished source, so
//! starting and rendering never allocate.
//!
//! Ported from Chromium (Blink), Copyright The Chromium Authors, BSD-3-Clause.

use std::ops::Range;
use std::sync::Arc;

use super::gain::GainNode;
use super::param::{self, time_to_sample_frame, Rounding, Timeline, Units, QUANTUM};

/// Channels a source renders (the noise tables are stereo).
pub const MAX_CHANNELS: usize = 2;

/// An AudioBuffer: channels of f32 at a sample rate that may differ from the context's.
pub struct AudioBuffer {
    sample_rate: f32,
    length: usize,
    channels: Vec<Vec<f32>>,
}

impl AudioBuffer {
    pub fn new(sample_rate: f32, channels: Vec<Vec<f32>>) -> Self {
        assert!((1..=MAX_CHANNELS).contains(&channels.len()), "1 or 2 channels");
        let length = channels[0].len();
        assert!(channels.iter().all(|c| c.len() == length), "channels of equal length");
        AudioBuffer { sample_rate, length, channels }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn number_of_channels(&self) -> usize {
        self.channels.len()
    }

    pub fn channel(&self, c: usize) -> &[f32] {
        &self.channels[c]
    }

    pub fn duration(&self) -> f64 {
        self.length as f64 / self.sample_rate as f64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    Unscheduled,
    Scheduled,
    Playing,
    Finished,
}

/// Blink's AudioBufferSourceNode over one looping buffer.
pub struct LoopSource {
    sample_rate: f32,
    buffer: Arc<AudioBuffer>,
    state: PlaybackState,
    start_time: f64,
    end_time: Option<f64>,
    /// Buffer frames per output frame.
    rate: f64,
    virtual_read_index: f64,
    out: [[f32; QUANTUM]; MAX_CHANNELS],
    silent: bool,
}

impl LoopSource {
    pub fn new(sample_rate: f32, buffer: Arc<AudioBuffer>) -> Self {
        LoopSource {
            sample_rate,
            buffer,
            state: PlaybackState::Unscheduled,
            start_time: 0.0,
            end_time: None,
            rate: 1.0,
            virtual_read_index: 0.0,
            out: [[0.0; QUANTUM]; MAX_CHANNELS],
            silent: true,
        }
    }

    pub fn state(&self) -> PlaybackState {
        self.state
    }

    /// A new node (`start(when, offset)`): play from `offset` seconds into the buffer at `playback_rate`,
    /// over and over.
    pub fn start(&mut self, when: f64, offset: f64, playback_rate: f32, frame: u64) {
        debug_assert!(when >= 0.0 && offset >= 0.0 && playback_rate > 0.0, "times >= 0, forward");
        let buffer_rate = self.buffer.sample_rate() as f64;
        let offset = offset.clamp(0.0, self.buffer.duration());
        self.rate = buffer_rate / self.sample_rate as f64 * playback_rate as f64;
        self.virtual_read_index =
            if playback_rate == 1.0 { time_to_sample_frame(offset, buffer_rate, Rounding::Nearest) as f64 } else { offset * buffer_rate };
        self.start_time = when.max(param::context_time(frame, self.sample_rate as f64));
        self.end_time = None;
        self.state = PlaybackState::Scheduled;
        self.silent = true;
    }

    /// `stop(when)`: the last call wins until the source has stopped.
    pub fn stop(&mut self, when: f64) {
        if self.state == PlaybackState::Unscheduled || when < 0.0 {
            debug_assert!(false, "stop after start, at a time >= 0");
            return;
        }
        self.end_time = Some(when.max(0.0));
    }

    /// The last rendered quantum, one slot per buffer channel.
    pub fn output(&self) -> &[[f32; QUANTUM]] {
        &self.out[..self.buffer.number_of_channels()]
    }

    /// Whether the last rendered quantum is silent (Blink's bus flag).
    pub fn silent(&self) -> bool {
        self.silent
    }

    fn zero(&mut self) {
        for c in self.out.iter_mut() {
            c.fill(0.0);
        }
        self.silent = true;
    }

    fn finish(&mut self) {
        self.state = PlaybackState::Finished;
    }

    /// Render the quantum at `quantum_start`.
    pub fn process(&mut self, quantum_start: u64) {
        let (offset, frames, start_time_offset) = self.update_scheduling_info(quantum_start);
        if frames == 0 {
            self.zero();
            return;
        }
        self.render(offset..offset + frames, start_time_offset);
        self.silent = false;
    }

    /// Blink's `UpdateSchedulingInfo`: where in this quantum the source sounds.
    fn update_scheduling_info(&mut self, quantum_start: u64) -> (usize, usize, f64) {
        let sample_rate = self.sample_rate as f64;
        let quantum_end = quantum_start + QUANTUM as u64;
        let start_frame = time_to_sample_frame(self.start_time, sample_rate, Rounding::Up);
        let end_frame = self.end_time.map(|t| time_to_sample_frame(t, sample_rate, Rounding::Up));
        if end_frame.is_some_and(|e| e <= quantum_start) {
            self.finish();
        }
        if matches!(self.state, PlaybackState::Unscheduled | PlaybackState::Finished) || start_frame >= quantum_end {
            self.zero();
            return (0, 0, 0.0);
        }
        let mut start_frame_offset = 0.0;
        if self.state == PlaybackState::Scheduled {
            self.state = PlaybackState::Playing;
            start_frame_offset = self.start_time * sample_rate - start_frame as f64;
        }
        let quantum_frame_offset = (start_frame.saturating_sub(quantum_start) as usize).min(QUANTUM);
        let mut frames = QUANTUM - quantum_frame_offset;
        if frames == 0 {
            self.zero();
            return (quantum_frame_offset, 0, start_frame_offset);
        }
        for c in self.out.iter_mut() {
            c[..quantum_frame_offset].fill(0.0);
        }
        if let Some(end_frame) = end_frame {
            if end_frame >= quantum_start && end_frame <= quantum_end {
                if end_frame < quantum_end {
                    let zero_start = (end_frame - quantum_start) as usize;
                    let to_zero = QUANTUM - zero_start;
                    frames = frames.saturating_sub(to_zero);
                    for c in self.out.iter_mut() {
                        c[zero_start..].fill(0.0);
                    }
                }
                self.finish();
            }
        }
        (quantum_frame_offset, frames, start_frame_offset)
    }

    /// Blink's `RenderFromBuffer` into `frames` of the quantum.
    fn render(&mut self, frames: Range<usize>, start_time_offset: f64) {
        let length = self.buffer.len();
        let (end, rate) = (length as f64, self.rate);
        let mut read = self.virtual_read_index;
        if start_time_offset < 0.0 {
            read += (start_time_offset * rate).abs();
        }
        if read >= end {
            read %= end;
        }
        if rate == 1.0 && read == read.floor() {
            // Frame for frame: whole runs up to the buffer's end.
            let (mut at, mut from) = (frames.start, read as usize);
            while at < frames.end {
                let n = (frames.end - at).min(length - from);
                for (c, out) in self.out[..self.buffer.number_of_channels()].iter_mut().enumerate() {
                    out[at..at + n].copy_from_slice(&self.buffer.channel(c)[from..from + n]);
                }
                at += n;
                from = (from + n) % length;
            }
            self.virtual_read_index = from as f64;
            return;
        }
        for k in frames {
            let i = read as usize;
            let next = if i + 1 < length { i + 1 } else { 0 };
            let factor = read - i as f64;
            for (c, out) in self.out[..self.buffer.number_of_channels()].iter_mut().enumerate() {
                let source = self.buffer.channel(c);
                out[k] = ((1.0 - factor) * source[i] as f64 + factor * source[next] as f64) as f32;
            }
            read += rate;
            if read >= end {
                read = (read - end) % end;
            }
        }
        self.virtual_read_index = read;
    }
}

// ── Tone ────────────────────────────────────────────────────────────────────────────────────────

/// ToneBufferSource: the looping table through OneShotSource's gain.
struct NoiseSource {
    source: LoopSource,
    /// OneShotSource's output gain (built at 0; the start sets it).
    gain: GainNode,
    start_time: f64,
}

impl NoiseSource {
    fn new(sample_rate: f32, table: Arc<AudioBuffer>, frame: u64) -> Self {
        NoiseSource {
            source: LoopSource::new(sample_rate, table),
            gain: GainNode::new(sample_rate as f64, 0.0, Units::Gain, frame),
            start_time: -1.0,
        }
    }

    /// Whether the node waits for its start or sounds.
    fn active(&self) -> bool {
        matches!(self.source.state(), PlaybackState::Scheduled | PlaybackState::Playing)
    }

    /// Tone's `start(time, offset)` on a freshly built node; `now` is Tone's current time.
    fn start(&mut self, time: f64, offset: f64, now: f64, frame: u64) {
        self.gain.reset(0.0, frame);
        self.start_time = time.max(now);
        self.gain.gain.set_value_at_time(1.0, time, frame);
        self.source.start(time, offset.max(0.0), 1.0, frame);
    }

    /// Tone's `stop(time)`: silent from `time`, the native stop after it.
    fn stop(&mut self, time: f64, now: f64, frame: u64) {
        let rate = self.gain.gain.native.sample_rate();
        let g = &mut self.gain.gain;
        // cancelStop: drop a previous stop.
        g.cancel_scheduled_values(self.start_time + 1.0 / rate, frame);
        g.cancel_and_hold_at_time(time, frame);
        g.set_value_at_time(0.0, time, frame);
        if self.active() {
            // Tone's timeout stops the native source on a clock tick after the stop time; the first
            // quantum boundary past it renders the same, the gain being zero from the stop time.
            let quantum = QUANTUM as f64;
            self.source.stop(((time.max(now) * rate / quantum).floor() + 1.0) * quantum / rate);
        }
    }
}

/// Sources one Noise keeps: the playing one plus those still fading or finishing after a restart.
pub const NOISE_POOL: usize = 4;

#[derive(Clone, Copy, Debug)]
struct State {
    time: f64,
    started: bool,
}

/// Tone's Noise over a table (white or pink): restarts from a random offset. Its `Volume` stays at 0 dB
/// (a copy) and is left out.
pub struct Noise {
    sources: [NoiseSource; NOISE_POOL],
    /// The pool slot Tone calls `_source` (the current one), if any.
    current: Option<usize>,
    /// Source.js's `_state` (increasing, memory 100).
    state: Timeline<State>,
    buffer: Arc<AudioBuffer>,
    /// One source's quantum through its gain.
    gated: [[f32; QUANTUM]; MAX_CHANNELS],
    out: [[f32; QUANTUM]; MAX_CHANNELS],
    silent: bool,
}

impl Noise {
    pub fn new(sample_rate: f32, table: Arc<AudioBuffer>, frame: u64) -> Self {
        let mut state = Timeline::new(100, |s: &State| s.time);
        state.add(State { time: 0.0, started: false });
        Noise {
            sources: std::array::from_fn(|_| NoiseSource::new(sample_rate, Arc::clone(&table), frame)),
            current: None,
            state,
            buffer: table,
            gated: [[0.0; QUANTUM]; MAX_CHANNELS],
            out: [[0.0; QUANTUM]; MAX_CHANNELS],
            silent: true,
        }
    }

    fn state_at(&self, time: f64) -> bool {
        self.state.get(time).is_some_and(|s| s.started)
    }

    /// Tone's `start(time)`; `random` is the `Math.random()` draw for the table offset, `now`
    /// Tone's current time.
    pub fn start(&mut self, time: f64, random: f64, now: f64, frame: u64) {
        let time = time.max(now);
        if self.state_at(time) {
            debug_assert!(self.state.get(time).is_some_and(|s| param::gt(time, s.time)), "start after the previous start");
            self.state.cancel(time);
            self.state.add(State { time, started: true });
            // Source.restart: its cancel drops the start just added.
            if self.state_at(time) {
                self.state.cancel(time);
                self.stop_source(time, now, frame);
                self.start_source(time, random, now, frame);
            }
        } else {
            self.state.add(State { time, started: true });
            self.start_source(time, random, now, frame);
        }
    }

    /// Tone's `stop(time)`.
    pub fn stop(&mut self, time: f64, now: f64, frame: u64) {
        let time = time.max(now);
        let next_start = {
            let i = self.state.search(time);
            i >= 0 && self.state.events()[i as usize..].iter().any(|s| s.started)
        };
        if self.state_at(time) || next_start {
            self.stop_source(time, now, frame);
            self.state.cancel(time);
            self.state.add(State { time, started: false });
        }
    }

    fn start_source(&mut self, time: f64, random: f64, now: f64, frame: u64) {
        // A free slot: never started, or played out. With none free, the slot after the current one
        // is taken over.
        let slot = self
            .sources
            .iter()
            .position(|s| !s.active())
            .unwrap_or_else(|| (self.current.map_or(0, |c| c + 1)) % NOISE_POOL);
        let offset = random * (self.buffer.duration() - 0.001);
        self.sources[slot].start(time, offset, now, frame);
        self.current = Some(slot);
    }

    fn stop_source(&mut self, time: f64, now: f64, frame: u64) {
        if let Some(c) = self.current.take() {
            self.sources[c].stop(time, now, frame);
        }
    }

    /// Render the quantum at `quantum_start`.
    pub fn process(&mut self, quantum_start: u64) {
        let gated = &mut self.gated[..self.buffer.number_of_channels()];
        self.silent = true;
        for c in self.out.iter_mut() {
            c.fill(0.0);
        }
        for s in self.sources.iter_mut().filter(|s| s.active()) {
            s.source.process(quantum_start);
            let input = (!s.source.silent()).then(|| s.source.output());
            if !s.gain.process(quantum_start, input, gated) {
                self.silent = false;
                for (m, o) in self.out.iter_mut().zip(gated.iter()) {
                    for (m, &x) in m.iter_mut().zip(o) {
                        *m += x;
                    }
                }
            }
        }
    }

    pub fn output(&self) -> &[[f32; QUANTUM]] {
        &self.out[..self.buffer.number_of_channels()]
    }

    pub fn silent(&self) -> bool {
        self.silent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48000.0;

    fn ramp(rate: f32, frames: usize) -> Arc<AudioBuffer> {
        Arc::new(AudioBuffer::new(rate, vec![(0..frames).map(|k| k as f32).collect()]))
    }

    fn render(s: &mut LoopSource, quanta: u64) -> Vec<f32> {
        let mut out = Vec::new();
        for q in 0..quanta {
            s.process(q * QUANTUM as u64);
            out.extend_from_slice(&s.output()[0]);
        }
        out
    }

    #[test]
    fn default_rates_copy_from_the_nearest_frame_and_loop() {
        let mut s = LoopSource::new(RATE, ramp(RATE, 300));
        s.start(0.0, 10.4 / RATE as f64, 1.0, 0);
        let out = render(&mut s, 4);
        for (n, &x) in out.iter().enumerate() {
            assert_eq!(x, ((10 + n) % 300) as f32, "frame {n}");
        }
    }

    #[test]
    fn a_start_between_frames_skips_the_fraction() {
        let mut s = LoopSource::new(RATE, ramp(24000.0, 1000));
        s.start(100.25 / RATE as f64, 0.0, 1.0, 0);
        let out = render(&mut s, 2);
        assert!(out[..101].iter().all(|&x| x == 0.0));
        // Frame 101 is 0.75 frames after the start, 0.375 frames into the buffer at half rate.
        assert_eq!(out[101], 0.375);
        assert_eq!(out[102], 0.875);
    }

    #[test]
    fn stop_silences_from_the_frame_rounded_up() {
        let mut s = LoopSource::new(RATE, ramp(RATE, 1000));
        s.start(0.0, 0.0, 1.0, 0);
        s.stop(50.5 / RATE as f64);
        let out = render(&mut s, 2);
        assert_eq!(out[50], 50.0);
        assert!(out[51..].iter().all(|&x| x == 0.0));
        assert_eq!(s.state(), PlaybackState::Finished);
    }

    #[test]
    fn a_noise_restart_cuts_the_old_source_and_plays_from_a_new_offset() {
        let table: Vec<Vec<f32>> = (0..2).map(|c| (0..1000).map(|k| (k + 1000 * c) as f32).collect()).collect();
        let table = Arc::new(AudioBuffer::new(RATE, table));
        let mut noise = Noise::new(RATE, Arc::clone(&table), 0);
        noise.start(0.0, 0.5, 0.0, 0);
        noise.start(256.0 / RATE as f64, 0.0, 0.0, 0);
        noise.stop(400.0 / RATE as f64, 0.0, 0);
        let mut out = Vec::new();
        for q in 0..5u64 {
            noise.process(q * QUANTUM as u64);
            out.extend_from_slice(&noise.output()[1]);
        }
        let first = time_to_sample_frame(0.5 * (table.duration() - 0.001), RATE as f64, Rounding::Nearest) as usize;
        for (n, &x) in out.iter().enumerate() {
            let want = match n {
                0..256 => (1000 + (first + n) % 1000) as f32,
                256..400 => (1000 + n - 256) as f32,
                _ => 0.0,
            };
            assert_eq!(x, want, "frame {n}");
        }
    }
}
