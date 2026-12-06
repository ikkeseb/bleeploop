//! The input OTT: a three-band upward and downward compressor on what the player plays, built on a model
//! of Xfer Records' free OTT (version 1.3.1), the plug-in behind Ableton's "OTT" preset, with four of its
//! controls (DEPTH, TIME, UP, DOWN). It sits on each source's own sound, before that sound splits into
//! what is heard and what is recorded, so the monitor and the loop carry the same processed signal, only
//! shifted in time: one mono instance on each plugin slot's output after its gain (`slots`: an amp-sim, a
//! plugin synth, an empty live slot's dry input), one stereo instance on the built-in instruments' sum
//! after their levels (`instruments`). One setting drives every instance from the same frame
//! (`Command::SetInputSend` with `InputSend::Ott`, the `Ott*` `InputSendParam`s). The loops, the click
//! and the reverb bus never pass it.
//!
//! The model: the Faust libraries' `co.xfer_ott` (`compressors.lib`), by David Braun, MIT licence
//! (<https://github.com/grame-cncm/faustlibraries>; `THIRD-PARTY-NOTICES.md`), every constant fitted to
//! measurements of the plug-in binary (static curves within 0.03–0.04 dB median, program material's
//! 50 ms envelope within about 0.1 dB median at the plug-in's defaults). The constants below keep its
//! names. BleepLoop is not affiliated with or endorsed by Xfer Records or Ableton. What the model is,
//! and so what the player hears: quiet material lifted by up to about +36 dB, loud material held by a
//! near-infinite ratio above about −39 dBFS (mean square, per band), and a makeup of 9–14 dB, all scaled
//! by DEPTH. That is the sound: dense, bright, noise between notes raised (UP and DEPTH are the player's
//! handles for that, as on the plug-in). The comparison harness that holds the model against an
//! independent port of the Faust source is `examples/ott_compare.rs`.
//!
//! The split: Linkwitz-Riley 4th-order crossovers (two cascaded 2nd-order Butterworth sections, Q =
//! 1/√2) at 88.3 Hz and 2500 Hz, the model's. Low = LP88², the rest = HP88²; mid = LP2500²(rest), high
//! = HP2500²(rest); the low band also passes a 2nd-order allpass at 2500 Hz (Q = 1/√2), which is what
//! LP2500² + HP2500² sum to. So with every band at unity the three bands sum to AP88 · AP2500 of the
//! input: flat in magnitude, only its phase turned. The coefficients are the bilinear transform
//! prewarped at each crossover (the cookbook forms): the same filters as Faust's `fi.crossover3LR4`,
//! there built from state-variable sections.
//!
//! Each band has one envelope follower on its mean square across the instance's channels (the sum of
//! squares over C, as the plug-in links its two channels), a switching one-pole: attack `TA` while the
//! band is above it, release otherwise. Its level E = 10·log10(env) dB. The band's gain, dB ([`gain_db`]):
//! makeup + min(CU, DEPTH·UP·SU·soft(WU, TU − E)) − min(1, DNSHAPE(DEPTH)·FDSTR(DOWN))·soft(WD, E − TD),
//! floored at GMIN, where the makeup is MKSHAPE(DEPTH)·MK and soft is a softplus hinge (0 below, slope 1
//! above). UP and DOWN are the plug-in's Upwd and Dnwd over 0..100 % (their 100..200 % is not offered),
//! DEPTH its Depth. DEPTH 0 is unity on every band, exactly. TIME 0..1 is the plug-in's Time 25..400 %
//! (4^(2·TIME − 1), 100 % at 0.5): the release follows the model's law (piecewise below 100 %,
//! proportional above); the attack stays. The plug-in's threshold, band gains, in/out gain and branch
//! bypasses are at their defaults and not offered. DEPTH, UP and DOWN glide (about 20 ms) so a move never
//! zippers; TIME moves an envelope's coefficient, not the signal, and is taken on its frame.
//!
//! The processed signal then passes a soft ceiling ([`ceiling`]): untouched up to −3 dBFS, never past
//! −1.5 dBFS. The monitor has no limiter, and the master limiter after the bus is a k-rate compressor
//! with a 6 ms pre-delay that lets a fast spike through; the model overshoots an onset after quiet by
//! 10–20 dB (its attack takes 6–10 ms while the quiet's lift is still on), and the crossovers' phase
//! turns a hard edge into a spike of its own. The ceiling holds both under full scale at the device and
//! the monitor (`tests/ott.rs`). It is a function of the sample alone: no state, no lookahead. Where it
//! engages it is a soft clip, and the model's output is no longer the plug-in's there; how often it does
//! on real clips is measured by `examples/ott_compare.rs`.
//!
//! On and off crossfade dry and processed linearly over 10 ms from the command's frame; a switch inside
//! a fade turns from the weight reached. Once off and settled the signal passes untouched, bit for bit.
//! The processor always runs, so a switch on meets warm filters and envelopes. Every state is per frame
//! and a setting applies on its frame, so any block split renders the same bits. No lookahead: no added
//! latency samples; the crossovers' phase is a group delay of their own, on the lows above all (about
//! 4.6 ms at 100 Hz, 0.24 ms at 1 kHz, 0.06 ms at 5 kHz at 48 kHz: `tests/ott.rs`). Filter and envelope
//! state is flushed to zero near the subnormal range, so a decay into silence ends in exact silence (the
//! Faust model adds a −600 dB signal instead).
//!
//! The crossfade passes a momentary null where dry and AP88 · AP2500 of it are out of phase (near 85 Hz
//! and 2.6 kHz); a longer fade only lengthens it. Its depth is measured in `tests/ott.rs`.

