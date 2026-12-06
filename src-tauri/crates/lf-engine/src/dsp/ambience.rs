//! Delay and reverb after the amp and cabinet, in series as on a pedalboard: a tape-style delay whose
//! repeats feed an algorithmic reverb. Mono in, stereo out, no latency. The dry signal passes centred,
//! at unity and as given; each effect only adds its wet. With both effects off and their fades done,
//! both outputs are the input, bit for bit.
//!
//! - Delay: one line read by a 4-point Hermite head with 0.2 ms of slow wow. Each repeat passes a
//!   180 Hz high-pass and a 3.5 kHz two-pole low-pass, so every repeat is thinner and darker than the
//!   last, and only the regenerated part is soft-limited, so the first repeat is a clean copy and
//!   feedback 10 rings long but stays bounded. A time change crossfades to a second head over 50 ms.
//!   Width: the repeats 13 ms later, high-passed at 300 Hz, are added to the left and subtracted from
//!   the right, so the mono sum holds the centred repeats alone.
//! - Reverb: a 180 Hz two-pole low cut, 18 ms pre-delay and four input allpass diffusers, then an
//!   8-line feedback delay network: Hadamard mixing, an allpass in each line, four lines lightly
//!   modulated, which lowers the late tail's worst spectral peak by up to 1 dB. Each line's gain sets the decay time, 0.4 s at size 0, about
//!   1.6 s at 5 and 6 s at 10; a 4.5 kHz shelf in each line makes the highs die 2.5 times faster. Left
//!   and right take orthogonal sign patterns of the lines. The delay's repeats feed it with the dry.
//! - Switching an effect on or off fades its input and its wet over 25 ms. Faded out it costs nothing,
//!   and it starts from silence when next switched on (that clear runs in `process`: a fill of at most
//!   1 MB at 192 kHz, no allocation). Mix and feedback glide over 5 ms.
//! - The effects take the input clipped to ±4 (+12 dBFS), and silence for a non-finite sample.
//! - Mix knobs set the wet gain, (knob / 10)²: 10 puts the wet at the dry's level. Feedback is
//!   knob / 10 of the filtered repeat. Delay lengths and filter tunings follow the sample rate from
//!   16 kHz up.
//!
//! Cost at 48 kHz, release, both on: 6 to 9 µs per 64-frame block on the dev PC.

use std::f64::consts::{PI, TAU};

/// Panel positions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmbienceParams {
    pub delay_on: bool,
    /// Echo time in ms, 60 to 1200.
    pub delay_ms: f32,
    /// Repeats, 0 (one echo) to 10 (a long, bounded wash).
    pub delay_feedback: f32,
    /// Echo level, 0 to 10.
    pub delay_mix: f32,
    pub reverb_on: bool,
    /// Decay, 0 (a small room, 0.4 s) to 10 (a long hall, 6 s).
    pub reverb_size: f32,
    /// Reverb level, 0 to 10.
    pub reverb_mix: f32,
}

impl Default for AmbienceParams {
    /// Both off. Delay 320 ms with about 24 % feedback and the first echo at 14 % (−17 dB); reverb
    /// about 1.6 s at 10 % (−20 dB).
    fn default() -> Self {
        Self {
            delay_on: false,
            delay_ms: 320.0,
            delay_feedback: 2.4,
            delay_mix: 3.75,
            reverb_on: false,
            reverb_size: 5.0,
            reverb_mix: 3.2,
        }
    }
}

