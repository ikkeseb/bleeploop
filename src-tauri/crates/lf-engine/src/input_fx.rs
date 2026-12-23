//! OWNS: the input sends: ECHO and REVERB (tester report F15) and RING MOD (F24) on the wet signal (the
//! live slot's output: an amp-sim, or the dry input through an empty live slot), before the record tap.
//! The engine adds their mono sum to the record tap and to the monitor on the frame it renders them, so
//! the player hears what is recorded, and the dry play path gains no latency.
//!
//! Wet only: the dry signal never passes through a send. A send reads the wet signal and renders only
//! its own output (no dry/wet CrossFade, which would change the dry bits and leak its wet path at
//! −56 dB: `dsp::crossfade`), so with the sends on or off the dry part of the record tap and of the
//! monitor is the same bits, and a take's alignment has no FX term (`tests/input_fx.rs`).
//!
//! - ECHO: a feedback delay line (Blink's DelayNode kernel, [`DelayNode`]) whose time is a division of
//!   the clock's beat (the lane delay's divisions, [`DIVISIONS`]), fed `gate · x + feedback · y` and
//!   heard as `level · √(1 − feedback²) · y` (the levels below). The feedback reaches the line on the
//!   frame it is read ([`DelayNode::read_frame`]), so the repeats land on exact multiples of the delay
//!   time, as a lane's `DelayFx` does.
//! - REVERB: its own convolver ([`Convolver`]) over the lanes' bus IR (`effects::reverb_ir`), fed
//!   `gate · x` and heard as `level · (L + R) / 2`: the stereo tail summed to mono as the instruments'
//!   record path sums a stereo synth.
//! - RING MOD: the wet signal times a sine carrier, heard as `gate · level · x · sin φ`; the carrier's
//!   phase φ advances by `2π · freq / sample_rate` a frame (accumulated in f64 and wrapped to [0, 2π)).
//!   For an input without DC the product keeps neither the input's frequencies nor the carrier's,
//!   only their sums and differences (a 1000 Hz note on a 300 Hz carrier sounds at 700 and 1300 Hz); a
//!   DC offset comes out as the carrier itself. Its one state is the carrier's phase, so it has no tail.
//!
//! The levels are linear gains, 0..1 like the lanes' reverb send, and the monitor has no limiter, so
//! at 1 no send should clip a normal guitar signal. The ring's output is never louder than its input
//! (`|sin φ| ≤ 1`): at level 1 the sine carrier puts it about 3 dB under the input (its RMS, `1/√2`).
//! Added to the dry signal, the sum peaks at up to `1 + level` times the input where the carrier's sign
//! agrees with it, as a level-1 echo's first repeat can. The echo line's gain grows with its feedback:
//! `1 / (1 − fb²)` in energy for a broadband input (+10 dB at 0.95), so the echo's level is scaled by
//! `√(1 − fb²)`: at level 1 the whole train of repeats carries the input's energy at any feedback (the
//! first echo at 0.92 of the input at the default 0.4, 0.31 at 0.95). A sustained pitch whose period
//! divides the delay time still adds up in phase, `√((1 + fb) / (1 − fb))` (×6.2 at 0.95): a corner a
//! played note, which decays and wavers, rarely holds. The reverb's normalized IR (−58 dB calibration,
//! `dsp::convolver`) keeps its tail well under the input.
//!
//! # Control
//!
//! As the lane FX (`effects`): every value is a [`ToneParam`] and every change a 20 ms ramp ([`RAMP`])
//! from the frame it lands on, computed per 128-frame quantum on the DSP clock, so a change sounds from
//! the next quantum boundary and any block split renders the same bits. The echo's time ramps from that
//! boundary, for a new tempo as for a new division, so its read head never jumps. The ring's frequency
//! ramps exponentially, as Tone ramps a frequency (`ToneParam::ramp_to`): its phase increment follows the
//! ramp from the next quantum boundary and never jumps to the new value.
//!
//! # Off, and idle
//!
//! On and off move the send's input gate between 0 and 1 over [`RAMP`]: switching off fades what goes
//! in, not what comes out, so the tail rings out at its level with no click. A send that is off and
//! has decayed costs one gate check per quantum and outputs exact zeros:
//!
//! - the echo writes a sample under `FLUSH` (−120 dBFS) into its line as 0 and counts the zeros it
//!   wrote in a row; once they span the line's buffer with the gate shut, everything in reach is 0, and
//!   it renders nothing until the gate opens;
//! - the reverb hands its convolver no input while the gate is shut: the convolver goes silent once
//!   the IR's length has passed without input (Blink's tail rule) and skips its work. Before the gate
//!   first opens it is never called;
//! - the ring has no tail: a quantum whose gate values are all 0 renders nothing, and its carrier's
//!   phase holds still, so the phase depends only on the frames the ring rendered, never on how the
//!   blocks split them.
//!
//! The input OTT is switched as a fourth row of IN FX ([`InputSend::Ott`]) but is no send: it sits on
//! each source before this module reads the wet signal (`slots`, `instruments`, `dsp::ott`), so the
//! sends hear the OTT's output, and nothing here handles it.
//!
//! While all three are silent [`InputFx::render`] says so and the engine adds nothing: the record tap
//! and the monitor are then bit-identical to never having had a send on. Everything is allocated in
//! [`InputFx::new`]; rendering and the controls never allocate.