use std::f64::consts::{FRAC_1_SQRT_2, LN_10, PI};

/// The crossovers, Hz (the model's `F1`, `F2`).
pub const LOW_SPLIT: f64 = 88.3;
pub const HIGH_SPLIT: f64 = 2500.0;

// The model's fitted constants per band (low, mid, high), named as in `co.xfer_ott`: the upward knee's
// threshold (dB), width and slope, the downward knee's threshold and width, the makeup at DEPTH 1 (dB),
// the upward cap (dB), the floor of the band's gain (dB), the attack (s).
const TU: [f64; 3] = [-46.0171, -46.5885, -47.4393];
const WU: [f64; 3] = [0.0552, 0.4509, 0.0338];
const SU: [f64; 3] = [0.74786, 0.75601, 0.74738];
const TD: [f64; 3] = [-38.9401, -34.8204, -41.6879];
const WD: [f64; 3] = [0.5, 0.530023, 0.5];
const MK: [f64; 3] = [14.0348, 9.05203, 14.064];
const CU: [f64; 3] = [35.901, 36.285, 35.872];
const GMIN: [f64; 3] = [-26.26, -31.70, -25.95];
const TA: [f64; 3] = [0.00621537, 0.006, 0.0096577];
/// `tr(K, pct)`: the release's time constant, seconds, at Time 0, 50 and 100 %, linear between.
const TR: [[f64; 3]; 3] = [[0.0100376, 0.0148167, 0.030877], [0.0118089, 0.0174314, 0.030877], [0.00702632, 0.00702632, 0.0103717]];
/// `mkshape(K, d)` and `dnshape(K, d)`: d · (c0 + d · (c1 + d · c2)), 0 at 0 and 1 at 1.
const MKSHAPE: [[f64; 3]; 3] = [[1.83819, -1.21424, 0.37606], [1.63851, -0.83224, 0.19373], [1.84440, -1.22723, 0.38284]];
const DNSHAPE: [[f64; 3]; 3] = [[0.96509, 0.03154, 0.00337], [0.96161, 0.02205, 0.01634], [0.97286, 0.05778, -0.03064]];
/// `fdstr(p)` over DOWN's 0..1: the downward strength at 0, 0.2, …, 1, linear between.
const FDSTR: [f64; 6] = [0.0, 0.189716, 0.389364, 0.590038, 0.793116, 1.0];

