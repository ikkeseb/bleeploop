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
//! That amp is the voice [`AmpVoice::Classic`], the default. Clean, Crunch and Lead share a second
//! chain and differ only by a profile of constants (`PROFILES`), measured on real DI guitar. Trim,
//! gate and pedal as above; then, all at 8× from the raw signal (the pedal's output crossfaded in
//! ahead of it): the 12 Hz coupling and a voice's 2nd-order high-pass, so bass reaches the clippers
//! tamed, and a mid bell (none in Lead); three biased clipping stages, antiderivative-antialiased as
//! the pedal is, each with its own drive range over GAIN, a coupling high-pass and a low-pass
//! between them; after the clipping a bell that voices the lows and one that voices the top;
//! Classic's tone stack and power stage (Clean's driven in step with its makeup, so it rounds the
//! pick transients at one output level).
//!
//! Clean's and Crunch's stages follow Classic's curve, which bends from zero. Lead's are straight
//! up to 0.7 of their ceiling and bend into it over a quadratic knee (`Profile::knee`), so a stage
//! adds nothing to a signal that stays under its knee: the lower GAIN is and the softer the note,
//! the cleaner it comes out, and the distortion grows with the pick. Lead cuts its lows ahead of the first
//! stage with two real poles (163 and 980 Hz) and couples its stages at 30 Hz; its second stage is
//! biased to clip the negative side first, and GAIN moves the first stage alone.
//!
//! Clean and Crunch play through a built-in cabinet, tighter below 95 Hz than Classic's, that lifts
//! 2 to 3.5 kHz by 2 to 3 dB and falls above 4 kHz (−11 dB at 6 kHz, −33 dB at 10 kHz re 1 kHz).
//! Lead plays through a recorded one, a Celestion Vintage 30 in a 4×12 (`V30`), by zero-latency
//! convolution ([`super::convolver::MonoConvolver`]); a profile names its voice's cabinet (`Cab`). A
//! per-voice makeup over GAIN, at the power stage's output, holds the voices level with each other
//! and with Classic at default knobs: through its cabinet, Lead's integrated loudness on real DI
//! guitar stays at Crunch's default at every GAIN.
//! Latency is 39 frames in every voice, pedal on or off. One voice runs at a time: a switch dips
//! the output to silence over 10 ms with the outgoing voice at its own knobs, starts the next voice
//! from silence at its knobs and fades it in over 15 ms.
//!
//! Last, every voice's output feeds the delay and reverb ([`super::ambience`]), which make it stereo.
//! With both off the two outputs are the mono amp, bit for bit.

use super::ambience::{Ambience, AmbienceParams};
use super::convolver::MonoConvolver;
use super::drive::{
    gate_threshold, pedal_highpass, pedal_level, pedal_tone, Drive, Gate, GateTiming, Pedal,
};
use std::f64::consts::{PI, TAU};

const OS: usize = 8;
const TAPS: usize = 40; // per phase
pub(super) const BLOCK: usize = 64;
const HISTORY: usize = TAPS - 1;