use crate::api::{InputSend, InputSendParam};
use crate::dsp::convolver::Convolver;
use crate::dsp::delay::DelayNode;
use crate::dsp::fdlibm;
use crate::dsp::fx::{clamp_index, division_beats, Ctl, DIVISIONS, MAX_FEEDBACK, RAMP};
use crate::dsp::param::{AudioParam, Rate, ToneParam, Units, QUANTUM};
use crate::grid::{frames_per_bar, Frame, Meter};

/// The echo line's longest delay: a quarter note at 40 BPM, the slowest tempo, is 1.5 s (a compound
/// meter's quarter at a dotted 40 is 1 s).
const MAX_DELAY: f64 = 2.0;
/// The echo writes a sample below this (−120 dBFS) into its line as 0 (see the module doc).
const FLUSH: f32 = 1e-6;
/// The tempo the echo's time starts from, until the clock hands it one.
pub(crate) const START_BEAT_PERIOD: f64 = 0.5;

/// A param starting at `value`: a gain, or the ring's frequency.
fn gain(sample_rate: f32, units: Units, value: f64, frame: u64) -> ToneParam {
    let native = AudioParam::new(sample_rate as f64, 1.0, f32::MIN, f32::MAX, Rate::A);
    ToneParam::new(native, units, Some(value), frame)
}

/// `param`'s values for the quantum at `q`: sample-accurate while it is automated, else its one value.
/// False when every value is 0.
fn fill(param: &mut ToneParam, q: u64, values: &mut [f32; QUANTUM]) -> bool {
    let native = &mut param.native;
    if native.has_sample_accurate_values(q) {
        native.calculate_sample_accurate_values(q, values, None);
        values.iter().any(|&v| v != 0.0)
    } else {
        let v = native.value(q);
        values.fill(v);
        v != 0.0
    }
}

pub(crate) struct Echo {
    on: bool,
    /// Index into [`DIVISIONS`].
    time: usize,
    feedback: f64,
    level: f64,
    beat_period: f64,
    sample_rate: f32,
    gate: ToneParam,
    feedback_gain: ToneParam,
    level_gain: ToneParam,
    delay: DelayNode,
    gates: [f32; QUANTUM],
    feedbacks: [f32; QUANTUM],
    /// The heard level, compensated for the feedback (module doc).
    levels: [f32; QUANTUM],
    /// Whether `levels` holds any non-zero value in the quantum being rendered.
    level_nonzero: bool,
    /// Zeros written into the line in a row, up to `span`, the line's buffer length.
    quiet: usize,
    span: usize,
    /// The quantum being rendered renders nothing.
    idle: bool,
}

