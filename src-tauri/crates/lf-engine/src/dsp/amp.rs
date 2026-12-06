//! A mono guitar preamp, tone stack, power stage and closed-back 4×12, behind an input trim, a noise
//! gate and an overdrive pedal ([`super::drive`]), in that order. Gain blends in an
//! 88 Hz input cut and a broad 850 Hz lift. The clean end retains the low strings. The 45 dB
//! drive range is shared by two biased soft saturators, with capacitive coupling and a voicing
//! low-pass between them. A three-band active EQ feeds a lightly driven power stage.
//! All three nonlinearities and the EQ run at 8×. The two symmetric 320-tap Blackman-windowed
//! sinc filters contribute 319 high-rate ticks together. Taking phase seven on return gives
//! exactly 39 host frames of transport delay. The analog-style filters add frequency-dependent phase.
//! The cabinet stays warm through the bypass fade. Static drive compensation follows the two
//! stages' compression at a reference DI level, preserving the player's dynamics. Filter tuning
//! and control glide times use a minimum host sample rate of 16 kHz.
//!
//! With the pedal on, the raw signal is resampled beside the voiced one: the pedal and then the input
//! voicing run at 8×, and the result crossfades into the first stage's input. With the trim, gate and
//! pedal at their defaults the output is, bit for bit, that of the amp without them.
//!
//! That hand-built amp is the voice [`AmpVoice::Classic`], the default, unchanged bit for bit. The
//! other voices run Neural Amp Modeler captures of amps ([`super::amp_voice`]), local files that a
//! build without them replaces with Classic ([`CAPTURES`]): trim, gate and pedal as above, the
//! pedal's 8× output decimated back to the host rate (off, the gated signal takes the same 39-frame
//! delay, so latency is 39 frames in every voice and switching the pedal does not move the signal in
//! time), then GAIN as drive into the capture (the voicing filters are not applied), CAB choosing the
//! amp+cab capture or the amp alone, a DC blocker, BASS, MID and TREBLE as a ±6 dB post EQ, a static
//! makeup and LEVEL. The captures are 48 kHz models and run unresampled at the host rate: at any other
//! rate their filtering scales with it (44.1 kHz puts every resonance 8 % lower, 96 kHz an octave
//! higher), a known limit. Building an amp builds all six captures it has (about 40 ms, allocating);
//! a switch of voice or cabinet runs the incoming capture muted for 50 ms, then crossfades over
//! 20 ms, and costs up to two captures at once meanwhile.
//!
//! Last, every voice's output feeds the delay and reverb ([`super::ambience`]), which make it stereo.
//! With both off the two outputs are the mono amp, bit for bit.

use super::ambience::{Ambience, AmbienceParams};
use super::amp_voice::{eq_db, Source, Switch, Voices};
use super::drive::{
    gate_threshold, pedal_highpass, pedal_level, pedal_tone, Drive, Gate, GateTiming, Pedal,
};
use std::f64::consts::{PI, TAU};

const OS: usize = 8;
const TAPS: usize = 40; // per phase
pub(super) const BLOCK: usize = 64;
const HISTORY: usize = TAPS - 1;

/// Whether this build holds the amp captures. Without them Clean, Crunch and Lead play Classic.
pub const CAPTURES: bool = cfg!(lf_amp_captures);

/// Which amp plays: the hand-built one, or a captured amp.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AmpVoice {
    /// The hand-built preamp, tone stack, power stage and cabinet.
    #[default]
    Classic,
    /// A captured clean amp: near linear at low GAIN, breaking up toward 10.
    Clean,
    /// A captured crunch amp.
    Crunch,
    /// A captured high-gain lead amp.
    Lead,
}

/// Knob positions as on an amp panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmpParams {
    /// Preamp gain, 0 to 10.
    pub gain: f32,
    /// 100 Hz shelf, 0 to 10, neutral at 5.
    pub bass: f32,
    /// 650 Hz peak, 0 to 10, neutral at 5.
    pub mid: f32,
    /// 3 kHz shelf, 0 to 10, neutral at 5.
    pub treble: f32,
    /// Output trim in dB, −24 to +12.
    pub level_db: f32,
    /// Enable the closed-back 4×12 cabinet.
    pub cab: bool,
    /// Switch the overdrive pedal in.
    pub drive_on: bool,
    /// Pedal drive, 0 (a clean boost) to 10.
    pub drive: f32,
    /// Pedal tone, 0 (dark) to 10.
    pub tone: f32,
    /// Pedal volume, 0 (silent) to 10, unity at 5.
    pub od_level: f32,
    /// Noise gate threshold, 0 (off) to 10.
    pub gate: f32,
    /// Input trim ahead of everything, in dB, −12 to +24.
    pub input_db: f32,
    /// The amp model.
    pub voice: AmpVoice,
    /// Delay and reverb after the amp, both off by default.
    pub ambience: AmbienceParams,
}