/// Which amp plays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AmpVoice {
    /// The first hand-built amp: a warm clean that GAIN takes to a thick overdrive.
    #[default]
    Classic,
    /// A glassy clean, scooped in the mids and bright on top, with headroom for hard strums, breaking
    /// up gently past GAIN 7.
    Clean,
    /// A mid-forward crunch that cleans up when played softly.
    Crunch,
    /// A tight, singing lead.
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
    stages: Stages,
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
            stages: Stages::new(profile(p.voice).unwrap_or(0), f64::from(p.gain) / 10.0),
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
        if self.stages.tight != target.stages.tight {
            let tight = self.stages.tight + k * (target.stages.tight - self.stages.tight);
            self.stages = if (tight - target.stages.tight).abs() < 1e-12 {
                target.stages
            } else {
                Stages::new(target.stages.voice, tight)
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

// How far a straight line runs over the knee curve, `t` past the knee's start: nothing up to it, a
// parabola across the knee's width `w`, t − w/2 beyond.
fn excess(t: f64, w: f64) -> f64 {
    let knee = t.clamp(0.0, w);
    knee * knee / (2.0 * w) + (t - w).max(0.0)
}

// The antiderivative of `excess`.
fn excess_integral(t: f64, w: f64) -> f64 {
    if t <= 0.0 {
        0.0
    } else if t < w {
        t * t * t / (6.0 * w)
    } else {
        0.5 * t * (t - w) + w * w / 6.0
    }
}

// A clipping stage that is straight up to ±knee and flat at ±1 past ±(2 − knee).
fn knee_curve(x: f64, knee: f64) -> f64 {
    let w = 2.0 * (1.0 - knee);
    x - excess(x - knee, w) + excess(-x - knee, w)
}

// The mean of `excess` from p to q: the step's share of the antialiased knee stage. Where both ends
// lie on one piece of the curve the mean is written out, so no step size divides by zero and none
// cancels; a step across a piece's end divides the antiderivative's difference by the step, and one
// too short to divide by (which then lies within a millionth of that end) takes the midpoint's value.
#[inline]
fn excess_mean(p: f64, q: f64, w: f64) -> f64 {
    let (low, high) = if p <= q { (p, q) } else { (q, p) };
    if high <= 0.0 {
        0.0
    } else if low >= w {
        0.5 * (p + q) - 0.5 * w
    } else if low >= 0.0 && high <= w {
        (p * p + p * q + q * q) / (6.0 * w)
    } else if high - low >= 1e-6 {
        (excess_integral(q, w) - excess_integral(p, w)) / (q - p)
    } else {
        excess(0.5 * (p + q), w)
    }
}

// The mean of `knee_curve` from u to v, the knee's width `w` given: the curve is the input less its
// excess past the knee on either side.
#[inline]
fn knee_mean(u: f64, v: f64, knee: f64, w: f64) -> f64 {
    0.5 * (u + v) - excess_mean(u - knee, v - knee, w) + excess_mean(-u - knee, -v - knee, w)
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

// The own-built voices share one chain and differ by these constants. Filters are (Hz, Q) and a
// bell adds its band times an amount.
struct Profile {
    // The 2nd-order high-pass ahead of the first stage (0 Hz: none), so the bass does not mush, then
    // the mid bell: a hump into the clipping, a scoop when negative, none at 0.
    tight: (f64, f64),
    hump: (f64, f64, f64),
    // Each stage's drive in dB at GAIN 0 and 10, and its bias.
    drive_db: [(f64, f64); 3],
    bias: [f64; 3],
    // The three stages' curve. 0: `saturate`, which bends from zero. Between 0 and 1: straight up
    // to ±knee, a quadratic knee from there to ±(2 − knee), flat at ±1 beyond (`knee_curve`).
    knee: f64,
    // The coupling high-pass and the low-pass after each of the first two stages.
    couple_hz: f64,
    stage_lp: [f64; 2],
    // After the clipping: a bell on the lows (the bass put back, or the low mids thinned), then one
    // on the top (the upper mids or the air lifted, or the fizz cut).
    restore: (f64, f64, f64),
    presence: (f64, f64, f64),
    // The power stage's drive re the output (times the makeup), so it rounds the pick transients at
    // one output level at every GAIN; 0: Classic's fixed drive.
    power: f64,
    // The output makeup in dB at GAIN 0, 2.5, 5, 7.5 and 10, matched on real DI guitar.
    makeup_db: [f64; 5],
    cab: Cab,
}

// The cabinet a voice plays through.
#[derive(Clone, Copy, PartialEq)]
enum Cab {
    // The built-in 4×12: six filter sections (`VOICED_CAB`).
    Voiced,
    // The recorded Celestion Vintage 30 (`V30`), by convolution.
    V30,
}

// Clean, Crunch and Lead, in `AmpVoice` order.
const PROFILES: [Profile; 3] = [
    Profile {
        tight: (90.0, 0.7),
        hump: (520.0, 0.6, -0.55),
        drive_db: [(-14.0, 10.0), (-8.0, 4.0), (-12.0, 0.0)],
        bias: [0.15, -0.1, 0.0],
        knee: 0.0,
        couple_hz: 20.0,
        stage_lp: [14000.0, 12000.0],
        restore: (220.0, 0.7, -0.35),
        presence: (7000.0, 0.6, 0.4),
        power: 2.0,
        makeup_db: [39.7, 28.8, 17.9, 7.2, -2.7],
        cab: Cab::Voiced,
    },
    Profile {
        tight: (140.0, 0.7),
        hump: (800.0, 0.8, 1.0),
        drive_db: [(5.0, 23.0), (2.0, 14.0), (-12.0, 0.0)],
        bias: [0.25, -0.15, 0.0],
        knee: 0.0,
        couple_hz: 60.0,
        stage_lp: [12000.0, 9000.0],
        restore: (100.0, 0.7, 0.8),
        presence: (3000.0, 0.8, 0.8),
        power: 0.0,
        makeup_db: [3.2, -4.7, -11.1, -15.5, -18.0],
        cab: Cab::Voiced,
    },
    Profile {
        tight: (400.0, 0.35),
        hump: (800.0, 0.8, 0.0),
        drive_db: [(17.0, 35.0), (6.0, 6.0), (12.0, 12.0)],
        bias: [0.4, -0.5, 0.1],
        knee: 0.7,
        couple_hz: 30.0,
        stage_lp: [5000.0, 2200.0],
        restore: (197.0, 0.638, 1.374),
        presence: (6269.0, 2.0, -0.341),
        power: 0.0,
        makeup_db: [-27.2, -28.0, -28.6, -29.0, -29.2],
        cab: Cab::V30,
    },
];

fn profile(voice: AmpVoice) -> Option<usize> {
    match voice {
        AmpVoice::Classic => None,
        voice => Some(voice as usize - 1),
    }
}

// A profile's filters at the 8× rate, and each stage's quiescent output.
#[derive(Clone, Copy)]
struct Tuned {
    tight: Option<Tuning>,
    hump: Tuning,
    couple: f64,
    stage_lp: [f64; 2],
    rest: [f64; 3],
    restore: Tuning,
    presence: Tuning,
}

impl Tuned {
    fn new(p: &Profile, high_rate: f64) -> Self {
        let tune = |(hz, q, _): (f64, f64, f64)| Tuning::new(high_rate, hz, q);
        let low = |hz: f64| pole((PI * hz / high_rate).tan());
        Self {
            tight: (p.tight.0 > 0.0).then(|| Tuning::new(high_rate, p.tight.0, p.tight.1)),
            hump: tune(p.hump),
            couple: low(p.couple_hz),
            stage_lp: p.stage_lp.map(low),
            rest: p.bias.map(|bias| {
                if p.knee > 0.0 {
                    knee_curve(bias, p.knee)
                } else {
                    saturate(bias)
                }
            }),
            restore: tune(p.restore),
            presence: tune(p.presence),
        }
    }
}

// What GAIN sets in an own-built voice: each stage's drive, and the power stage's drive and output
// scale, which carries the output makeup. The makeup acts ahead of the decimator and the cabinet, so
// their memory is at output level and a GAIN drop cannot amplify what a louder setting left there.
#[derive(Clone, Copy)]
struct Stages {
    voice: usize,
    tight: f64,
    drive: [f64; 3],
    power: (f64, f64),
}

impl Stages {
    fn new(voice: usize, tight: f64) -> Self {
        let p = &PROFILES[voice];
        let at = (tight * 4.0).clamp(0.0, 4.0);
        let i = (at as usize).min(3);
        let makeup = 10f64.powf(
            (p.makeup_db[i] + (at - i as f64) * (p.makeup_db[i + 1] - p.makeup_db[i])) / 20.0,
        );
        Self {
            voice,
            tight,
            drive: p.drive_db.map(|(lo, hi)| 10f64.powf((lo + (hi - lo) * tight) / 20.0)),
            power: if p.power > 0.0 {
                (p.power * makeup, 1.0 / p.power)
            } else {
                (0.38, makeup / 0.38)
            },
        }
    }
}

// The own-built voices' built-in cabinet: tighter below 95 Hz than Classic's, a broad lift of 2 to
// 3 dB over 2 to 3.5 kHz with no resonant peak, and a steady fall above 4 kHz. (Hz, Q) per section,
// and the three bells' amounts.
const VOICED_CAB: [(f64, f64); 6] =
    [(95.0, 0.85), (110.0, 1.3), (400.0, 0.9), (3000.0, 1.0), (4400.0, 0.6), (4400.0, 1.1)];
const VOICED_BELLS: [f64; 3] = [0.8, -0.32, 0.5];

// The recorded cabinet: a Celestion Vintage 30 in an oversized 4×12 through an SM57, impulse 12
// ("World Collider") of Jester's Brutal Pack 1.0 by Jester Dyne Productions (Bastian Karschewski),
// CC0 (`THIRD-PARTY-NOTICES.md`). The pack's 48 kHz file, cut at 150 ms (what follows is the room),
// its last 30 ms faded out over a half cosine, scaled to unit energy. It starts on its onset and
// peaks 7 frames in. Mono, raw little-endian f32.
const V30: &[u8] = include_bytes!("amp_v30.f32");
const V30_RATE: f64 = 48000.0;

// The recorded cabinet's response at `rate`: the file as it is at its own rate, else resampled
// through a Blackman-windowed sinc, 32 zero crossings a side, cut off at the lower rate's Nyquist and
// scaled by the rates' ratio. From 80 Hz to min(10 kHz, 0.45 × rate) the magnitude response stays
// within ±0.5 dB of the file's where that is within 20 dB of its peak, and ±1 dB in the notches below
// (measured at 16, 44.1 and 96 kHz): the response starts on its onset, so the resampled ringing ahead
// of it is cut, which no window or longer sinc helps and lead-in frames would only fix as delay.
fn recorded_cab(rate: f64) -> Vec<f32> {
    const ZEROS: f64 = 32.0;
    let recorded: Vec<f32> = V30
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    if rate == V30_RATE {
        return recorded;
    }
    // Recorded frames per frame, the cutoff re the recording's Nyquist, the window's half width.
    let step = V30_RATE / rate;
    let cut = (rate / V30_RATE).min(1.0);
    let reach = ZEROS / cut;
    let frames = (recorded.len() as f64 / step).ceil() as usize;
    (0..frames)
        .map(|frame| {
            let t = frame as f64 * step;
            let first = (t - reach).ceil().max(0.0) as usize;
            let last = ((t + reach).floor() as usize).min(recorded.len() - 1);
            let sum: f64 = (first..=last)
                .map(|k| {
                    let d = t - k as f64;
                    let w = PI * d / reach;
                    let window = 0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos();
                    let x = PI * cut * d;
                    let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                    f64::from(recorded[k]) * window * sinc
                })
                .sum();
            (sum * cut * step) as f32
        })
        .collect()
}

// The own-built chain's memories.
#[derive(Default)]
struct Chain {
    coupling: Pole,
    tight: Resonator,
    hump: Resonator,
    // Each stage's last input, for its antiderivative.
    last: [f64; 3],
    couple: [Pole; 2],
    stage_lp: [Pole; 2],
    dc: Pole,
    restore: Resonator,
    presence: Resonator,
    bass: Pole,
    mid: Resonator,
    treble: Pole,
    speaker: [Resonator; 6],
    output_dc: Pole,
}

impl Chain {
    // An own-built voice's last step: the CAB mix of a frame with and without its cabinet, the
    // output trim and the DC blocker.
    #[inline]
    fn output(&mut self, dry: f64, wet: f64, cab: f64, trim: f64, hp: f64) -> f64 {
        let x = (dry + cab * (wet - dry)) * trim;
        flush(x - self.output_dc.low(x, hp))
    }
}

// A voice switch: the output dips to silence, the next voice starts from silence, and fades in.
struct Dip {
    playing: AmpVoice,
    level: f64,
    out: f64,
    into: f64,
}

impl Dip {
    fn new(rate: f64, voice: AmpVoice) -> Self {
        Self {
            playing: voice,
            level: 1.0,
            out: 1.0 / (0.01 * rate),
            into: 1.0 / (0.015 * rate),
        }
    }

    // The output's gain at the next frame: exactly 1 for as long as no switch runs.
    #[inline]
    fn step(&mut self, want: AmpVoice) -> f64 {
        self.level = if want == self.playing {
            (self.level + self.into).min(1.0)
        } else {
            (self.level - self.out).max(0.0)
        };
        self.level
    }

    // The next frame of output at that gain.
    #[inline]
    fn fade(&mut self, want: AmpVoice, y: f64) -> f32 {
        let level = self.step(want);
        if level < 1.0 {
            (y * level) as f32
        } else {
            y as f32
        }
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
    chain: Chain,
}

impl Memory {
    // A voice starts again from silence; the pedal, which every voice shares, runs on.
    fn clear(&mut self) {
        *self = Memory {
            pedal: std::mem::take(&mut self.pedal),
            ..Memory::default()
        };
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
    // The gate's threshold in play, and the one the panel asks for.
    threshold: Option<f64>,
    target_threshold: Option<f64>,
    gate_timing: GateTiming,
    gate: Gate,
    coupling_hp: f64,
    dc_hp: f64,
    output_hp: f64,
    mid: Tuning,
    cabinet: [Tuning; 6],
    tuned: [Tuned; 3],
    voiced_cab: [Tuning; 6],
    // The recorded cabinet, and each frame's glided CAB mix and output trim while its block waits
    // for the convolution.
    v30: MonoConvolver,
    mix: [(f64, f64); BLOCK],
    dip: Dip,
    mem: Memory,
    kernel: [[f32; OS]; TAPS],
    input: [f32; HISTORY + BLOCK],
    // The trimmed, gated signal: the pedal's input, and the own-built voices'.
    raw: [f32; HISTORY + BLOCK],
    shaped: [[f32; OS]; HISTORY + BLOCK],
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
            target_threshold: gate_threshold(params.gate),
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
            tuned: std::array::from_fn(|k| Tuned::new(&PROFILES[k], high_rate)),
            voiced_cab: VOICED_CAB.map(|(hz, q)| tune(hz, q)),
            v30: MonoConvolver::new(&recorded_cab(rate)),
            mix: [(0.0, 0.0); BLOCK],
            dip: Dip::new(rate, params.voice),
            mem: Memory::default(),
            kernel,
            input: [0.0; HISTORY + BLOCK],
            raw: [0.0; HISTORY + BLOCK],
            shaped: [[0.0; OS]; HISTORY + BLOCK],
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
            self.target_threshold = gate_threshold(params.gate);
            self.params = params;
        }
    }

    /// Clear all audio history and start the next note at the requested panel positions.
    pub fn reset(&mut self) {
        self.control = self.target;
        self.threshold = self.target_threshold;
        self.mem = Memory::default();
        self.v30.reset();
        self.gate = Gate::new(self.threshold);
        self.input.fill(0.0);
        self.raw.fill(0.0);
        self.shaped.fill([0.0; OS]);
        self.dip = Dip::new(self.rate, self.params.voice);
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
            // A dip that reached silence swaps the voice, which starts from silence at its own knobs.
            if self.dip.playing != self.params.voice && self.dip.level == 0.0 {
                self.dip.playing = self.params.voice;
                self.control = self.target;
                self.threshold = self.target_threshold;
                self.mem.clear();
                self.v30.reset();
                self.input.fill(0.0);
                self.shaped.fill([0.0; OS]);
            }
            // While it dips toward another voice, the outgoing one keeps its own controls: its drive
            // and makeup belong together, and the next voice's knobs would blow it up. A dip that
            // reverses glides on.
            let switching = self.dip.playing != self.params.voice;
            if !switching {
                self.threshold = self.target_threshold;
            }
            let playing = profile(self.dip.playing);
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
                if !switching {
                    self.control.glide(&self.target, self.glide, self.rate);
                }
                let c = self.control;
                let x = x * c.input;
                let x = flush(x * self.gate.gain(x, self.threshold, &self.gate_timing));
                self.raw[HISTORY + i] = x as f32;
                // A bypassed pedal costs nothing and starts from silence when it is next switched in.
                if c.pedal <= 0.0 {
                    self.mem.pedal = Pedal::default();
                    self.mem.boosted = Voicing::default();
                }
                let y = match playing {
                    None => self.classic(i, x, &c),
                    Some(voice) => {
                        let dry = self.voiced(i, voice, &c);
                        match PROFILES[voice].cab {
                            Cab::Voiced => self.voiced_cab(dry, &c),
                            // The recorded cabinet takes the block whole, below.
                            Cab::V30 => {
                                l[i] = dry;
                                self.mix[i] = (c.cab, c.trim);
                                continue;
                            }
                        }
                    }
                };
                l[i] = self.dip.fade(self.params.voice, y);
            }
            let mono = &mut self.mono[..l.len()];
            // A voice with the recorded cabinet left its block dry: the convolver runs while such a
            // voice plays, CAB on or off, so the cabinet is warm when CAB fades it in.
            if playing.is_some_and(|voice| PROFILES[voice].cab == Cab::V30) {
                self.v30.process(l, mono);
                for ((y, &wet), &(cab, trim)) in l.iter_mut().zip(mono.iter()).zip(&self.mix) {
                    let out = self.mem.chain.output(
                        f64::from(*y),
                        f64::from(wet),
                        cab,
                        trim,
                        self.output_hp,
                    );
                    *y = self.dip.fade(self.params.voice, out);
                }
            }
            mono.copy_from_slice(l);
            self.ambience.process(mono, [l, r]);
            self.input.copy_within(l.len()..l.len() + HISTORY, 0);
            self.raw.copy_within(l.len()..l.len() + HISTORY, 0);
            self.shaped.copy_within(l.len()..l.len() + HISTORY, 0);
        }
    }

    // One host frame of Classic, from the gated input `x` at block offset `i`.
    #[inline]
    fn classic(&mut self, i: usize, x: f64, c: &Controls) -> f64 {
        let m = &mut self.mem;
        let pedal = c.pedal > 0.0;
        let raw = if pedal {
            upsample(&self.raw[i..i + TAPS], &self.kernel)
        } else {
            [0.0; OS]
        };
        self.input[HISTORY + i] = m.voicing.tick(x, self.voice, c.gain.tight) as f32;
        let mut phases = upsample(&self.input[i..i + TAPS], &self.kernel);
        for (phase, raw) in phases.iter_mut().zip(raw) {
            let mut x = f64::from(*phase) * OS as f64;
            if pedal {
                let raw = f64::from(raw) * OS as f64;
                let od = m.pedal.tick(raw, c.drive, self.pedal_hp, c.tone) * c.level;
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
        flush(x - m.output_dc.low(x, self.output_hp))
    }

    // One host frame of an own-built voice ahead of its cabinet, from the gated input's history at
    // block offset `i`.
    #[inline]
    fn voiced(&mut self, i: usize, voice: usize, c: &Controls) -> f32 {
        let (p, t) = (&PROFILES[voice], self.tuned[voice]);
        let m = &mut self.mem;
        let pedal = c.pedal > 0.0;
        // The knee's width, from ±knee to ±(2 − knee).
        let width = 2.0 * (1.0 - p.knee);
        let mut phases = upsample(&self.raw[i..i + TAPS], &self.kernel);
        for phase in &mut phases {
            let mut x = f64::from(*phase) * OS as f64;
            if pedal {
                let od = m.pedal.tick(x, c.drive, self.pedal_hp, c.tone) * c.level;
                x += c.pedal * (od - x);
            }
            let ch = &mut m.chain;
            let mut x = x - ch.coupling.low(x, self.coupling_hp);
            if let Some(tight) = t.tight {
                let (band, low) = ch.tight.bands(x, tight);
                x -= band + low;
            }
            x += p.hump.2 * ch.hump.bands(x, t.hump).0;
            for k in 0..3 {
                // The mean of the biased stage over the step (its antiderivative, as the pedal's),
                // less its quiescent output.
                let v = flush(x * c.stages.drive[k]);
                let u = std::mem::replace(&mut ch.last[k], v);
                let (u, v) = (u + p.bias[k], v + p.bias[k]);
                let mean = if p.knee > 0.0 {
                    knee_mean(u, v, p.knee, width)
                } else {
                    (u + v) / ((1.0 + u * u).sqrt() + (1.0 + v * v).sqrt())
                };
                x = mean - t.rest[k];
                if k < 2 {
                    x -= ch.couple[k].low(x, t.couple);
                    x = ch.stage_lp[k].low(x, t.stage_lp[k]);
                }
            }
            let x = x - ch.dc.low(x, self.dc_hp);
            let x = x + p.restore.2 * ch.restore.bands(x, t.restore).0;
            let x = x + p.presence.2 * ch.presence.bands(x, t.presence).0;
            let x = x + c.bass * ch.bass.low(x, c.bass_pole);
            let x = x + c.mid * ch.mid.bands(x, self.mid).0;
            let x = x + c.treble * (x - ch.treble.low(x, c.treble_pole));
            let (drive, scale) = c.stages.power;
            *phase = flush(saturate(x * drive) * scale) as f32;
        }
        self.shaped[HISTORY + i] = phases;
        decimate(&self.shaped[i..i + TAPS], &self.kernel)
    }

    // That frame through the built-in cabinet, to the output.
    #[inline]
    fn voiced_cab(&mut self, dry: f32, c: &Controls) -> f64 {
        let dry = f64::from(dry);
        let ch = &mut self.mem.chain;
        let [hp, bump, dip, presence, lp1, lp2] = &mut ch.speaker;
        let cab = &self.voiced_cab;
        let [bump_amount, dip_amount, presence_amount] = VOICED_BELLS;
        let (band, low) = hp.bands(dry, cab[0]);
        let x = dry - band - low;
        let x = x + bump_amount * bump.bands(x, cab[1]).0;
        let x = x + dip_amount * dip.bands(x, cab[2]).0;
        let x = x + presence_amount * presence.bands(x, cab[3]).0;
        let x = lp2.bands(lp1.bands(x, cab[4]).1, cab[5]).1;
        ch.output(dry, x, c.cab, c.trim, self.output_hp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Lead's knee stage averages its curve over each 8× step, by a formula per piece of the curve.
    // A wrong piece or a cancelling quotient is a glitch in the note, so every kind of step (inside
    // a piece, across one end or both, forward and back, from a billionth to a full-drive swing) is
    // held against the curve integrated piece by piece, where Simpson's rule is exact.
    #[test]
    fn the_knee_stage_averages_its_curve_over_any_step() {
        let w = 2.0 * (1.0 - 0.7);
        let integral = |a: f64, b: f64| {
            (b - a) / 6.0 * (excess(a, w) + 4.0 * excess(0.5 * (a + b), w) + excess(b, w))
        };
        let brute = |p: f64, q: f64| {
            let (low, high) = (p.min(q), p.max(q));
            let cuts = [low, 0.0f64.clamp(low, high), w.clamp(low, high), high];
            cuts.windows(2).map(|c| integral(c[0], c[1])).sum::<f64>() / (high - low)
        };
        let starts =
            [-60.0, -1.3, -1e-3, -1e-7, 0.0, 1e-7, 0.2, w - 1e-7, w, w + 1e-7, 0.9, 7.0, 60.0];
        let steps = [1e-9, 9.9e-7, 1.1e-6, 1e-4, 0.05, 0.3, w, 1.0, 10.0, 100.0];
        let mut worst = 0.0f64;
        for p in starts {
            for step in steps {
                for q in [p + step, p - step] {
                    for (p, q) in [(p, q), (q, p)] {
                        let (got, want) = (excess_mean(p, q, w), brute(p, q));
                        worst = worst.max((got - want).abs());
                        assert!((got - want).abs() < 1e-10, "{p} to {q}: {got} against {want}");
                    }
                }
            }
        }
        println!("worst {worst:e}");
        // A step that does not move is the curve itself.
        for x in [-2.0, -0.7, 0.0, 0.69, 1.0, 1.3, 5.0] {
            assert!((knee_mean(x, x, 0.7, w) - knee_curve(x, 0.7)).abs() < 1e-15);
        }
        // Straight to the knee, flat at the ceiling past it.
        for (x, y) in [(0.7, 0.7), (1.3, 1.0), (-9.0, -1.0)] {
            assert!((knee_curve(x, 0.7) - y).abs() < 1e-14);
        }
    }
}