const MAX_DELAY_MS: f64 = 1200.0;
// The effects' input is clipped here (+12 dBFS); the dry is not.
const CEILING: f64 = 4.0;
const FADE_S: f64 = 0.025;
const HEAD_FADE_S: f64 = 0.05;
const GLIDE_S: f64 = 0.005;
const WOW_HZ: f64 = 0.7;
const WOW_S: f64 = 0.0002;
const SIDE_S: f64 = 0.013;
const WIDTH: f64 = 0.5;
// Regenerated repeats saturate softly around this level.
const TAPE: f64 = 0.6;
const PREDELAY_S: f64 = 0.018;
const DIFFUSERS: [(f64, f64); 4] = [(0.0014, 0.6), (0.0021, 0.6), (0.0033, 0.55), (0.0047, 0.55)];
const LINES_S: [f64; 8] = [0.0299, 0.0347, 0.0391, 0.0443, 0.0503, 0.0569, 0.0637, 0.0713];
const INNER_S: [f64; 8] = [0.0031, 0.0067, 0.0043, 0.0097, 0.0053, 0.0113, 0.0079, 0.0023];
const INNER_G: f64 = 0.5;
// (line, rate in Hz); modulation depth in seconds.
const MODULATED: [(usize, f64); 4] = [(0, 0.31), (2, 0.47), (5, 0.73), (7, 0.89)];
const MOD_S: f64 = 0.00015;
const INJECT: [f64; 8] = [1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0, -1.0];
const LEFT: [f64; 8] = [1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0, -1.0];
const RIGHT: [f64; 8] = [1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0, -1.0];
const HF_RATIO: f64 = 0.4;
// Wet level: a sustained guitar's reverb at size 5 and mix 10 about as loud as its dry.
const REVERB_LEVEL: f64 = 0.33;

#[inline]
fn flush(x: f64) -> f64 {
    if x.abs() < 1e-25 {
        0.0
    } else {
        x
    }
}

fn pole(rate: f64, hz: f64) -> f64 {
    let g = (PI * hz / rate).tan();
    g / (1.0 + g)
}

fn smoothstep(r: f64) -> f64 {
    r * r * (3.0 - 2.0 * r)
}

fn knob(x: f32, old: f32, lo: f32, hi: f32) -> f32 {
    if x.is_nan() {
        old
    } else {
        x.clamp(lo, hi)
    }
}

fn mix_gain(k: f32) -> f64 {
    let k = f64::from(k) / 10.0;
    k * k
}

// 0.4 s at 0, 1.6 s at 5, 6 s at 10, geometric between.
fn decay_time(size: f32) -> f64 {
    let size = f64::from(size);
    if size <= 5.0 {
        0.4 * 4f64.powf(size / 5.0)
    } else {
        1.6 * 3.75f64.powf((size - 5.0) / 5.0)
    }
}

// TPT one-pole low-pass.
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

// TPT state-variable filter: (low, high).
#[derive(Default)]
struct Svf {
    s1: f64,
    s2: f64,
}

impl Svf {
    #[inline]
    fn tick(&mut self, x: f64, t: Tuning) -> (f64, f64) {
        let v = x - self.s2;
        let band = t.a * self.s1 + t.b * v;
        let low = self.s2 + t.b * self.s1 + t.c * v;
        self.s1 = flush(2.0 * band - self.s1);
        self.s2 = flush(2.0 * low - self.s2);
        (low, x - t.damping * band - low)
    }
}

// A sine and cosine pair advanced by rotation.
struct Lfo {
    c: f64,
    s: f64,
    cos: f64,
    sin: f64,
}

impl Lfo {
    fn new(rate: f64, hz: f64, phase: f64) -> Self {
        let w = TAU * hz / rate;
        Self {
            c: phase.cos(),
            s: phase.sin(),
            cos: w.cos(),
            sin: w.sin(),
        }
    }

    #[inline]
    fn next(&mut self) -> f64 {
        let c = self.c * self.cos - self.s * self.sin;
        let s = self.s * self.cos + self.c * self.sin;
        let norm = 1.5 - 0.5 * (c * c + s * s);
        self.c = c * norm;
        self.s = s * norm;
        self.s
    }
}

// A circular buffer; `read(d)` is the sample written d writes ago, d ≥ 1.
struct Line {
    buf: Box<[f32]>,
    mask: usize,
    pos: usize,
}