impl Default for AmpParams {
    fn default() -> Self {
        Self {
            gain: 5.0,
            bass: 5.0,
            mid: 5.0,
            treble: 5.0,
            level_db: 0.0,
            cab: true,
            drive_on: false,
            drive: 5.0,
            tone: 5.0,
            od_level: 5.0,
            gate: 0.0,
            input_db: 0.0,
            voice: AmpVoice::Classic,
            ambience: AmbienceParams::default(),
        }
    }
}

#[inline]
pub(super) fn flush(x: f64) -> f64 {
    if x.abs() < 1e-25 {
        0.0
    } else {
        x
    }
}

// TPT integrators. The tone shelves mix the low or high output with dry, moving the pole
// with gain to keep the shelf midpoint at its panel frequency for both boost and cut.
#[derive(Default)]
pub(super) struct Pole(f64);

impl Pole {
    #[inline]
    pub(super) fn low(&mut self, x: f64, coef: f64) -> f64 {
        let step = (x - self.0) * coef;
        let y = self.0 + step;
        self.0 = flush(y + step);
        y
    }
}

pub(super) fn pole(g: f64) -> f64 {
    g / (1.0 + g)
}

#[derive(Default)]
struct Resonator {
    s1: f64,
    s2: f64,
}

#[derive(Clone, Copy)]
struct Tuning {
    a: f64,
    b: f64,
    c: f64,
    damping: f64,
}

impl Tuning {
    fn new(rate: f64, hz: f64, q: f64) -> Self {
        let g = (PI * hz / rate).tan();
        let damping = 1.0 / q;
        let a = 1.0 / (1.0 + g * (g + damping));
        Self {
            a,
            b: g * a,
            c: g * g * a,
            damping,
        }
    }
}

impl Resonator {
    #[inline]
    fn bands(&mut self, x: f64, t: Tuning) -> (f64, f64) {
        let v = x - self.s2;
        let band = t.a * self.s1 + t.b * v;
        let low = self.s2 + t.b * self.s1 + t.c * v;
        self.s1 = flush(2.0 * band - self.s1);
        self.s2 = flush(2.0 * low - self.s2);
        (t.damping * band, low)
    }
}

#[derive(Clone, Copy)]
struct Gain {
    tight: f64,
    drive: f64,
    cut: f64,
    makeup: f64,
}

impl Gain {
    fn new(tight: f64, rate: f64) -> Self {
        let drive = 10f64.powf(22.5 * tight / 20.0);
        let total = drive * drive;
        let reference = 0.15;
        Self {
            tight,
            drive,
            cut: pole((PI * (32000.0 - 24000.0 * tight) / (rate * OS as f64)).tan()),
            makeup: (1.0 + reference * reference * (total + total * total)).sqrt() / total,
        }
    }
}

#[derive(Clone, Copy)]
struct Controls {
    gain: Gain,
    bass: f64,
    bass_pole: f64,
    mid: f64,
    treble: f64,
    treble_pole: f64,
    trim: f64,
    cab: f64,
    input: f64,
    pedal: f64,
    drive: Drive,
    tone: f64,
    level: f64,
}

impl Controls {
    fn new(p: AmpParams, rate: f64) -> Self {
        let high_rate = rate * OS as f64;
        let tone = |knob: f32| 10f64.powf(2.4 * (f64::from(knob) - 5.0) / 20.0);
        let bass = tone(p.bass);
        let treble = tone(p.treble);
        Self {
            gain: Gain::new(f64::from(p.gain) / 10.0, rate),
            bass: bass - 1.0,
            bass_pole: pole((PI * 100.0 / high_rate).tan() / bass.sqrt()),
            mid: tone(p.mid) - 1.0,
            treble: treble - 1.0,
            treble_pole: pole((PI * 3000.0 / high_rate).tan() * treble.sqrt()),
            trim: 10f64.powf(f64::from(p.level_db) / 20.0),
            cab: u8::from(p.cab) as f64,
            input: 10f64.powf(f64::from(p.input_db) / 20.0),
            pedal: u8::from(p.drive_on) as f64,
            drive: Drive::new(f64::from(p.drive) / 10.0),
            tone: pedal_tone(p.tone, high_rate),
            level: pedal_level(p.od_level),
        }
    }