impl Echo {
    fn new(sample_rate: f32, ctl: Ctl) -> Self {
        Echo::build(sample_rate, ctl, false)
    }

    pub(crate) fn new_on(sample_rate: f32, ctl: Ctl) -> Self {
        Echo::build(sample_rate, ctl, true)
    }

    fn build(sample_rate: f32, ctl: Ctl, on: bool) -> Self {
        let time = InputSendParam::EchoTime.range().2 as usize;
        let feedback = InputSendParam::EchoFeedback.range().2;
        let level = InputSendParam::EchoLevel.range().2;
        let delay = DelayNode::new(sample_rate, START_BEAT_PERIOD * division_beats(time), MAX_DELAY, ctl.frame);
        let span = delay.delay.buffer_frames();
        Echo {
            on,
            time,
            feedback,
            level,
            beat_period: START_BEAT_PERIOD,
            sample_rate,
            gate: gain(sample_rate, Units::Gain, if on { 1.0 } else { 0.0 }, ctl.frame),
            feedback_gain: gain(sample_rate, Units::NormalRange, feedback, ctl.frame),
            level_gain: gain(sample_rate, Units::Gain, level, ctl.frame),
            delay,
            gates: [0.0; QUANTUM],
            feedbacks: [0.0; QUANTUM],
            levels: [0.0; QUANTUM],
            level_nonzero: level != 0.0,
            quiet: span,
            span,
            idle: !on,
        }
    }

    pub(crate) fn is_settled(&self, on: bool, ctl: Ctl) -> bool {
        self.on == on && self.gate.is_settled_at(ctl.now, if on { 1.0 } else { 0.0 })
    }

    pub(crate) fn has_level(&self) -> bool {
        self.level_nonzero
    }

    /// Set the starting gate settled, before any frame has rendered (an install that arrives bypassed).
    pub(crate) fn snap_on(&mut self, on: bool) {
        self.on = on;
        self.gate.reset(Some(if on { 1.0 } else { 0.0 }), 0);
        self.idle = !on && self.quiet >= self.span;
    }

    pub(crate) fn set_on(&mut self, on: bool, ctl: Ctl) {
        self.on = on;
        self.gate.ramp_to(if on { 1.0 } else { 0.0 }, RAMP, ctl.now, ctl.frame);
    }

    fn delay_seconds(&self) -> f64 {
        self.beat_period * division_beats(self.time)
    }

    pub(crate) fn set_param(&mut self, param: InputSendParam, value: f64, ctl: Ctl) -> f64 {
        match param {
            InputSendParam::EchoTime => {
                self.time = clamp_index(value, DIVISIONS.len());
                self.retime(ctl);
                self.time as f64
            }
            InputSendParam::EchoFeedback => {
                self.feedback = value.clamp(0.0, MAX_FEEDBACK);
                self.feedback_gain.ramp_to(self.feedback, RAMP, ctl.now, ctl.frame);
                self.feedback
            }
            _ => {
                self.level = value.clamp(0.0, 1.0);
                self.level_gain.ramp_to(self.level, RAMP, ctl.now, ctl.frame);
                self.level
            }
        }
    }

    pub(crate) fn set_beat_period(&mut self, beat_period: f64, ctl: Ctl) {
        self.beat_period = beat_period;
        self.retime(ctl);
    }

    /// The delay time glides to the beat's division: a jump of the read head clicks in a sounding echo.
    /// The ramp starts on the quantum it is first heard from, at the time reached there. Started on the
    /// control's own frame, a change inside a running ramp (a tempo being dragged) would step the read
    /// head back to where it was on that frame.
    fn retime(&mut self, ctl: Ctl) {
        let start = ctl.context_time(self.sample_rate);
        self.delay.delay_time.ramp_to(self.delay_seconds(), RAMP, start, ctl.frame);
    }