impl Line {
    fn new(longest: usize) -> Self {
        let len = (longest + 4).next_power_of_two();
        Self {
            buf: vec![0.0; len].into_boxed_slice(),
            mask: len - 1,
            pos: 0,
        }
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
    }

    #[inline]
    fn write(&mut self, x: f64) {
        self.buf[self.pos] = flush(x) as f32;
        self.pos = (self.pos + 1) & self.mask;
    }

    #[inline]
    fn read(&self, d: usize) -> f64 {
        f64::from(self.buf[self.pos.wrapping_sub(d) & self.mask])
    }

    #[inline]
    fn linear(&self, d: f64) -> f64 {
        let i = d as usize;
        let t = d - i as f64;
        let a = self.read(i);
        a + t * (self.read(i + 1) - a)
    }

    // d ≥ 2.
    #[inline]
    fn hermite(&self, d: f64) -> f64 {
        let i = d as usize;
        let t = d - i as f64;
        let (x0, x1, x2, x3) = (self.read(i - 1), self.read(i), self.read(i + 1), self.read(i + 2));
        let c1 = 0.5 * (x2 - x0);
        let c2 = x0 - 2.5 * x1 + 2.0 * x2 - 0.5 * x3;
        let c3 = 0.5 * (x3 - x0) + 1.5 * (x1 - x2);
        ((c3 * t + c2) * t + c1) * t + x1
    }
}

struct Allpass {
    line: Line,
    len: usize,
    g: f64,
}

impl Allpass {
    fn new(len: usize, g: f64) -> Self {
        Self {
            line: Line::new(len),
            len,
            g,
        }
    }

    #[inline]
    fn tick(&mut self, x: f64) -> f64 {
        let held = self.line.read(self.len);
        let w = x + self.g * held;
        self.line.write(w);
        held - self.g * w
    }
}

// A 25 ms on/off ramp; `idle` once fully off.
struct Fade {
    ramp: f64,
    step: f64,
    on: bool,
}

impl Fade {
    #[inline]
    fn next(&mut self) -> f64 {
        self.ramp = if self.on {
            (self.ramp + self.step).min(1.0)
        } else {
            (self.ramp - self.step).max(0.0)
        };
        smoothstep(self.ramp)
    }

    fn idle(&self) -> bool {
        !self.on && self.ramp == 0.0
    }
}

struct Delay {
    line: Line,
    side: Line,
    side_len: usize,
    // Head times in samples: the playing one, the one faded to, the one asked for.
    time: f64,
    next: f64,
    asked: f64,
    head: f64,
    head_step: f64,
    wow: Lfo,
    wow_depth: f64,
    low_cut: Pole,
    low_cut_coef: f64,
    high_cut: Svf,
    high_cut_tuning: Tuning,
    side_cut: Pole,
    side_cut_coef: f64,
    feedback: f64,
    mix: f64,
    fade: Fade,
    stale: bool,
}

impl Delay {
    fn clear(&mut self) {
        self.line.clear();
        self.side.clear();
        self.time = self.asked;
        self.next = self.asked;
        self.head = 0.0;
        self.low_cut = Pole::default();
        self.high_cut = Svf::default();
        self.side_cut = Pole::default();
        self.stale = false;
    }

    // Returns (mid, side) of the repeats before the mix.
    #[inline]
    fn tick(&mut self, x: f64, feedback: f64) -> (f64, f64) {
        if self.head == 0.0 && self.asked != self.time {
            self.next = self.asked;
            self.head = self.head_step;
        }
        let wow = self.wow_depth * self.wow.next();
        let mut y = self.line.hermite(self.time + wow);
        if self.head > 0.0 {
            let other = self.line.hermite(self.next + wow);
            y += smoothstep(self.head) * (other - y);
            self.head += self.head_step;
            if self.head >= 1.0 {
                self.time = self.next;
                self.head = 0.0;
            }
        }
        let y = y - self.low_cut.low(y, self.low_cut_coef);
        let y = self.high_cut.tick(y, self.high_cut_tuning).0;
        let regen = feedback * y;
        self.line.write(x + TAPE * regen / (TAPE * TAPE + regen * regen).sqrt());
        let side = self.side.read(self.side_len);
        self.side.write(y);
        (y, side - self.side_cut.low(side, self.side_cut_coef))
    }
}