/// The controls' defaults (the UI's too, `InputSendParam::range`), and the glide's time constant.
pub const DEFAULT_DEPTH: f64 = 0.5;
pub const DEFAULT_TIME: f64 = 0.5;
pub const DEFAULT_UPWARD: f64 = 1.0;
pub const DEFAULT_DOWNWARD: f64 = 1.0;
const GLIDE_TAU: f64 = 0.020;
/// The on/off crossfade, seconds.
pub const FADE_SECONDS: f64 = 0.010;
/// The wet path's soft ceiling, linear: identity up to `CEILING_KNEE`, then a tanh curve that meets it
/// with slope 1 and no curvature and approaches `CEILING` without reaching it ([`ceiling`]). With the bus
/// held under −1.5 dBFS the master limiter's own +0.57 dB makeup still leaves the device under −0.9
/// dBFS; a ceiling at −1 dBFS let a square's crossover spikes through to −0.43.
pub const CEILING: f64 = 0.841_395_141_645_195_1; // −1.5 dBFS
pub const CEILING_KNEE: f64 = 0.707_945_784_384_137_9; // −3 dBFS
/// The envelope's floor for the level: E = −200 dB, the model's.
const ENV_FLOOR: f64 = 1e-20;
/// Filter and envelope state below this is flushed to zero: a decay into digital silence would
/// otherwise reach the subnormal range (seconds after the input stops) and slow every frame down.
const TINY: f64 = 1e-30;

/// The softplus hinge, dB: `max(z, 0) + w · ln(1 + e^(−|z|/w))`, 0 far below the knee and `z` far above.
/// Past 40 widths the second term is under 1e-17 of a width, and its exp and log are skipped.
#[inline(always)]
fn soft(w: f64, z: f64) -> f64 {
    let r = z.abs() / w;
    let hinge = z.max(0.0);
    if r > 40.0 {
        hinge
    } else {
        hinge + w * (-r).exp().ln_1p()
    }
}

fn cubic(c: [f64; 3], d: f64) -> f64 {
    d * (c[0] + d * (c[1] + d * c[2]))
}

/// The downward strength at DOWN `down` (0..1): the model's `fdstr`.
fn fdstr(down: f64) -> f64 {
    let x = down.clamp(0.0, 1.0) * 5.0;
    let i = (x as usize).min(4);
    FDSTR[i] + (FDSTR[i + 1] - FDSTR[i]) * (x - i as f64)
}

/// One band's control factors, fixed while DEPTH, UP and DOWN are: the makeup (dB), the upward slope
/// (DEPTH · UP · SU) and the downward factor.
#[derive(Clone, Copy, Default)]
struct Factors {
    makeup: f64,
    up: f64,
    down: f64,
}

impl Factors {
    fn new(band: usize, depth: f64, up: f64, down: f64) -> Factors {
        Factors {
            makeup: cubic(MKSHAPE[band], depth) * MK[band],
            up: depth * up * SU[band],
            down: (cubic(DNSHAPE[band], depth) * fdstr(down)).min(1.0),
        }
    }

    /// The band's gain, dB, at level `e` dB. A branch whose factor is 0 is skipped (it adds exactly 0).
    #[inline(always)]
    fn gain_db(&self, band: usize, e: f64) -> f64 {
        let mut g = self.makeup;
        if self.up != 0.0 {
            g += (self.up * soft(WU[band], TU[band] - e)).min(CU[band]);
        }
        if self.down != 0.0 {
            g -= self.down * soft(WD[band], e - TD[band]);
        }
        g.max(GMIN[band])
    }
}

/// The static law: band `band`'s gain (0 low, 1 mid, 2 high), dB, when its envelope reads `level` dB
/// (10·log10 of its mean square), at DEPTH `depth`, UP `up` and DOWN `down` (each 0..1).
pub fn gain_db(band: usize, level: f64, depth: f64, up: f64, down: f64) -> f64 {
    Factors::new(band, depth, up, down).gain_db(band, level)
}

/// The plug-in's Time (1 = 100 %) at TIME `time`: 4^(2·time − 1), 0.25 at 0, 1 at 0.5 (exactly), 4 at 1.
pub fn model_time(time: f64) -> f64 {
    4f64.powf(2.0 * time - 1.0)
}

/// Band `band`'s release time constant, seconds, at TIME `time`: the model's `tr` at Time up to 100 %,
/// times Time above it.
pub fn release_tau(band: usize, time: f64) -> f64 {
    let t = model_time(time);
    let pct = 100.0 * t.min(1.0);
    let [a, b, c] = TR[band];
    let held = if pct <= 50.0 { a + (b - a) * pct / 50.0 } else { b + (c - b) * (pct - 50.0) / 50.0 };
    held * t.max(1.0)
}