    pub(crate) fn begin_quantum(&mut self, q: u64) {
        let open = fill(&mut self.gate, q, &mut self.gates);
        self.idle = !open && self.quiet >= self.span;
        if !self.idle {
            fill(&mut self.feedback_gain, q, &mut self.feedbacks);
            self.level_nonzero = fill(&mut self.level_gain, q, &mut self.levels);
            // The feedback's energy compensation (module doc), per frame so a feedback ramp stays smooth.
            for (level, &fb) in self.levels.iter_mut().zip(&self.feedbacks) {
                *level *= (1.0 - fb * fb).sqrt();
            }
            self.delay.begin_quantum(q, None);
        }
    }

    /// Frames `at..at + input.len()` of the quantum begun into `out`; false (and zeros) while idle.
    pub(crate) fn process(&mut self, at: usize, input: &[f32], out: &mut [f32]) -> bool {
        if self.idle {
            out.fill(0.0);
            return false;
        }
        for (i, (&x, o)) in input.iter().zip(out.iter_mut()).enumerate() {
            let k = at + i;
            let y = self.delay.read_frame(k);
            let mut send = x * self.gates[k] + y * self.feedbacks[k];
            if send.abs() < FLUSH {
                send = 0.0;
                self.quiet = (self.quiet + 1).min(self.span);
            } else {
                self.quiet = 0;
            }
            self.delay.write_frame(k, send);
            *o = y * self.levels[k];
        }
        true
    }
}

pub(crate) struct Reverb {
    on: bool,
    level: f64,
    gate: ToneParam,
    level_gain: ToneParam,
    convolver: Convolver,
    gates: [f32; QUANTUM],
    levels: [f32; QUANTUM],
    /// Whether `levels` holds any non-zero value in the quantum being rendered.
    level_nonzero: bool,
    gated: [f32; QUANTUM],
    wet: [[f32; QUANTUM]; 2],
    /// The gate is shut for the whole quantum being rendered: the convolver gets no input.
    shut: bool,
    /// The gate has opened once; before, the convolver is never called.
    used: bool,
    /// The last frames rendered were silent.
    silent: bool,
}

impl Reverb {
    fn new(sample_rate: f32, ir: [&[f32]; 2], ctl: Ctl) -> Self {
        Reverb::build(sample_rate, ir, ctl, false)
    }

    pub(crate) fn new_on(sample_rate: f32, ir: [&[f32]; 2], ctl: Ctl) -> Self {
        Reverb::build(sample_rate, ir, ctl, true)
    }

    fn build(sample_rate: f32, ir: [&[f32]; 2], ctl: Ctl, on: bool) -> Self {
        let level = InputSendParam::ReverbLevel.range().2;
        Reverb {
            on,
            level,
            gate: gain(sample_rate, Units::Gain, if on { 1.0 } else { 0.0 }, ctl.frame),
            level_gain: gain(sample_rate, Units::Gain, level, ctl.frame),
            convolver: Convolver::new(ir, sample_rate, true),
            gates: [0.0; QUANTUM],
            levels: [0.0; QUANTUM],
            level_nonzero: level != 0.0,
            gated: [0.0; QUANTUM],
            wet: [[0.0; QUANTUM]; 2],
            shut: !on,
            used: false,
            silent: true,
        }
    }

    pub(crate) fn is_settled(&self, on: bool, ctl: Ctl) -> bool {
        self.on == on && self.gate.is_settled_at(ctl.now, if on { 1.0 } else { 0.0 })
    }

    pub(crate) fn has_level(&self) -> bool {
        self.level_nonzero
    }

    /// Set the starting gate settled, before any frame has rendered (an install that arrives bypassed).
    pub(crate) fn snap_on(&mut self, on: bool) {
        self.on = on;
        self.gate.reset(Some(if on { 1.0 } else { 0.0 }), 0);
        self.shut = !on;
        if !on {
            self.used = false;
            self.silent = true;
        }
    }

    pub(crate) fn set_on(&mut self, on: bool, ctl: Ctl) {
        self.on = on;
        self.gate.ramp_to(if on { 1.0 } else { 0.0 }, RAMP, ctl.now, ctl.frame);
    }

    pub(crate) fn set_level(&mut self, value: f64, ctl: Ctl) -> f64 {
        self.level = value.clamp(0.0, 1.0);
        self.level_gain.ramp_to(self.level, RAMP, ctl.now, ctl.frame);
        self.level
    }