struct Reverb {
    low_cut: Svf,
    low_cut_tuning: Tuning,
    predelay: Line,
    predelay_len: usize,
    diffusers: [Allpass; 4],
    lines: [Line; 8],
    lens: [usize; 8],
    inner: [Allpass; 8],
    shelf: [Pole; 8],
    shelf_coef: f64,
    mods: [Lfo; 4],
    mod_depth: f64,
    // Per-line loop gains and shelf gains, gliding to their targets.
    gain: [f64; 8],
    gain_target: [f64; 8],
    hf: [f64; 8],
    hf_target: [f64; 8],
    level: f64,
    level_target: f64,
    mix: f64,
    fade: Fade,
    stale: bool,
}

impl Reverb {
    fn clear(&mut self) {
        self.low_cut = Svf::default();
        self.predelay.clear();
        for a in self.diffusers.iter_mut().chain(self.inner.iter_mut()) {
            a.line.clear();
        }
        for line in &mut self.lines {
            line.clear();
        }
        self.shelf = Default::default();
        self.gain = self.gain_target;
        self.hf = self.hf_target;
        self.level = self.level_target;
        self.stale = false;
    }

    fn tune(&mut self, size: f32, rate: f64) {
        let t60 = decay_time(size);
        for i in 0..8 {
            let loop_s = (self.lens[i] + self.inner[i].len) as f64 / rate;
            self.gain_target[i] = 10f64.powf(-3.0 * loop_s / t60);
            self.hf_target[i] = 10f64.powf(-3.0 * loop_s * (1.0 / (HF_RATIO * t60) - 1.0 / t60));
        }
        // Partly offsets the longer tail's extra energy, so a bigger size is a little louder.
        self.level_target = REVERB_LEVEL * (1.6 / t60).powf(0.3);
    }

    #[inline]
    fn tick(&mut self, x: f64, k: f64) -> (f64, f64) {
        for i in 0..8 {
            self.gain[i] += k * (self.gain_target[i] - self.gain[i]);
            self.hf[i] += k * (self.hf_target[i] - self.hf[i]);
        }
        self.level += k * (self.level_target - self.level);
        let x = self.low_cut.tick(x, self.low_cut_tuning).1;
        let held = self.predelay.read(self.predelay_len);
        self.predelay.write(x);
        let mut x = held;
        for a in &mut self.diffusers {
            x = a.tick(x);
        }
        let mut y = [0.0; 8];
        for (i, y) in y.iter_mut().enumerate() {
            *y = self.lines[i].read(self.lens[i]);
        }
        for (m, (i, _)) in self.mods.iter_mut().zip(MODULATED) {
            let d = self.lens[i] as f64 + self.mod_depth * m.next();
            y[i] = self.lines[i].linear(d);
        }
        let (mut left, mut right) = (0.0, 0.0);
        for i in 0..8 {
            let v = self.inner[i].tick(y[i]);
            let low = self.shelf[i].low(v, self.shelf_coef);
            y[i] = self.gain[i] * (low + self.hf[i] * (v - low));
            left += LEFT[i] * y[i];
            right += RIGHT[i] * y[i];
        }
        // Fast Walsh-Hadamard transform, scaled to stay orthonormal.
        let mut h = 1;
        while h < 8 {
            for j in (0..8).step_by(2 * h) {
                for i in j..j + h {
                    let (a, b) = (y[i], y[i + h]);
                    y[i] = a + b;
                    y[i + h] = a - b;
                }
            }
            h *= 2;
        }
        let norm = 8f64.sqrt().recip();
        for i in 0..8 {
            self.lines[i].write(y[i] * norm + INJECT[i] * x);
        }
        (left * self.level, right * self.level)
    }
}