    #[inline]
    fn glide(&mut self, target: &Self, k: f64, rate: f64) {
        let glide = |value: &mut f64, goal| *value = flush(*value + k * (goal - *value));
        // One gliding knob drives all four curves. Reuse the settled coefficients between moves.
        if self.gain.tight != target.gain.tight {
            let tight = self.gain.tight + k * (target.gain.tight - self.gain.tight);
            self.gain = if (tight - target.gain.tight).abs() < 1e-12 {
                target.gain
            } else {
                Gain::new(tight, rate)
            };
        }
        glide(&mut self.bass, target.bass);
        glide(&mut self.bass_pole, target.bass_pole);
        glide(&mut self.mid, target.mid);
        glide(&mut self.treble, target.treble);
        glide(&mut self.treble_pole, target.treble_pole);
        glide(&mut self.trim, target.trim);
        glide(&mut self.cab, target.cab);
        glide(&mut self.input, target.input);
        glide(&mut self.pedal, target.pedal);
        if self.drive.knob != target.drive.knob {
            let knob = self.drive.knob + k * (target.drive.knob - self.drive.knob);
            self.drive = if (knob - target.drive.knob).abs() < 1e-12 {
                target.drive
            } else {
                Drive::new(knob)
            };
        }
        glide(&mut self.tone, target.tone);
        glide(&mut self.level, target.level);
    }
}

pub(super) fn saturate(x: f64) -> f64 {
    x / (1.0 + x * x).sqrt()
}

// Zero the quiescent output of each biased stage.
fn triode(x: f64, bias: f64) -> f64 {
    saturate(x + bias) - saturate(bias)
}

// The amp's input voicing, at the host rate for the guitar and at 8× for the pedal's output.
#[derive(Clone, Copy)]
struct Voice {
    clean_hp: f64,
    tight_hp: f64,
    hump: Tuning,
}

impl Voice {
    fn new(rate: f64) -> Self {
        Self {
            clean_hp: pole((PI * 12.0 / rate).tan()),
            tight_hp: pole((PI * 88.0 / rate).tan()),
            hump: Tuning::new(rate, 850.0, 0.73),
        }
    }
}

#[derive(Default)]
struct Voicing {
    input: Pole,
    tight: Pole,
    hump: Resonator,
}

impl Voicing {
    #[inline]
    fn tick(&mut self, x: f64, v: Voice, amount: f64) -> f64 {
        let clean = x - self.input.low(x, v.clean_hp);
        let tight = clean - self.tight.low(clean, v.tight_hp);
        let hump = self.hump.bands(tight, v.hump).0;
        flush(clean + amount * (tight - clean + 0.55 * hump))
    }
}

#[derive(Default)]
struct Memory {
    voicing: Voicing,
    pedal: Pedal,
    boosted: Voicing,
    coupling: Pole,
    rolloff: Pole,
    dc: Pole,
    bass: Pole,
    mid: Resonator,
    treble: Pole,
    speaker: [Resonator; 6],
    output_dc: Pole,
}

impl Memory {
    // The hand-built amp starts again from silence; the pedal, which the captures share, runs on.
    fn clear_classic(&mut self) {
        *self = Memory {
            pedal: std::mem::take(&mut self.pedal),
            ..Memory::default()
        };
    }
}

fn source(p: &AmpParams) -> Source {
    match p.voice {
        AmpVoice::Classic => Source::Classic,
        _ if !CAPTURES => Source::Classic,
        voice => Source::Capture((voice as usize - 1) * 2 + usize::from(p.cab)),
    }
}

// The eight phases of one host frame, from the last `TAPS` frames (1/8 of full scale).
#[inline]
fn upsample(history: &[f32], kernel: &[[f32; OS]; TAPS]) -> [f32; OS] {
    let mut phases = [0.0; OS];
    for (&sample, row) in history.iter().zip(kernel.iter().rev()) {
        for (phase, &h) in phases.iter_mut().zip(row) {
            *phase += sample * h;
        }
    }
    phases
}

