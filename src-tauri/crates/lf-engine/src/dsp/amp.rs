//! A mono guitar preamp, tone stack, power stage and closed-back 4×12. Gain blends in an
//! 88 Hz input cut and a broad 850 Hz lift. The clean end retains the low strings. The 45 dB
//! drive range is shared by two biased soft saturators, with capacitive coupling and a voicing
//! low-pass between them. A three-band active EQ feeds a lightly driven power stage.
//! All three nonlinearities and the EQ run at 8×. The two symmetric 320-tap Blackman-windowed
//! sinc filters contribute 319 high-rate ticks together. Taking phase seven on return gives
//! exactly 39 host frames of transport delay. The analog-style filters add frequency-dependent phase.
//! The cabinet stays warm through the bypass fade. Static drive compensation follows the two
//! stages' compression at a reference DI level, preserving the player's dynamics.

use std::f64::consts::{PI, TAU};

const OS: usize = 8;
const TAPS: usize = 40; // per phase
const BLOCK: usize = 64;
const HISTORY: usize = TAPS - 1;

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
    pub cab: bool,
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
        }
    }
}

#[inline]
fn flush(x: f64) -> f64 {
    if x.abs() < 1e-25 {
        0.0
    } else {
        x
    }
}

// TPT integrators. The tone shelves mix the low or high output with dry, moving the pole
// with gain to keep the shelf midpoint at its panel frequency for both boost and cut.
#[derive(Default)]
struct Pole(f64);

impl Pole {
    #[inline]
    fn low(&mut self, x: f64, coef: f64) -> f64 {
        let step = (x - self.0) * coef;
        let y = self.0 + step;
        self.0 = flush(y + step);
        y
    }
}