    pub(crate) fn begin_quantum(&mut self, q: u64) {
        self.shut = !fill(&mut self.gate, q, &mut self.gates);
        self.used |= !self.shut;
        if self.used {
            self.level_nonzero = fill(&mut self.level_gain, q, &mut self.levels);
        }
    }

    fn convolve(&mut self, frame: u64, at: usize, input: &[f32]) -> bool {
        let n = input.len();
        self.silent = !self.used;
        if self.used {
            let source = if self.shut {
                None
            } else {
                for ((g, &x), &k) in self.gated.iter_mut().zip(input).zip(&self.gates[at..at + n]) {
                    *g = x * k;
                }
                Some(&self.gated[..n])
            };
            let [l, r] = &mut self.wet;
            self.silent = self.convolver.process(frame, source, &mut l[..n], &mut r[..n]);
        }
        !self.silent
    }

    /// Frames `frame..frame + input.len()` (DSP clock; `at` into the quantum begun) into `out`; false
    /// (and zeros) while silent.
    fn process(&mut self, frame: u64, at: usize, input: &[f32], out: &mut [f32]) -> bool {
        if !self.convolve(frame, at, input) {
            out.fill(0.0);
            return false;
        }
        let n = input.len();
        let [l, r] = &self.wet;
        for (((o, &a), &b), &g) in out.iter_mut().zip(&l[..n]).zip(&r[..n]).zip(&self.levels[at..at + n]) {
            *o = crate::fold(a, b) * g;
        }
        true
    }

    /// Stereo wet output (convolver L and R scaled by level, before summing to mono); false (and
    /// zeros) while silent.
    pub(crate) fn process_stereo(&mut self, frame: u64, at: usize, input: &[f32], out_l: &mut [f32], out_r: &mut [f32]) -> bool {
        if !self.convolve(frame, at, input) {
            out_l.fill(0.0);
            out_r.fill(0.0);
            return false;
        }
        self.copy_wet_stereo(at, input.len(), out_l, out_r);
        true
    }

    /// Copy the last convolved chunk's left and right wet outputs (scaled by level) into `out_l`/`out_r`.
    fn copy_wet_stereo(&self, at: usize, n: usize, out_l: &mut [f32], out_r: &mut [f32]) {
        let [l, r] = &self.wet;
        for ((((ol, or), &a), &b), &g) in out_l.iter_mut().zip(out_r.iter_mut()).zip(&l[..n]).zip(&r[..n]).zip(&self.levels[at..at + n]) {
            *ol = a * g;
            *or = b * g;
        }
    }
}

pub(crate) struct Ring {
    on: bool,
    freq: f64,
    level: f64,
    sample_rate: f64,
    gate: ToneParam,
    /// The carrier's frequency in Hz (exponential ramps: [`Units::Frequency`]).
    freq_hz: ToneParam,
    level_gain: ToneParam,
    gates: [f32; QUANTUM],
    freqs: [f32; QUANTUM],
    levels: [f32; QUANTUM],
    /// Whether `levels` holds any non-zero value in the quantum being rendered.
    level_nonzero: bool,
    /// The carrier's phase at the next frame the ring renders, in [0, 2π).
    phase: f64,
    /// The gate is shut for the whole quantum being rendered: it renders nothing.
    idle: bool,
}

impl Ring {
    fn new(sample_rate: f32, ctl: Ctl) -> Self {
        Ring::build(sample_rate, ctl, false)
    }

    pub(crate) fn new_on(sample_rate: f32, ctl: Ctl) -> Self {
        Ring::build(sample_rate, ctl, true)
    }