// The host-rate sample at phase seven of the last `TAPS` frames of 8× samples.
#[inline]
fn decimate(history: &[[f32; OS]], kernel: &[[f32; OS]; TAPS]) -> f32 {
    let mut sums = [0.0; OS];
    for (frame, row) in history.iter().zip(kernel) {
        for k in 0..OS {
            sums[k] += frame[k] * row[k];
        }
    }
    sums.iter().sum::<f32>()
}

/// A mono amp. Each instance owns its filter memories and fixed-size resampling workspace.
pub struct Amp {
    rate: f64,
    params: AmpParams,
    control: Controls,
    target: Controls,
    glide: f64,
    voice: Voice,
    high_voice: Voice,
    pedal_hp: f64,
    threshold: Option<f64>,
    gate_timing: GateTiming,
    gate: Gate,
    coupling_hp: f64,
    dc_hp: f64,
    output_hp: f64,
    mid: Tuning,
    cabinet: [Tuning; 6],
    mem: Memory,
    kernel: [[f32; OS]; TAPS],
    input: [f32; HISTORY + BLOCK],
    // The pedal's input: the trimmed, gated signal, kept whether or not the pedal is on.
    raw: [f32; HISTORY + BLOCK],
    shaped: [[f32; OS]; HISTORY + BLOCK],
    // The pedal's 8× output, decimated for the captures.
    boosted: [[f32; OS]; HISTORY + BLOCK],
    voices: Voices,
    switch: Switch,
    // One block of the captured path's inputs, per frame.
    captured: [f32; BLOCK],
    tight: [f64; BLOCK],
    trim: [f64; BLOCK],
    fade: [f32; BLOCK],
    voiced: [f32; BLOCK],
    ambience: Ambience,
    // One block of the mono amp, the ambience's dry.
    mono: [f32; BLOCK],
}

impl Amp {
    pub fn new(sample_rate: u32) -> Amp {
        let rate = sample_rate.max(16000) as f64;
        let high_rate = rate * OS as f64;
        let params = AmpParams::default();
        let target = Controls::new(params, rate);
        let tune = |hz, q| Tuning::new(rate, hz, q);
        let mut kernel = [[0.0; OS]; TAPS];
        let last = (TAPS * OS - 1) as f64;
        for (i, h) in kernel.iter_mut().flatten().enumerate() {
            let t = i as f64 - last * 0.5;
            let w = TAU * i as f64 / last;
            let window = 0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos();
            let tap = window * (TAU * 0.427 * t / OS as f64).sin() / (PI * t);
            *h = if tap.abs() < 1e-12 { 0.0 } else { tap as f32 };
        }
        let glide = 1.0 - (-1.0 / (0.005 * rate)).exp();
        Self {
            rate,
            params,
            control: target,
            target,
            glide,
            voice: Voice::new(rate),
            high_voice: Voice::new(high_rate),
            pedal_hp: pedal_highpass(high_rate),
            threshold: gate_threshold(params.gate),
            gate_timing: GateTiming::new(rate),
            gate: Gate::new(gate_threshold(params.gate)),
            coupling_hp: pole((PI * 12.0 / high_rate).tan()),
            dc_hp: pole((PI * 6.0 / high_rate).tan()),
            output_hp: pole((PI * 5.0 / rate).tan()),
            mid: Tuning::new(high_rate, 650.0, 0.84),
            cabinet: [
                tune(75.0, 0.85),
                tune(110.0, 1.3),
                tune(400.0, 0.9),
                tune(2500.0, 1.15),
                tune(4900.0, 0.5411961),
                tune(4900.0, 1.306563),
            ],
            mem: Memory::default(),
            kernel,
            input: [0.0; HISTORY + BLOCK],
            raw: [0.0; HISTORY + BLOCK],
            shaped: [[0.0; OS]; HISTORY + BLOCK],
            boosted: [[0.0; OS]; HISTORY + BLOCK],
            voices: Voices::new(rate, glide),
            switch: Switch::new(rate, source(&params)),
            captured: [0.0; BLOCK],
            tight: [0.0; BLOCK],
            trim: [0.0; BLOCK],
            fade: [0.0; BLOCK],
            voiced: [0.0; BLOCK],
            ambience: Ambience::new(sample_rate),
            mono: [0.0; BLOCK],
        }
    }