fn pole(g: f64) -> f64 {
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

#[derive(Clone, Copy, Default)]
struct Controls {
    drive: f64,
    tight: f64,
    cut: f64,
    bass: f64,
    bass_pole: f64,
    mid: f64,
    treble: f64,
    treble_pole: f64,
    output: f64,
    cab: f64,
}

impl Controls {
    fn new(p: AmpParams, rate: f64) -> Self {
        let high_rate = rate * OS as f64;
        let tight = f64::from(p.gain) / 10.0;
        let drive = 10f64.powf(22.5 * tight / 20.0);
        let tone = |knob: f32| 10f64.powf(2.4 * (f64::from(knob) - 5.0) / 20.0);
        let bass = tone(p.bass);
        let treble = tone(p.treble);
        let reference = 0.15;
        let total = drive * drive;
        let makeup = (1.0 + reference * reference * (drive * drive + total * total)).sqrt() / total;
        Self {
            drive,
            tight,
            cut: pole((PI * (32000.0 - 24000.0 * tight) / high_rate).tan()),
            bass: bass - 1.0,
            bass_pole: pole((PI * 100.0 / high_rate).tan() / bass.sqrt()),
            mid: tone(p.mid) - 1.0,
            treble: treble - 1.0,
            treble_pole: pole((PI * 3000.0 / high_rate).tan() * treble.sqrt()),
            output: makeup * 10f64.powf(f64::from(p.level_db) / 20.0),
            cab: u8::from(p.cab) as f64,
        }
    }

    #[inline]
    fn glide(&mut self, target: &Self, k: f64) {
        let glide = |value: &mut f64, goal| *value = flush(*value + k * (goal - *value));
        glide(&mut self.drive, target.drive);
        glide(&mut self.tight, target.tight);
        glide(&mut self.cut, target.cut);
        glide(&mut self.bass, target.bass);
        glide(&mut self.bass_pole, target.bass_pole);
        glide(&mut self.mid, target.mid);
        glide(&mut self.treble, target.treble);
        glide(&mut self.treble_pole, target.treble_pole);
        glide(&mut self.output, target.output);
        glide(&mut self.cab, target.cab);
    }
}

fn saturate(x: f64) -> f64 {
    x / (1.0 + x * x).sqrt()
}

// Zero the quiescent output of each biased stage.
fn triode(x: f64, bias: f64) -> f64 {
    saturate(x + bias) - saturate(bias)
}

#[derive(Default)]
struct Memory {
    input: Pole,
    tight: Pole,
    hump: Resonator,
    coupling: Pole,
    rolloff: Pole,
    dc: Pole,
    bass: Pole,
    mid: Resonator,
    treble: Pole,
    speaker: [Resonator; 6],
    output_dc: Pole,
}

/// A mono amp. Each instance owns its filter memories and fixed-size resampling workspace.
pub struct Amp {
    rate: f64,
    params: AmpParams,
    control: Controls,
    target: Controls,
    glide: f64,
    clean_hp: f64,
    tight_hp: f64,
    coupling_hp: f64,
    dc_hp: f64,
    output_hp: f64,
    hump: Tuning,
    mid: Tuning,
    cabinet: [Tuning; 6],
    mem: Memory,
    kernel: [[f32; OS]; TAPS],
    input: [f32; HISTORY + BLOCK],
    shaped: [[f32; OS]; HISTORY + BLOCK],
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
            *h = (window * (TAU * 0.427 * t / OS as f64).sin() / (PI * t)) as f32;
        }
        Self {
            rate,
            params,
            control: target,
            target,
            glide: 1.0 - (-1.0 / (0.005 * rate)).exp(),
            clean_hp: pole((PI * 12.0 / rate).tan()),
            tight_hp: pole((PI * 88.0 / rate).tan()),
            coupling_hp: pole((PI * 12.0 / high_rate).tan()),
            dc_hp: pole((PI * 6.0 / high_rate).tan()),
            output_hp: pole((PI * 5.0 / rate).tan()),
            hump: tune(850.0, 0.73),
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
            shaped: [[0.0; OS]; HISTORY + BLOCK],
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
        };
        if params != old {
            self.target = Controls::new(params, self.rate);
            self.params = params;
        }
    }

    /// Clear all audio history and start the next note at the requested panel positions.
    pub fn reset(&mut self) {
        self.control = self.target;
        self.mem = Memory::default();
        self.input.fill(0.0);
        self.shaped.fill([0.0; OS]);
    }

    pub fn latency(&self) -> u32 {
        HISTORY as u32
    }

    /// Processes the mean of the two input channels and writes it to both outputs.
    /// All four slices have the same length, including zero.
    pub fn process(&mut self, input: [&[f32]; 2], out: [&mut [f32]; 2]) {
        let [left, right] = out;
        for (block, (l, r)) in left.chunks_mut(BLOCK).zip(right.chunks_mut(BLOCK)).enumerate() {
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
                self.control.glide(&self.target, self.glide);
                let c = self.control;
                let m = &mut self.mem;
                let clean = x - m.input.low(x, self.clean_hp);
                let tight = clean - m.tight.low(clean, self.tight_hp);
                let hump = m.hump.bands(tight, self.hump).0;
                self.input[HISTORY + i] = flush(clean + c.tight * (tight - clean + 0.55 * hump)) as f32;

                let mut phases = [0.0; OS];
                for (&sample, row) in self.input[i..i + TAPS].iter().zip(self.kernel.iter().rev()) {
                    for (phase, &h) in phases.iter_mut().zip(row) {
                        *phase += sample * h;
                    }
                }
                for phase in &mut phases {
                    let x = triode(f64::from(*phase) * OS as f64 * c.drive, 0.11);
                    let ac = x - m.coupling.low(x, self.coupling_hp);
                    let x = triode(m.rolloff.low(ac, c.cut) * c.drive, -0.065);
                    let x = x - m.dc.low(x, self.dc_hp);
                    let x = x + c.bass * m.bass.low(x, c.bass_pole);
                    let x = x + c.mid * m.mid.bands(x, self.mid).0;
                    let x = x + c.treble * (x - m.treble.low(x, c.treble_pole));
                    *phase = flush(saturate(x * 0.38) / 0.38) as f32;
                }
                self.shaped[HISTORY + i] = phases;
                // Symmetry makes the decimator's phase-seven dot use the rows in forward order.
                let mut sums = [0.0; OS];
                for (frame, row) in self.shaped[i..i + TAPS].iter().zip(&self.kernel) {
                    for k in 0..OS {
                        sums[k] += frame[k] * row[k];
                    }
                }
                let dry = f64::from(sums.iter().sum::<f32>());
                let [hp, bump, dip, presence, lp1, lp2] = &mut m.speaker;
                let (band, low) = hp.bands(dry, self.cabinet[0]);
                let x = dry - band - low;
                let x = x + 0.58 * bump.bands(x, self.cabinet[1]).0;
                let x = x - 0.32 * dip.bands(x, self.cabinet[2]).0;
                let x = x + 0.45 * presence.bands(x, self.cabinet[3]).0;
                let x = lp2.bands(lp1.bands(x, self.cabinet[4]).1, self.cabinet[5]).1;
                let x = (dry + c.cab * (x - dry)) * c.output;
                l[i] = flush(x - m.output_dc.low(x, self.output_hp)) as f32;
                r[i] = l[i];
            }
            self.input.copy_within(l.len()..l.len() + HISTORY, 0);
            self.shaped.copy_within(l.len()..l.len() + HISTORY, 0);
        }
    }
}