/// The wet path's soft ceiling on one sample: `x` up to `CEILING_KNEE` in magnitude, then
/// `knee + (CEILING − knee) · tanh((|x| − knee) / (CEILING − knee))` with `x`'s sign. Stateless, so it
/// changes nothing about block-size identity.
pub fn ceiling(x: f64) -> f64 {
    let a = x.abs();
    if a <= CEILING_KNEE {
        return x;
    }
    let room = CEILING - CEILING_KNEE;
    (CEILING_KNEE + room * ((a - CEILING_KNEE) / room).tanh()).copysign(x)
}

/// A 2nd-order section's coefficients, normalised by a0.
#[derive(Clone, Copy)]
struct Coefs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

#[derive(Clone, Copy)]
enum Kind {
    Lowpass,
    Highpass,
    Allpass,
}

impl Coefs {
    /// The cookbook section at `f0`, Q = 1/√2: the bilinear transform prewarped at `f0`.
    fn new(kind: Kind, f0: f64, sample_rate: f64) -> Coefs {
        let w0 = 2.0 * PI * f0 / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let (b0, b1, b2) = match kind {
            Kind::Lowpass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0),
            Kind::Highpass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0),
            Kind::Allpass => (1.0 - alpha, -2.0 * cos, 1.0 + alpha),
        };
        Coefs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: -2.0 * cos / a0, a2: (1.0 - alpha) / a0 }
    }

    /// One frame through the section (transposed direct form II), its state flushed near zero.
    #[inline(always)]
    fn tick(&self, s: &mut [f64; 2], x: f64) -> f64 {
        let y = self.b0 * x + s[0];
        s[0] = self.b1 * x - self.a1 * y + s[1];
        s[1] = self.b2 * x - self.a2 * y;
        if s[0].abs() < TINY {
            s[0] = 0.0;
        }
        if s[1].abs() < TINY {
            s[1] = 0.0;
        }
        y
    }

    /// Two identical sections in cascade: the Linkwitz-Riley 4th order.
    #[inline(always)]
    fn twice(&self, s: &mut [[f64; 2]; 2], x: f64) -> f64 {
        let y = self.tick(&mut s[0], x);
        self.tick(&mut s[1], y)
    }
}

/// One channel's filter state: two sections each of LP88, HP88, LP2500, HP2500, and the low band's AP2500.
#[derive(Clone, Copy, Default)]
struct Side {
    lp_lo: [[f64; 2]; 2],
    hp_lo: [[f64; 2]; 2],
    lp_hi: [[f64; 2]; 2],
    hp_hi: [[f64; 2]; 2],
    ap_hi: [f64; 2],
}

/// One change of the OTT's one setting, which the engine hands every instance on the same frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Setting {
    On(bool),
    /// DEPTH, 0..1: the model's depth (makeup, upward and downward together).
    Depth(f64),
    /// TIME, 0..1: the plug-in's Time 25..400 % ([`model_time`]), the release only.
    Time(f64),
    /// UP, 0..1: the model's upward strength, 0..100 %.
    Upward(f64),
    /// DOWN, 0..1: the model's downward strength, 0..100 %.
    Downward(f64),
}

/// A glided control: its value now and the target it heads for.
#[derive(Clone, Copy)]
struct Glided {
    value: f64,
    target: f64,
}

impl Glided {
    fn new(v: f64) -> Glided {
        Glided { value: v, target: v }
    }
}