    pub fn set_params(&mut self, p: &AmpParams) {
        fn knob(x: f32, old: f32, lo: f32, hi: f32) -> f32 {
            if x.is_nan() {
                old
            } else {
                x.clamp(lo, hi)
            }
        }
        let old = self.params;
        let params = AmpParams {
            gain: knob(p.gain, old.gain, 0.0, 10.0),
            bass: knob(p.bass, old.bass, 0.0, 10.0),
            mid: knob(p.mid, old.mid, 0.0, 10.0),
            treble: knob(p.treble, old.treble, 0.0, 10.0),
            level_db: knob(p.level_db, old.level_db, -24.0, 12.0),
            cab: p.cab,
            drive_on: p.drive_on,
            drive: knob(p.drive, old.drive, 0.0, 10.0),
            tone: knob(p.tone, old.tone, 0.0, 10.0),
            od_level: knob(p.od_level, old.od_level, 0.0, 10.0),
            gate: knob(p.gate, old.gate, 0.0, 10.0),
            input_db: knob(p.input_db, old.input_db, -12.0, 24.0),
            voice: p.voice,
            // The ambience keeps and clamps its own.
            ambience: old.ambience,
        };
        self.ambience.set_params(&p.ambience);
        if params != old {
            self.target = Controls::new(params, self.rate);
            self.threshold = gate_threshold(params.gate);
            self.voices.set_eq([eq_db(params.bass), eq_db(params.mid), eq_db(params.treble)]);
            self.params = params;
        }
    }

    /// Clear all audio history and start the next note at the requested panel positions.
    pub fn reset(&mut self) {
        self.control = self.target;
        self.mem = Memory::default();
        self.gate = Gate::new(self.threshold);
        self.input.fill(0.0);
        self.raw.fill(0.0);
        self.shaped.fill([0.0; OS]);
        self.boosted.fill([0.0; OS]);
        self.voices.reset();
        self.switch.settle(source(&self.params));
        self.ambience.reset();
    }

    pub fn latency(&self) -> u32 {
        HISTORY as u32
    }