    fn build(sample_rate: f32, ctl: Ctl, on: bool) -> Self {
        let freq = InputSendParam::RingFreq.range().2;
        let level = InputSendParam::RingLevel.range().2;
        Ring {
            on,
            freq,
            level,
            sample_rate: sample_rate as f64,
            gate: gain(sample_rate, Units::Gain, if on { 1.0 } else { 0.0 }, ctl.frame),
            freq_hz: gain(sample_rate, Units::Frequency, freq, ctl.frame),
            level_gain: gain(sample_rate, Units::Gain, level, ctl.frame),
            gates: [0.0; QUANTUM],
            freqs: [0.0; QUANTUM],
            levels: [0.0; QUANTUM],
            level_nonzero: level != 0.0,
            phase: 0.0,
            idle: !on,
        }
    }

    pub(crate) fn is_settled(&self, on: bool, ctl: Ctl) -> bool {
        self.on == on && self.gate.is_settled_at(ctl.now, if on { 1.0 } else { 0.0 })
    }

    pub(crate) fn has_level(&self) -> bool {
        self.level_nonzero
    }

    pub(crate) fn phase(&self) -> f64 {
        self.phase
    }

    /// Set the starting gate settled, before any frame has rendered (an install that arrives bypassed).
    pub(crate) fn snap_on(&mut self, on: bool) {
        self.on = on;
        self.gate.reset(Some(if on { 1.0 } else { 0.0 }), 0);
        self.idle = !on;
    }

    pub(crate) fn set_on(&mut self, on: bool, ctl: Ctl) {
        self.on = on;
        self.gate.ramp_to(if on { 1.0 } else { 0.0 }, RAMP, ctl.now, ctl.frame);
    }

    pub(crate) fn set_param(&mut self, param: InputSendParam, value: f64, ctl: Ctl) -> f64 {
        let (min, max, _) = param.range();
        let value = value.clamp(min, max);
        if param == InputSendParam::RingFreq {
            self.freq = value;
            self.freq_hz.ramp_to(value, RAMP, ctl.now, ctl.frame);
        } else {
            self.level = value;
            self.level_gain.ramp_to(value, RAMP, ctl.now, ctl.frame);
        }
        value
    }

    pub(crate) fn begin_quantum(&mut self, q: u64) {
        self.idle = !fill(&mut self.gate, q, &mut self.gates);
        if !self.idle {
            fill(&mut self.freq_hz, q, &mut self.freqs);
            self.level_nonzero = fill(&mut self.level_gain, q, &mut self.levels);
        }
    }

    /// Frames `at..at + input.len()` of the quantum begun into `out`; false (and zeros, the phase held)
    /// while idle.
    pub(crate) fn process(&mut self, at: usize, input: &[f32], out: &mut [f32]) -> bool {
        if self.idle {
            out.fill(0.0);
            return false;
        }
        let per_hz = std::f64::consts::TAU / self.sample_rate;
        for (i, (&x, o)) in input.iter().zip(out.iter_mut()).enumerate() {
            let k = at + i;
            *o = self.gates[k] * self.levels[k] * x * fdlibm::sin(self.phase) as f32;
            // The frequency is at most 1500 Hz, far under the sample rate: one wrap a frame at most.
            self.phase += per_hz * self.freqs[k] as f64;
            if self.phase >= std::f64::consts::TAU {
                self.phase -= std::f64::consts::TAU;
            }
        }
        true
    }
}

/// The three input sends and the tempo their echo follows.
pub struct InputFx {
    sample_rate: u32,
    /// Device frames the DSP clock is behind (`effects`).
    offset: Frame,
    /// The echo's quarter-note period (as bits) the clock last handed it; `None` before the first.
    beat_period: Option<u64>,
    echo: Echo,
    reverb: Reverb,
    ring: Ring,
    /// The quantum whose control values are computed.
    prepared: Option<u64>,
    mono: [f32; QUANTUM],
    /// Optional stereo reverb tap (preallocated off the RT thread by [`Self::enable_reverb_stereo_tap`]
    /// for the unit-contract pin test across block sizes; disabled and untouched otherwise).
    reverb_tap: [Vec<f32>; 2],
    reverb_tap_len: usize,
    reverb_tap_enabled: bool,
    reverb_tap_overflow: bool,
}