/// The OTT over `C` channels, their detectors linked: [`MonoOtt`] on a plugin slot, [`StereoOtt`] on the
/// built-in instruments. One implementation; the channel count is the only difference.
pub struct Ott<const C: usize> {
    lp_lo: Coefs,
    hp_lo: Coefs,
    lp_hi: Coefs,
    hp_hi: Coefs,
    ap_hi: Coefs,
    sides: [Side; C],
    /// Each band's mean-square follower.
    ms: [f64; 3],
    sample_rate: f64,
    attack: [f64; 3],
    release: [f64; 3],
    time: f64,
    depth: Glided,
    up: Glided,
    down: Glided,
    glide_coef: f64,
    /// The band factors and the (DEPTH, UP, DOWN) they were computed at.
    factors: [Factors; 3],
    factors_at: [f64; 3],
    on: bool,
    /// The on/off fade's position, frames: 0 is the literal dry signal, `fade` the processed one alone.
    /// Counted, not accumulated, so the fade's last frame lands exactly on 0 or 1.
    pos: u32,
    fade: u32,
    /// The last frame's bands (low, mid, high; per channel) and the linear gain each got: what a
    /// measurement reads ([`Ott::bands`], [`Ott::gains`]).
    bands: [[f64; C]; 3],
    gains: [f64; 3],
}

pub type MonoOtt = Ott<1>;
pub type StereoOtt = Ott<2>;

/// A one-pole's coefficient for time constant `tau` seconds: 1 − e^(−1/(τ·sr)).
fn one_pole(tau: f64, sr: f64) -> f64 {
    -(-1.0 / (tau * sr)).exp_m1()
}

impl<const C: usize> Ott<C> {
    /// Off, every control at its default, every coefficient computed for `sample_rate` here.
    pub fn new(sample_rate: u32) -> Ott<C> {
        Ott::build(sample_rate, false)
    }

    /// On and settled at every control's default (for [`crate::units::OttUnit`]).
    pub(crate) fn new_on(sample_rate: u32) -> Ott<C> {
        Ott::build(sample_rate, true)
    }

    fn build(sample_rate: u32, on: bool) -> Ott<C> {
        let sr = sample_rate as f64;
        let fade = ((FADE_SECONDS * sr).round() as u32).max(1);
        let mut ott = Ott {
            lp_lo: Coefs::new(Kind::Lowpass, LOW_SPLIT, sr),
            hp_lo: Coefs::new(Kind::Highpass, LOW_SPLIT, sr),
            lp_hi: Coefs::new(Kind::Lowpass, HIGH_SPLIT, sr),
            hp_hi: Coefs::new(Kind::Highpass, HIGH_SPLIT, sr),
            ap_hi: Coefs::new(Kind::Allpass, HIGH_SPLIT, sr),
            sides: [Side::default(); C],
            ms: [0.0; 3],
            sample_rate: sr,
            attack: TA.map(|t| one_pole(t, sr)),
            release: [0.0; 3],
            time: DEFAULT_TIME,
            depth: Glided::new(DEFAULT_DEPTH),
            up: Glided::new(DEFAULT_UPWARD),
            down: Glided::new(DEFAULT_DOWNWARD),
            glide_coef: (-1.0 / (GLIDE_TAU * sr)).exp(),
            factors: [Factors::default(); 3],
            factors_at: [f64::NAN; 3],
            on,
            pos: if on { fade } else { 0 },
            fade,
            bands: [[0.0; C]; 3],
            gains: [1.0; 3],
        };
        ott.retime();
        ott
    }

    /// Set the starting on/off state settled, before any frame has rendered (an install that arrives
    /// bypassed).
    pub(crate) fn snap_on(&mut self, on: bool) {
        self.on = on;
        self.pos = if on { self.fade } else { 0 };
    }

    /// The release coefficients at the TIME set.
    fn retime(&mut self) {
        for (b, r) in self.release.iter_mut().enumerate() {
            *r = one_pole(release_tau(b, self.time), self.sample_rate);
        }
    }

    /// Apply `setting` from the next frame processed. On or off crossfades from there, a switch mid-fade
    /// turning from where it is. A control is clamped to 0..1, and one that is no number is ignored.
    /// DEPTH, UP and DOWN glide to their value; off and settled, where nothing hears the glide, they take
    /// it at once, so an OTT replayed into a new engine (its controls before its switch) comes on at
    /// them. TIME recomputes the release coefficients at once.
    pub fn set(&mut self, setting: Setting) {
        let settled_off = !self.on && self.pos == 0;
        let glided = |g: &mut Glided, v: f64| {
            if v.is_finite() {
                g.target = v.clamp(0.0, 1.0);
                if settled_off {
                    g.value = g.target;
                }
            }
        };
        match setting {
            Setting::On(on) => self.on = on,
            Setting::Depth(v) => glided(&mut self.depth, v),
            Setting::Upward(v) => glided(&mut self.up, v),
            Setting::Downward(v) => glided(&mut self.down, v),
            Setting::Time(v) => {
                if v.is_finite() {
                    self.time = v.clamp(0.0, 1.0);
                    self.retime();
                }
            }
        }
    }