    /// Processes the mean of the two input channels; the ambience spreads the result over both outputs.
    /// All four slices should have equal length. Release builds process their common prefix
    /// and silence any remaining output frames.
    pub fn process(&mut self, input: [&[f32]; 2], out: [&mut [f32]; 2]) {
        let [left, right] = out;
        let lengths = [input[0].len(), input[1].len(), left.len(), right.len()];
        let n = lengths.into_iter().min().unwrap();
        debug_assert_eq!(lengths, [n; 4]);
        let (left, left_tail) = left.split_at_mut(n);
        let (right, right_tail) = right.split_at_mut(n);
        left_tail.fill(0.0);
        right_tail.fill(0.0);
        for (block, (l, r)) in left.chunks_mut(BLOCK).zip(right.chunks_mut(BLOCK)).enumerate() {
            match self.switch.begin(source(&self.params)) {
                Some(Source::Classic) => {
                    self.mem.clear_classic();
                    self.input.fill(0.0);
                    self.shaped.fill([0.0; OS]);
                }
                Some(Source::Capture(capture)) => {
                    if !self.switch.runs_other_capture(capture) {
                        self.voices.reset_post();
                    }
                    self.voices.reset_capture(capture);
                }
                None => {}
            }
            let classic = self.switch.runs(Source::Classic);
            let captured = self.switch.runs_capture();
            for i in 0..l.len() {
                let at = block * BLOCK + i;
                let read = |x: f32| {
                    if x.is_finite() {
                        f64::from(x).clamp(-16.0, 16.0)
                    } else {
                        0.0
                    }
                };
                let x = flush((read(input[0][at]) + read(input[1][at])) * 0.5);
                self.control.glide(&self.target, self.glide, self.rate);
                let c = self.control;
                let m = &mut self.mem;
                let x = x * c.input;
                let x = flush(x * self.gate.gain(x, self.threshold, &self.gate_timing));
                self.raw[HISTORY + i] = x as f32;

                // A bypassed pedal costs nothing and starts from silence when it is next switched in.
                let pedal = c.pedal > 0.0;
                let raw = if pedal {
                    upsample(&self.raw[i..i + TAPS], &self.kernel)
                } else {
                    m.pedal = Pedal::default();
                    m.boosted = Voicing::default();
                    [0.0; OS]
                };
                let mut phases = [0.0; OS];
                if classic {
                    self.input[HISTORY + i] = m.voicing.tick(x, self.voice, c.gain.tight) as f32;
                    phases = upsample(&self.input[i..i + TAPS], &self.kernel);
                }
                let mut boosted = [0.0; OS];
                for ((phase, raw), boost) in phases.iter_mut().zip(raw).zip(&mut boosted) {
                    let od = if pedal {
                        let raw = f64::from(raw) * OS as f64;
                        m.pedal.tick(raw, c.drive, self.pedal_hp, c.tone) * c.level
                    } else {
                        0.0
                    };
                    *boost = od as f32;
                    if !classic {
                        continue;
                    }
                    let mut x = f64::from(*phase) * OS as f64;
                    if pedal {
                        let od = m.boosted.tick(od, self.high_voice, c.gain.tight);
                        x += c.pedal * (od - x);
                    }
                    let x = triode(x * c.gain.drive, 0.11);
                    let ac = x - m.coupling.low(x, self.coupling_hp);
                    let x = triode(m.rolloff.low(ac, c.gain.cut) * c.gain.drive, -0.065);
                    let x = x - m.dc.low(x, self.dc_hp);
                    let x = x + c.bass * m.bass.low(x, c.bass_pole);
                    let x = x + c.mid * m.mid.bands(x, self.mid).0;
                    let x = x + c.treble * (x - m.treble.low(x, c.treble_pole));
                    *phase = flush(saturate(x * 0.38) / 0.38) as f32;
                }
                self.boosted[HISTORY + i] = boosted;
                if classic {
                    self.shaped[HISTORY + i] = phases;
                    // Symmetry makes the decimator's phase-seven dot use the rows in forward order.
                    let dry = f64::from(decimate(&self.shaped[i..i + TAPS], &self.kernel));
                    let [hp, bump, dip, presence, lp1, lp2] = &mut m.speaker;
                    let (band, low) = hp.bands(dry, self.cabinet[0]);
                    let x = dry - band - low;
                    let x = x + 0.58 * bump.bands(x, self.cabinet[1]).0;
                    let x = x - 0.32 * dip.bands(x, self.cabinet[2]).0;
                    let x = x + 0.45 * presence.bands(x, self.cabinet[3]).0;
                    let x = lp2.bands(lp1.bands(x, self.cabinet[4]).1, self.cabinet[5]).1;
                    let x = (dry + c.cab * (x - dry)) * (c.gain.makeup * c.trim);
                    l[i] = flush(x - m.output_dc.low(x, self.output_hp)) as f32;
                } else {
                    l[i] = 0.0;
                }
                self.fade[i] = self.switch.step();
                if captured {
                    // The raw signal HISTORY frames ago, or the pedal's output resampled to the same delay.
                    let dry = f64::from(self.raw[i]);
                    let x = if pedal {
                        let od = f64::from(decimate(&self.boosted[i..i + TAPS], &self.kernel));
                        dry + c.pedal * (od - dry)
                    } else {
                        dry
                    };
                    self.captured[i] = x as f32;
                    self.tight[i] = c.gain.tight;
                    self.trim[i] = c.trim;
                }
            }
            if captured {
                let n = l.len();
                self.voices.render(
                    &self.switch,
                    &self.captured[..n],
                    &self.tight[..n],
                    &self.trim[..n],
                    &self.fade[..n],
                    &mut self.voiced[..n],
                );
                let weight = |fade: f32| match (self.switch.from, self.switch.to) {
                    (Source::Classic, Some(_)) => 1.0 - fade,
                    (_, Some(Source::Classic)) => fade,
                    _ => 0.0,
                };
                for ((y, &fade), &voiced) in l.iter_mut().zip(&self.fade).zip(&self.voiced) {
                    let classic = f64::from(weight(fade));
                    *y = flush(f64::from(*y) * classic + f64::from(voiced) * (1.0 - classic)) as f32;
                }
            }
            let mono = &mut self.mono[..l.len()];
            mono.copy_from_slice(l);
            self.ambience.process(mono, [l, r]);
            self.switch.end();
            self.input.copy_within(l.len()..l.len() + HISTORY, 0);
            self.raw.copy_within(l.len()..l.len() + HISTORY, 0);
            self.shaped.copy_within(l.len()..l.len() + HISTORY, 0);
            self.boosted.copy_within(l.len()..l.len() + HISTORY, 0);
        }
    }
}