impl InputFx {
    /// Allocates (the echo's line, the reverb's convolver over `ir`, `effects::reverb_ir`): build it off
    /// the audio thread. Every send starts off.
    pub fn new(sample_rate: u32, ir: [&[f32]; 2]) -> Self {
        let sr = sample_rate as f32;
        let start = Ctl::at(0, sr);
        InputFx {
            sample_rate,
            offset: 0,
            beat_period: None,
            echo: Echo::new(sr, start),
            reverb: Reverb::new(sr, ir, start),
            ring: Ring::new(sr, start),
            prepared: None,
            mono: [0.0; QUANTUM],
            reverb_tap: [Vec::new(), Vec::new()],
            reverb_tap_len: 0,
            reverb_tap_enabled: false,
            reverb_tap_overflow: false,
        }
    }

    pub fn set_offset(&mut self, offset: Frame) {
        self.offset = offset;
    }

    fn dsp(&self, frame: Frame) -> u64 {
        (frame - self.offset) as u64
    }

    fn ctl(&self, frame: Frame) -> Ctl {
        Ctl::at(self.dsp(frame), self.sample_rate as f32)
    }

    /// Whether a send is on. The OTT is no send of these (the engine switches it on the slots and the
    /// instruments): false.
    pub fn is_on(&self, send: InputSend) -> bool {
        match send {
            InputSend::Echo => self.echo.on,
            InputSend::Reverb => self.reverb.on,
            InputSend::Ring => self.ring.on,
            InputSend::Ott => false,
        }
    }

    /// A send's parameter as set; the OTT's are not kept here: no number.
    pub fn param(&self, param: InputSendParam) -> f64 {
        match param {
            InputSendParam::EchoTime => self.echo.time as f64,
            InputSendParam::EchoFeedback => self.echo.feedback,
            InputSendParam::EchoLevel => self.echo.level,
            InputSendParam::ReverbLevel => self.reverb.level,
            InputSendParam::RingFreq => self.ring.freq,
            InputSendParam::RingLevel => self.ring.level,
            InputSendParam::OttDepth | InputSendParam::OttTime | InputSendParam::OttUpward | InputSendParam::OttDownward => f64::NAN,
        }
    }

    /// No send rendered anything in the last frames rendered (all off and decayed, or never on).
    pub fn idle(&self) -> bool {
        self.echo.idle && self.reverb.silent && self.ring.idle
    }

    /// The ring's carrier phase at the next frame it renders, in radians in [0, 2π): what its tests
    /// read.
    pub fn ring_phase(&self) -> f64 {
        self.ring.phase
    }

    /// Preallocate a `max_block`-frame stereo reverb tap off the RT thread (for the unit-contract
    /// pin test before `input_fx.rs` is retired).
    pub(crate) fn enable_reverb_stereo_tap(&mut self, max_block: usize) {
        self.reverb_tap = [vec![0.0; max_block], vec![0.0; max_block]];
        self.reverb_tap_len = 0;
        self.reverb_tap_enabled = true;
        self.reverb_tap_overflow = false;
    }

    /// Reset the stereo reverb tap cursor before rendering the next block.
    pub(crate) fn clear_reverb_stereo_tap(&mut self) {
        self.reverb_tap_len = 0;
        self.reverb_tap_overflow = false;
    }

    /// Unsummed left and right convolver outputs (scaled by level) recorded since the last
    /// [`Self::clear_reverb_stereo_tap`]. Panics off the RT path if any render exceeded the tap's
    /// capacity (never returns a gapped or truncated trace silently).
    pub(crate) fn reverb_stereo_tap(&self) -> [&[f32]; 2] {
        assert!(
            !self.reverb_tap_overflow,
            "reverb stereo tap overflowed capacity {} (rendered more frames than configured before clearing)",
            self.reverb_tap[0].len()
        );
        [&self.reverb_tap[0][..self.reverb_tap_len], &self.reverb_tap[1][..self.reverb_tap_len]]
    }