    pub fn on(&self) -> bool {
        self.on
    }

    /// DEPTH, TIME, UP and DOWN as set (a glide's target).
    pub fn controls(&self) -> [f64; 4] {
        [self.depth.target, self.time, self.up.target, self.down.target]
    }

    /// The processed signal's share of the output, 0..1: 0 off and settled, 1 on and settled.
    pub fn weight(&self) -> f64 {
        self.pos as f64 / self.fade as f64
    }

    /// The last frame's bands, low, mid and high, each per channel, before their gains.
    pub fn bands(&self) -> [[f64; C]; 3] {
        self.bands
    }

    /// The last frame's linear gain per band.
    pub fn gains(&self) -> [f64; 3] {
        self.gains
    }

    /// The last frame's level per band, linear amplitude: the square root of its mean-square follower.
    pub fn env(&self) -> [f64; 3] {
        self.ms.map(f64::sqrt)
    }

    /// One frame of every channel. Off and settled, it comes back as it went in, bit for bit.
    #[inline]
    pub fn frame(&mut self, x: [f32; C]) -> [f32; C] {
        let dry = x.map(|v| v as f64);
        let mut band = [[0.0f64; C]; 3];
        for (c, &x) in dry.iter().enumerate() {
            let s = &mut self.sides[c];
            let low = self.lp_lo.twice(&mut s.lp_lo, x);
            let rest = self.hp_lo.twice(&mut s.hp_lo, x);
            band[0][c] = self.ap_hi.tick(&mut s.ap_hi, low);
            band[1][c] = self.lp_hi.twice(&mut s.lp_hi, rest);
            band[2][c] = self.hp_hi.twice(&mut s.hp_hi, rest);
        }
        for g in [&mut self.depth, &mut self.up, &mut self.down] {
            g.value = crate::glide(g.value, g.target, self.glide_coef);
        }
        let at = [self.depth.value, self.up.value, self.down.value];
        if at != self.factors_at {
            self.factors = std::array::from_fn(|b| Factors::new(b, at[0], at[1], at[2]));
            self.factors_at = at;
        }
        let mut wet = [0.0f64; C];
        for (b, band) in band.iter().enumerate() {
            let x2 = band.iter().map(|v| v * v).sum::<f64>() / C as f64;
            let e = self.ms[b];
            let coef = if x2 > e { self.attack[b] } else { self.release[b] };
            let mut ms = e + coef * (x2 - e);
            if ms < TINY {
                ms = 0.0;
            }
            self.ms[b] = ms;
            let level = 10.0 * ms.max(ENV_FLOOR).log10();
            // dB to linear: exp(dB · ln 10 / 20). DEPTH 0 gives exp(0), exactly 1.
            let g = (self.factors[b].gain_db(b, level) * (LN_10 / 20.0)).exp();
            self.gains[b] = g;
            for (w, &v) in wet.iter_mut().zip(band) {
                *w += v * g;
            }
        }
        self.bands = band;
        self.pos = if self.on { (self.pos + 1).min(self.fade) } else { self.pos.saturating_sub(1) };
        if self.pos == 0 {
            // Off and settled: the signal as it came, bit for bit.
            return x;
        }
        let wet = wet.map(ceiling);
        if self.pos == self.fade {
            wet.map(|v| v as f32)
        } else {
            let w = self.weight();
            std::array::from_fn(|c| (dry[c] + w * (wet[c] - dry[c])) as f32)
        }
    }
}

impl Ott<1> {
    /// A mono signal in place, frame by frame.
    pub fn process(&mut self, x: &mut [f32]) {
        for v in x.iter_mut() {
            [*v] = self.frame([*v]);
        }
    }
}

impl Ott<2> {
    /// A stereo signal in place, frame by frame.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            [*l, *r] = self.frame([*l, *r]);
        }
    }
}