/// The amp's delay and reverb. Each instance owns its buffers, sized for its rate.
pub struct Ambience {
    rate: f64,
    params: AmbienceParams,
    glide: f64,
    delay: Delay,
    reverb: Reverb,
    feedback_target: f64,
    delay_mix_target: f64,
    reverb_mix_target: f64,
}

impl Ambience {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(16000) as f64;
        let samples = |s: f64| (s * rate).round() as usize;
        let max_delay = (MAX_DELAY_MS * 1e-3 + WOW_S) * rate;
        let step = 1.0 / (FADE_S * rate);
        let lens = LINES_S.map(samples);
        let depth = MOD_S * rate;
        let longest: [usize; 8] = std::array::from_fn(|i| lens[i] + depth.ceil() as usize + 2);
        let params = AmbienceParams::default();
        let delay_time = f64::from(params.delay_ms) * 1e-3 * rate;
        let mut a = Self {
            rate,
            params,
            glide: 1.0 - (-1.0 / (GLIDE_S * rate)).exp(),
            delay: Delay {
                line: Line::new(max_delay.ceil() as usize + 4),
                side: Line::new(samples(SIDE_S)),
                side_len: samples(SIDE_S),
                time: delay_time,
                next: delay_time,
                asked: delay_time,
                head: 0.0,
                head_step: 1.0 / (HEAD_FADE_S * rate),
                wow: Lfo::new(rate, WOW_HZ, 0.0),
                wow_depth: WOW_S * rate,
                low_cut: Pole::default(),
                low_cut_coef: pole(rate, 180.0),
                high_cut: Svf::default(),
                high_cut_tuning: Tuning::new(rate, 3500.0, std::f64::consts::FRAC_1_SQRT_2),
                side_cut: Pole::default(),
                side_cut_coef: pole(rate, 300.0),
                feedback: 0.0,
                mix: 0.0,
                fade: Fade {
                    ramp: 0.0,
                    step,
                    on: false,
                },
                stale: false,
            },
            reverb: Reverb {
                low_cut: Svf::default(),
                low_cut_tuning: Tuning::new(rate, 180.0, std::f64::consts::FRAC_1_SQRT_2),
                predelay: Line::new(samples(PREDELAY_S)),
                predelay_len: samples(PREDELAY_S),
                diffusers: DIFFUSERS.map(|(s, g)| Allpass::new(samples(s).max(1), g)),
                lines: longest.map(Line::new),
                lens,
                inner: INNER_S.map(|s| Allpass::new(samples(s).max(1), INNER_G)),
                shelf: Default::default(),
                shelf_coef: pole(rate, 4500.0),
                mods: std::array::from_fn(|j| Lfo::new(rate, MODULATED[j].1, j as f64 * 1.7)),
                mod_depth: depth,
                gain: [0.0; 8],
                gain_target: [0.0; 8],
                hf: [0.0; 8],
                hf_target: [0.0; 8],
                level: 0.0,
                level_target: 0.0,
                mix: 0.0,
                fade: Fade {
                    ramp: 0.0,
                    step,
                    on: false,
                },
                stale: false,
            },
            feedback_target: 0.0,
            delay_mix_target: 0.0,
            reverb_mix_target: 0.0,
        };
        a.apply(params);
        a.reset();
        a
    }

    fn apply(&mut self, p: AmbienceParams) {
        self.params = p;
        self.delay.fade.on = p.delay_on;
        self.delay.asked = f64::from(p.delay_ms) * 1e-3 * self.rate;
        self.feedback_target = f64::from(p.delay_feedback) / 10.0;
        self.delay_mix_target = mix_gain(p.delay_mix);
        self.reverb.fade.on = p.reverb_on;
        self.reverb.tune(p.reverb_size, self.rate);
        self.reverb_mix_target = mix_gain(p.reverb_mix);
    }

    pub fn set_params(&mut self, p: &AmbienceParams) {
        let old = self.params;
        let p = AmbienceParams {
            delay_on: p.delay_on,
            delay_ms: knob(p.delay_ms, old.delay_ms, 60.0, MAX_DELAY_MS as f32),
            delay_feedback: knob(p.delay_feedback, old.delay_feedback, 0.0, 10.0),
            delay_mix: knob(p.delay_mix, old.delay_mix, 0.0, 10.0),
            reverb_on: p.reverb_on,
            reverb_size: knob(p.reverb_size, old.reverb_size, 0.0, 10.0),
            reverb_mix: knob(p.reverb_mix, old.reverb_mix, 0.0, 10.0),
        };
        if p != old {
            self.apply(p);
        }
    }

    /// Silence both tails and jump every control to its panel position.
    pub fn reset(&mut self) {
        self.delay.fade.ramp = if self.delay.fade.on { 1.0 } else { 0.0 };
        self.reverb.fade.ramp = if self.reverb.fade.on { 1.0 } else { 0.0 };
        self.delay.clear();
        self.reverb.clear();
        self.delay.feedback = self.feedback_target;
        self.delay.mix = self.delay_mix_target;
        self.reverb.mix = self.reverb_mix_target;
    }

    /// Adds the wet of `dry` to `dry` on both sides. All three slices should have equal length; release
    /// builds process the common prefix and silence any remaining output frames.
    pub fn process(&mut self, dry: &[f32], out: [&mut [f32]; 2]) {
        let [left, right] = out;
        let lengths = [dry.len(), left.len(), right.len()];
        let n = lengths.into_iter().min().unwrap();
        debug_assert_eq!(lengths, [n; 3]);
        let (left, left_tail) = left.split_at_mut(n);
        let (right, right_tail) = right.split_at_mut(n);
        left_tail.fill(0.0);
        right_tail.fill(0.0);
        let dry = &dry[..n];
        let (d, r) = (&mut self.delay, &mut self.reverb);
        if d.fade.idle() && r.fade.idle() {
            left.copy_from_slice(dry);
            right.copy_from_slice(dry);
            return;
        }
        // A fully faded effect clears its tail before it plays again.
        if d.fade.on && d.stale {
            d.clear();
            d.feedback = self.feedback_target;
            d.mix = self.delay_mix_target;
        }
        if r.fade.on && r.stale {
            r.clear();
            r.mix = self.reverb_mix_target;
        }
        let k = self.glide;
        for ((&input, l), rr) in dry.iter().zip(left.iter_mut()).zip(right.iter_mut()) {
            let x = if input.is_finite() {
                f64::from(input).clamp(-CEILING, CEILING)
            } else {
                0.0
            };
            let (mut mid, mut side) = (0.0, 0.0);
            if !d.fade.idle() {
                d.feedback += k * (self.feedback_target - d.feedback);
                d.mix += k * (self.delay_mix_target - d.mix);
                let g = d.fade.next();
                let (m, s) = d.tick(g * x, d.feedback);
                mid = g * d.mix * m;
                side = g * d.mix * WIDTH * s;
                d.stale = d.fade.idle();
            }
            let (mut wl, mut wr) = (0.0, 0.0);
            if !r.fade.idle() {
                r.mix += k * (self.reverb_mix_target - r.mix);
                let g = r.fade.next();
                let (a, b) = r.tick(g * (x + mid), k);
                wl = g * r.mix * a;
                wr = g * r.mix * b;
                r.stale = r.fade.idle();
            }
            let input = f64::from(input);
            *l = (input + (mid + side + wl)) as f32;
            *rr = (input + (mid - side + wr)) as f32;
        }
    }
}