    pub fn set_on(&mut self, send: InputSend, on: bool, frame: Frame) {
        let ctl = self.ctl(frame);
        match send {
            InputSend::Echo => self.echo.set_on(on, ctl),
            InputSend::Reverb => self.reverb.set_on(on, ctl),
            InputSend::Ring => self.ring.set_on(on, ctl),
            // The engine routes the OTT to the slots and the instruments.
            InputSend::Ott => {}
        }
    }

    /// Clamped to the param's range; a value that is not finite is ignored.
    pub fn set_param(&mut self, param: InputSendParam, value: f64, frame: Frame) {
        if !value.is_finite() {
            return;
        }
        let ctl = self.ctl(frame);
        match param.send() {
            InputSend::Echo => {
                self.echo.set_param(param, value, ctl);
            }
            InputSend::Reverb => {
                self.reverb.set_level(value, ctl);
            }
            InputSend::Ring => {
                self.ring.set_param(param, value, ctl);
            }
            InputSend::Ott => {}
        }
    }

    /// The clock's tempo and meter at `frame`: a new quarter note re-times the echo (`Echo::retime`). The
    /// beat is the bar's quarter note, as the lane delays take it (`LaneFx::follow_grid`).
    pub fn follow_tempo(&mut self, bpm: u32, meter: Meter, frame: Frame) {
        if bpm == 0 {
            return;
        }
        let sr = self.sample_rate as f64;
        let beat_period = frames_per_bar(bpm as f64, self.sample_rate, meter) as f64 / sr / meter.quarters_per_bar();
        if self.beat_period == Some(beat_period.to_bits()) {
            return;
        }
        self.beat_period = Some(beat_period.to_bits());
        let ctl = self.ctl(frame);
        self.echo.set_beat_period(beat_period, ctl);
    }

    /// Render frames `frame..frame + input.len()` of the wet signal `input` into `out`, the three sends'
    /// mono sum. Returns false when nothing sounded (then `out` is all zeros and the engine adds
    /// nothing). Blocks follow each other on the DSP clock.
    pub fn render(&mut self, frame: Frame, input: &[f32], out: &mut [f32]) -> bool {
        debug_assert_eq!(input.len(), out.len());
        let q = QUANTUM as u64;
        let start = self.dsp(frame);
        let mut sounded = false;
        let mut done = 0;
        while done < input.len() {
            let f = start + done as u64;
            let quantum_start = f - f % q;
            if self.prepared != Some(quantum_start) {
                self.echo.begin_quantum(quantum_start);
                self.reverb.begin_quantum(quantum_start);
                self.ring.begin_quantum(quantum_start);
                self.prepared = Some(quantum_start);
            }
            let at = (f - quantum_start) as usize;
            let n = (QUANTUM - at).min(input.len() - done);
            let span = done..done + n;
            let echo = self.echo.process(at, &input[span.clone()], &mut out[span.clone()]);
            let mono = &mut self.mono[..n];
            let rev_sounded = self.reverb.process(f, at, &input[span.clone()], mono);
            if rev_sounded {
                for (o, &r) in out[span.clone()].iter_mut().zip(mono.iter()) {
                    *o += r;
                }
                sounded = true;
            }
            if self.reverb_tap_enabled && !self.reverb_tap_overflow {
                if let Some(end) = self.reverb_tap_len.checked_add(n).filter(|&end| end <= self.reverb_tap[0].len()) {
                    let [tl, tr] = &mut self.reverb_tap;
                    if rev_sounded {
                        self.reverb.copy_wet_stereo(at, n, &mut tl[self.reverb_tap_len..end], &mut tr[self.reverb_tap_len..end]);
                    } else {
                        tl[self.reverb_tap_len..end].fill(0.0);
                        tr[self.reverb_tap_len..end].fill(0.0);
                    }
                    self.reverb_tap_len = end;
                } else {
                    self.reverb_tap_overflow = true;
                }
            }
            if self.ring.process(at, &input[span.clone()], mono) {
                for (o, &r) in out[span].iter_mut().zip(mono.iter()) {
                    *o += r;
                }
                sounded = true;
            }
            sounded |= echo;
            done += n;
        }
        sounded
    }
}
