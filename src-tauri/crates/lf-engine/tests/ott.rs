//! The input OTT (`dsp::ott`; `Command::SetInputSend` with `InputSend::Ott`, the `Ott*`
//! `InputSendParam`s): a model of Xfer OTT 1.3.1 (the Faust libraries' `co.xfer_ott`). These pin the
//! properties a player would hear break; the render against an independent port of the model is
//! `examples/ott_compare.rs`.
//!
//! The processor: with every band at unity the three bands null against an AP88 · AP2500 cascade
//! (magnitude and phase) and are flat 20 Hz–20 kHz, at 44.1 and 48 kHz; the static law is the model's
//! closed form at a few points per band and never inverts (a louder band never leaves quieter); the
//! ceiling's shape (a hard clip fails it); a switch inside a fade turns from the weight reached; finite
//! output under the ceiling for silence, a full-scale square and near-denormal input, and exact silence
//! once a decay has settled; DEPTH 0 is unity on every band; UP 0 lifts no band over its makeup and
//! DOWN 0 cuts none under it; TIME sets every band's release to the model's (its 25, about 71, 100 and
//! 400 %), measured on the follower; a left-only onset rises on the stereo mean square (3 dB under the
//! same on both sides) at the fitted attack, frame for frame against a reference follower; every glided
//! control set while off and settled is in force from the first frame on; a control that is no number
//! is dropped and one out of range clamps.
//!
//! In the engine: what is heard is what is recorded (the take is the monitor, OTT and all, shifted by
//! the alignment); each slot's instance is a standalone OTT on the slot's output with every control on
//! its frame, after the slot's gain; a stamped toggle inside a block switches it on its setter's frame
//! at any block size; off (the default, settings moved while off, or switched off and settled) leaves
//! the monitor and the take bit for bit; a control lands on its own frame on the monitor and the bus;
//! the OTT on, every control moved and a fade reversed off the quanta render bit-identical at block
//! sizes 1, 64, 127 and 480; the built-in instruments' instance is on what the bus hears and the take
//! records; the loops and the click never pass it; a plugin instrument's hard square onset leaves the
//! device and the Share under −0.3 dBFS and a square on the live input leaves the (unlimited) monitor
//! under the ceiling; a riff played over its loop and overdubs leaves the device and the Share under
//! the safety knee's top (−0.1 dBFS), the OTT off and on; an impulse and a pluck arrive on the same
//! frame with the OTT on as off, on the monitor and in the take (the crossover network's group delay is
//! printed beside it).
//!
//! `measurements` (ignored) prints the numbers the design was accepted on: run it with
//! `cargo test -p lf-engine --release --test ott -- --ignored --nocapture measurements`.

mod common;
// Its riffs serve the listening sheet; this file plays a few of them.
#[allow(dead_code)]
#[path = "listen/pluck.rs"]
mod pluck;

use std::f64::consts::{FRAC_1_SQRT_2, LN_10, PI};
use std::rc::Rc;

use common::{Delay, Opts, Rig};
use lf_engine::dsp::ceiling::SAFETY_KNEE;
use lf_engine::dsp::compressor::Compressor;
use lf_engine::dsp::ott::{ceiling, gain_db, model_time, release_tau, MonoOtt, Setting, StereoOtt, CEILING, CEILING_KNEE, DEFAULT_DEPTH, FADE_SECONDS, HIGH_SPLIT, LOW_SPLIT};
use lf_engine::grid::Frame;
use lf_engine::{Action, Command, InputSend, InputSendParam, Instrument, NoteTarget, SlotEvent, Toggle, UnitCx, UnitInfo, UnitKind, UnitProcessor};
use rustfft::num_complex::Complex;
use rustfft::FftPlanner;

// ── Signals and helpers ─────────────────────────────────────────────────────────────────────────────

/// A cookbook 2nd-order section in f64 (transposed direct form II): the reference cascade, the pink
/// noise's band limits and the group delay's coefficients.
#[derive(Clone, Copy)]
struct Section {
    b: [f64; 3],
    a: [f64; 2],
    s: [f64; 2],
}

#[derive(Clone, Copy)]
enum Kind {
    Lowpass,
    Highpass,
    Allpass,
}

impl Section {
    fn new(kind: Kind, f0: f64, sr: f64) -> Section {
        let w0 = 2.0 * PI * f0 / sr;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let b = match kind {
            Kind::Lowpass => [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0],
            Kind::Highpass => [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0],
            Kind::Allpass => [1.0 - alpha, -2.0 * cos, 1.0 + alpha],
        };
        Section { b: b.map(|x| x / a0), a: [-2.0 * cos / a0, (1.0 - alpha) / a0], s: [0.0; 2] }
    }

    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.s[0];
        self.s[0] = self.b[1] * x - self.a[0] * y + self.s[1];
        self.s[1] = self.b[2] * x - self.a[1] * y;
        y
    }

    /// The section's group delay at `freq`, frames: −dφ/dω = Re(B'/B) − Re(A'/A) on the unit circle,
    /// where X' = Σ k · x_k · z^−k.
    fn group_delay(&self, freq: f64, sr: f64) -> f64 {
        let w = 2.0 * PI * freq / sr;
        let z = |k: f64| Complex::from_polar(1.0, -w * k);
        let b = z(0.0) * self.b[0] + z(1.0) * self.b[1] + z(2.0) * self.b[2];
        let bd = z(1.0) * self.b[1] + z(2.0) * (2.0 * self.b[2]);
        let a = z(0.0) + z(1.0) * self.a[0] + z(2.0) * self.a[1];
        let ad = z(1.0) * self.a[0] + z(2.0) * (2.0 * self.a[1]);
        (bd / b).re - (ad / a).re
    }
}

/// xorshift64*, seeded: uniform in [-1, 1).
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let x = self.0.wrapping_mul(0x2545_f491_4f6c_dd1d);
        (x >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }
}

/// Fixed-seed pink noise: xorshift64* white through Paul Kellett's refined pink filter, then band-limited
/// by 2nd-order Butterworth sections at 20 Hz (high-pass) and 20 kHz (low-pass, where the rate allows),
/// scaled to `rms_db` dBFS RMS over the whole buffer.
fn pink(seed: u64, frames: usize, sr: u32, rms_db: f64) -> Vec<f32> {
    let mut noise = Noise(seed);
    let mut b = [0.0f64; 7];
    let mut hp = Section::new(Kind::Highpass, 20.0, sr as f64);
    let mut lp = Section::new(Kind::Lowpass, 20000.0f64.min(0.45 * sr as f64), sr as f64);
    let mut out: Vec<f64> = (0..frames)
        .map(|_| {
            let w = noise.next();
            b[0] = 0.99886 * b[0] + w * 0.0555179;
            b[1] = 0.99332 * b[1] + w * 0.0750759;
            b[2] = 0.96900 * b[2] + w * 0.1538520;
            b[3] = 0.86650 * b[3] + w * 0.3104856;
            b[4] = 0.55000 * b[4] + w * 0.5329522;
            b[5] = -0.7616 * b[5] - w * 0.0168980;
            let p = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
            b[6] = w * 0.115926;
            lp.tick(hp.tick(p))
        })
        .collect();
    let rms = (out.iter().map(|x| x * x).sum::<f64>() / frames as f64).sqrt();
    let k = 10f64.powf(rms_db / 20.0) / rms;
    out.iter_mut().for_each(|x| *x *= k);
    out.into_iter().map(|x| x as f32).collect()
}

fn sine(freq: f64, db: f64, frames: usize, sr: u32) -> Vec<f32> {
    let a = 10f64.powf(db / 20.0);
    (0..frames).map(|k| (a * (2.0 * PI * freq * k as f64 / sr as f64).sin()) as f32).collect()
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-300).log10()
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len() as f64).sqrt()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// A stereo OTT at `sr` with DEPTH `depth`, on or off, settled (its glide and on/off fade done) over a
/// second of silence.
fn settled(sr: u32, depth: f64, on: bool) -> StereoOtt {
    let mut ott = StereoOtt::new(sr);
    ott.set(Setting::Depth(depth));
    ott.set(Setting::On(on));
    let (mut l, mut r) = (vec![0.0f32; sr as usize], vec![0.0f32; sr as usize]);
    ott.process(&mut l, &mut r);
    ott
}

/// `left`/`right` through `ott` in place, 128 frames a call.
fn run(ott: &mut StereoOtt, left: &mut [f32], right: &mut [f32]) {
    for (l, r) in left.chunks_mut(128).zip(right.chunks_mut(128)) {
        ott.process(l, r);
    }
}

/// The first frame where two renders differ, by bits.
fn first_difference(a: &[f32], b: &[f32]) -> Option<usize> {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).position(|(x, y)| x.to_bits() != y.to_bits())
}

/// The first frame where two renders differ in value (a −0.0 and a 0.0 are the same sample): the
/// record tap sums the slots' paths onto a 0.0, which the monitor does not.
fn first_value_difference(a: &[f32], b: &[f32]) -> Option<usize> {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).position(|(x, y)| x != y)
}

/// Band `band`'s makeup at DEPTH `depth`, linear: its gain with UP and DOWN at 0, at any level, turned
/// linear as `dsp::ott` turns it.
fn makeup(band: usize, depth: f64) -> f64 {
    (gain_db(band, -60.0, depth, 0.0, 0.0) * (LN_10 / 20.0)).exp()
}

// ── The split, the curve, the ceiling ──────────────────────────────────────────────────────────────

/// Unity bands against the reference AP88 → AP2500 cascade, on white noise with an impulse in it: the
/// largest residual, dB against the input's peak.
fn null_depth(sr: u32) -> f64 {
    let n = 2 * sr as usize;
    let mut noise = Noise(7);
    let mut x: Vec<f32> = (0..n).map(|_| (0.25 * noise.next()) as f32).collect();
    x[n / 3] = 0.9;
    let mut ott = settled(sr, 0.0, true);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut ott, &mut l, &mut r);
    // `max` folds a NaN away: an output that is no number must fail here, not pass as a deep null.
    assert!(l.iter().chain(&r).all(|v| v.is_finite()), "sr={sr}: a sample that is no number");
    let (mut ap_lo, mut ap_hi) = (Section::new(Kind::Allpass, LOW_SPLIT, sr as f64), Section::new(Kind::Allpass, HIGH_SPLIT, sr as f64));
    let mut worst = 0.0f64;
    for (k, &v) in x.iter().enumerate() {
        let want = ap_hi.tick(ap_lo.tick(v as f64)) as f32;
        worst = worst.max((l[k] - want).abs() as f64).max((r[k] - want).abs() as f64);
    }
    db(worst / peak(&x) as f64)
}

/// Unity bands' magnitude response from their impulse response, 20 Hz to 20 kHz (or 0.45 · the rate):
/// the largest deviation from 0 dB.
fn flatness(sr: u32) -> f64 {
    let n = 1 << 17;
    let mut ott = settled(sr, 0.0, true);
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    l[0] = 0.5;
    r[0] = 0.5;
    run(&mut ott, &mut l, &mut r);
    assert!(l.iter().all(|v| v.is_finite()), "sr={sr}: a sample that is no number");
    let mut spectrum: Vec<Complex<f64>> = l.iter().map(|&v| Complex::new(v as f64 / 0.5, 0.0)).collect();
    FftPlanner::new().plan_fft_forward(n).process(&mut spectrum);
    let bin = |f: f64| (f * n as f64 / sr as f64).round() as usize;
    (bin(20.0)..=bin(20000.0f64.min(0.45 * sr as f64))).map(|k| db(spectrum[k].norm()).abs()).fold(0.0, f64::max)
}

#[test]
fn the_unity_bands_null_against_the_allpass_cascade_and_are_flat() {
    for sr in [44100, 48000] {
        let depth = null_depth(sr);
        assert!(depth < -130.0, "sr={sr}: the bands sum to AP88 · AP2500 of the input only to {depth:.1} dB");
        let flat = flatness(sr);
        assert!(flat < 0.05, "sr={sr}: the unity bands deviate {flat:.4} dB from flat");
    }
}

#[test]
fn the_ceiling_is_the_identity_below_its_knee_smooth_through_it_and_never_reaches_its_top() {
    for x in [0.0, 1e-9, 0.25, CEILING_KNEE] {
        assert_eq!(ceiling(x), x);
        assert_eq!(ceiling(-x), -x);
    }
    // Slope 1 into the knee from above, then monotonic, odd and under the ceiling, out to +40 dBFS.
    let h = 1e-7;
    assert!(((ceiling(CEILING_KNEE + h) - CEILING_KNEE) / h - 1.0).abs() < 1e-6);
    // The bend itself, which a hard clip at the ceiling would not match: one room past the knee it is
    // at tanh(1) of the room, and half a room past it its slope is 1/cosh²(0.5).
    let room = CEILING - CEILING_KNEE;
    assert!((ceiling(CEILING_KNEE + room) - (CEILING_KNEE + room * 1f64.tanh())).abs() < 1e-12);
    let mid = CEILING_KNEE + room / 2.0;
    let slope = (ceiling(mid + h) - ceiling(mid - h)) / (2.0 * h);
    assert!((slope - 1.0 / 0.5f64.cosh().powi(2)).abs() < 1e-6, "slope {slope} half a room past the knee");
    let mut last = CEILING_KNEE;
    for k in 1..=100_000 {
        let x = CEILING_KNEE + k as f64 * 1e-3;
        let y = ceiling(x);
        assert!(y >= last, "folds back at {x}");
        assert!(y <= CEILING && ceiling(-x) == -y, "at {x}: {y}");
        last = y;
    }
}

#[test]
fn the_static_law_is_the_models_closed_form() {
    // Band, (DEPTH, UP, DOWN), and the gain, dB, at levels −200, −80, −46, −40, −20 and 0 dB: computed
    // from `co.xfer_ott`'s formulas and constants (compressors.lib) outside this crate. At −200 the
    // upward cap and the makeup; at −80 the upward slope; around −46 to −40 the knees; at −20 and 0 the
    // near-infinite ratio, and at 0 on the high band the floor.
    let levels = [-200.0, -80.0, -46.0, -40.0, -20.0, 0.0];
    let points = [
        (0, (1.0, 1.0, 1.0), [49.935940348, 39.449391942, 14.057653425, 13.978251168, -4.905159652, -24.905159652]),
        (0, (0.5, 1.0, 1.0), [45.199651479, 22.005877276, 9.310008021, 9.270825524, 0.001879719, -9.815145281]),
        (0, (1.0, 0.5, 0.3), [49.935940348, 26.742166145, 14.046296964, 14.018526563, 8.551023794, 2.760223794]),
        (1, (1.0, 1.0, 1.0), [45.33703, 34.311458115, 9.133809657, 9.051999942, -5.76837, -25.76837]),
        (1, (0.5, 1.0, 1.0), [42.036761697, 18.381475755, 5.792651526, 5.75174702, -1.485928847, -11.253128847]),
        (1, (1.0, 0.5, 0.3), [45.33703, 21.681744057, 9.092919829, 9.052021329, 4.760931384, -1.029868616]),
        (2, (1.0, 1.0, 1.0), [49.93614064, 38.399356606, 14.064050796, 12.359431019, -7.62375936, -25.95]),
        (2, (0.5, 1.0, 1.0), [45.19991284, 21.495520823, 9.327868184, 8.480595447, -1.451949415, -11.392849415]),
        (2, (1.0, 0.5, 0.3), [49.93614064, 26.231748623, 14.064114627, 13.570559016, 7.784626074, 1.993826074]),
    ];
    for (band, (depth, up, down), want) in points {
        for (level, want) in levels.into_iter().zip(want) {
            let got = gain_db(band, level, depth, up, down);
            assert!((got - want).abs() < 1e-6, "band {band}, DEPTH {depth}, UP {up}, DOWN {down}, at {level} dB: {got} dB, want {want}");
        }
    }
    // Never an inversion: at every setting a louder band leaves at least as loud (the near-infinite
    // ratio holds it level, never lower).
    for band in 0..3 {
        for (depth, up, down) in [(1.0, 1.0, 1.0), (0.5, 1.0, 1.0), (1.0, 0.0, 1.0), (1.0, 1.0, 0.0), (0.2, 0.7, 0.4)] {
            let mut last = f64::NEG_INFINITY;
            for k in 0..=21000 {
                let level = -200.0 + k as f64 * 0.01;
                let out = level + gain_db(band, level, depth, up, down);
                assert!(out >= last - 1e-9, "band {band} at DEPTH {depth}, UP {up}, DOWN {down}: the law folds back at {level:.2} dB");
                last = out;
            }
        }
    }
}

// ── The processor ──────────────────────────────────────────────────────────────────────────────────

#[test]
fn a_switch_inside_a_fade_turns_from_the_weight_reached() {
    let mut ott = settled(48000, DEFAULT_DEPTH, false);
    let step = 1.0 / (FADE_SECONDS * 48000.0);
    let (mut l, mut r) = (vec![0.1f32; 200], vec![0.1f32; 200]);
    ott.set(Setting::On(true));
    ott.process(&mut l[..160], &mut r[..160]);
    assert!((ott.weight() - 160.0 * step).abs() < 1e-12);
    ott.set(Setting::On(false));
    ott.process(&mut l[160..], &mut r[160..]);
    assert!((ott.weight() - 120.0 * step).abs() < 1e-12, "weight {}", ott.weight());
}

#[test]
fn silence_a_full_scale_square_and_near_denormal_input_stay_finite() {
    let sr = 48000;
    let mut ott = settled(sr, 1.0, true);
    let square: Vec<f32> = (0..2 * sr as usize).map(|k| if (k / 240) % 2 == 0 { 1.0 } else { -1.0 }).collect();
    let tiny: Vec<f32> = (0..sr as usize).map(|k| if k % 2 == 0 { 1e-38 } else { -1e-40 }).collect();
    let silence = vec![0.0f32; 20 * sr as usize];
    for (name, x) in [("silence", &silence[..sr as usize]), ("a full-scale square", &square[..]), ("near-denormal input", &tiny[..]), ("a decay into silence", &silence[..])] {
        let (mut l, mut r) = (x.to_vec(), x.to_vec());
        run(&mut ott, &mut l, &mut r);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()), "{name}: a sample that is no number");
        // The crossovers' phase turns a square's edges into spikes (the cascade alone peaks at +5.2
        // dBFS), and an onset out of silence meets the quiet's upward gain before the attack takes it
        // back: the ceiling holds both under −1.5 dBFS.
        assert!(peak(&l).max(peak(&r)) as f64 <= CEILING, "{name}: peak {}", peak(&l));
    }
    // Twenty seconds after the input stopped every state has been flushed: exact silence.
    let (mut l, mut r) = (vec![0.0f32; 128], vec![0.0f32; 128]);
    ott.process(&mut l, &mut r);
    assert!(l.iter().chain(&r).all(|&v| v == 0.0));
}

/// White hiss at −66 dBFS RMS, the same on both sides, `n` frames at 48 kHz.
fn hiss(n: usize) -> Vec<f32> {
    let mut noise = Noise(5);
    let a = 10f64.powf(-66.0 / 20.0) * 3f64.sqrt();
    (0..n).map(|_| (a * noise.next()) as f32).collect()
}

/// What the OTT at `depth` adds to −66 dBFS RMS hiss, dB of RMS over seconds 2–4 (makeup included).
fn hiss_lift(depth: f64) -> f64 {
    let x = hiss(4 * 48000);
    let mut ott = settled(48000, depth, true);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut ott, &mut l, &mut r);
    db(rms(&l[2 * 48000..])) - db(rms(&x[2 * 48000..]))
}

/// Plucks at −40 dBFS peak for 2 s, then one at −3 dBFS peak (E2), 48 kHz: the signal and the loud
/// note's first frame.
fn quiet_to_loud() -> (Vec<f32>, usize) {
    let sr = 48000;
    let quiet = pluck::once(&[pluck::n(0.0, 52, 0.9), pluck::n(1.0, 55, 0.9), pluck::n(2.0, 57, 0.9), pluck::n(3.0, 59, 0.9)], 24000.0, sr, 2 * sr as usize, 0.01);
    let loud = pluck::once(&[pluck::accent(0.0, 40, 2.0)], 24000.0, sr, sr as usize, 0.708);
    (quiet.iter().chain(loud.iter()).copied().collect(), quiet.len())
}

/// The input's and the output's peak over the first 50 ms from `onset`.
fn onset_peaks(x: &[f32], out: &[f32], onset: usize) -> (f64, f64) {
    let w = onset..onset + 48000 / 20;
    (peak(&x[w.clone()]) as f64, peak(&out[w]) as f64)
}

/// `x` (mono, both sides) through a fresh, settled OTT with `settings` applied before it switches on;
/// every frame's band gains.
fn band_gains(x: &[f32], settings: &[Setting]) -> Vec<[f64; 3]> {
    let mut ott = StereoOtt::new(48000);
    for &s in settings {
        ott.set(s);
    }
    ott.set(Setting::On(true));
    x.iter()
        .map(|&v| {
            ott.frame([v, v]);
            ott.gains()
        })
        .collect()
}

#[test]
fn depth_zero_is_unity_on_every_band() {
    let x: Vec<f32> = pluck::periodic(&pluck::RIFF_B, 12000.0, 48000, 8.0, 0.9).iter().copied().collect();
    for (k, g) in band_gains(&x, &[Setting::Depth(0.0)]).iter().enumerate() {
        assert_eq!(*g, [1.0; 3], "frame {k}");
    }
}

#[test]
fn up_zero_lifts_no_band_over_its_makeup() {
    // A 1 kHz sine at −70 dBFS: its mid band sits about 26 dB under the upward knee (about +20 dB of
    // lift), its other bands near nothing. With UP at 0 no band gets more than its makeup; at UP 1 the
    // mid band rides well over it.
    let x = sine(1000.0, -70.0, 2 * 48000, 48000);
    let settled_from = 48000;
    let flat = band_gains(&x, &[Setting::Depth(1.0), Setting::Upward(0.0)]);
    for (k, g) in flat.iter().enumerate().skip(settled_from) {
        for b in 0..3 {
            assert!(g[b] <= makeup(b, 1.0), "frame {k}: band {b} lifted over its makeup with UP at 0: {g:?}");
        }
    }
    let lifted = band_gains(&x, &[Setting::Depth(1.0)]);
    let mid = lifted[settled_from..].iter().map(|g| g[1]).fold(f64::INFINITY, f64::min);
    assert!(db(mid / makeup(1, 1.0)) > 12.0, "at UP 1 the quiet mid band is lifted only {:+.1} dB", db(mid / makeup(1, 1.0)));
}

#[test]
fn down_zero_cuts_no_band_under_its_makeup() {
    // A 1 kHz sine at −6 dBFS: its mid band sits far above the downward knee. With DOWN at 0 no band gets
    // less than its makeup, and the mid band exactly it (the upward hinge is 0 that far above); at DOWN 1
    // it is cut.
    let x = sine(1000.0, -6.0, 2 * 48000, 48000);
    let settled_from = 48000;
    let flat = band_gains(&x, &[Setting::Depth(1.0), Setting::Downward(0.0)]);
    for (k, g) in flat.iter().enumerate().skip(settled_from) {
        for b in 0..3 {
            assert!(g[b] >= makeup(b, 1.0), "frame {k}: band {b} cut under its makeup with DOWN at 0: {g:?}");
        }
        assert_eq!(g[1], makeup(1, 1.0), "frame {k}: the loud mid band");
    }
    let cut = band_gains(&x, &[Setting::Depth(1.0)]);
    let mid = cut[settled_from..].iter().map(|g| g[1]).fold(0.0, f64::max);
    assert!(db(mid / makeup(1, 1.0)) < -10.0, "at DOWN 1 the loud mid band is cut only {:+.1} dB", db(mid / makeup(1, 1.0)));
}

/// A sine at `freq` (in band `band`: 0 low, 1 mid, 2 high) at −6 dBFS for a second, then silence,
/// through the OTT at DEPTH 1 and TIME `time`: the band follower's release time constant, seconds, from
/// how long its level takes to fall from 10 to 40 dB under where it stood at the step (30 dB of a pure
/// exponential decay, past the crossovers' own ringing).
fn measured_release(freq: f64, band: usize, time: f64) -> f64 {
    let sr = 48000;
    let step = sr as usize;
    let mut x = sine(freq, -6.0, step, sr);
    x.resize(3 * step, 0.0);
    let mut ott = StereoOtt::new(sr);
    for s in [Setting::Depth(1.0), Setting::Time(time), Setting::On(true)] {
        ott.set(s);
    }
    let level: Vec<f64> = x.iter().map(|&v| {
        ott.frame([v, v]);
        db(ott.env()[band])
    }).collect();
    let top = level[step - 1];
    let cross = |under: f64| (step..x.len()).find(|&k| level[k] <= top - under).expect("the level never fell");
    let frames = (cross(40.0) - cross(10.0)) as f64;
    // 30 dB of a mean square decaying as e^(−t/τ): t = τ · 3 · ln 10.
    frames / sr as f64 / (3.0 * std::f64::consts::LN_10)
}

#[test]
fn time_sets_every_bands_release_to_the_models() {
    // TIME is the plug-in's Time 25 %..400 %, 100 % at 0.5.
    assert_eq!([model_time(0.0), model_time(0.5), model_time(1.0)], [0.25, 1.0, 4.0]);
    // The model's release at 100 % per band, its law below it (25 %: a quarter of the way from 0 to 50 %
    // on `tr`'s first segment, then halfway; TIME 0.375, Time 50·√2 ≈ 70.7 %: that far along its second
    // segment, from 50 to 100 %) and Time times it above.
    let second = |at50: f64, at100: f64| at50 + (at100 - at50) * (50.0 * std::f64::consts::SQRT_2 - 50.0) / 50.0;
    let pinned = [
        [0.01242715, second(0.0148167, 0.030877), 0.030877, 4.0 * 0.030877],
        [0.01462015, second(0.0174314, 0.030877), 0.030877, 4.0 * 0.030877],
        [0.00702632, second(0.00702632, 0.0103717), 0.0103717, 4.0 * 0.0103717],
    ];
    for (name, freq, band) in [("low, 50 Hz", 50.0, 0), ("mid, 1 kHz", 1000.0, 1), ("high, 6 kHz", 6000.0, 2)] {
        for (i, time) in [0.0, 0.375, 0.5, 1.0].into_iter().enumerate() {
            let want = pinned[band][i];
            assert!((release_tau(band, time) - want).abs() < 1e-12, "{name} TIME {time}: τ {}", release_tau(band, time));
            let got = measured_release(freq, band, time);
            println!("{name}: TIME {time}: release τ {:.2} ms measured, {:.2} ms the model's", got * 1e3, want * 1e3);
            assert!((got / want - 1.0).abs() < 0.03, "{name} TIME {time}: τ {:.2} ms measured, want {:.2} ms", got * 1e3, want * 1e3);
        }
    }
}

#[test]
fn a_left_only_onset_rises_on_the_stereo_mean_square_at_the_fitted_attack() {
    // A note in every band (50 Hz, 1 kHz, 6 kHz) on the left alone, out of settled silence, at DEPTH 1.
    // A reference follower, written here from the model (attack `TA` while the band's mean square across
    // both sides is above it, the TIME 0.5 release otherwise), is held against the OTT's frame for frame,
    // and so is each band's gain at that level. A sine's square dips under the follower twice a cycle,
    // so no single time constant can be read off the rise: the reference switches as the model does.
    const TA: [f64; 3] = [0.00621537, 0.006, 0.0096577];
    let sr = 48000;
    let coef = |tau: f64| -(-1.0 / (tau * sr as f64)).exp_m1();
    let n = sr as usize / 5;
    let x: Vec<f32> = (0..n)
        .map(|k| {
            let t = k as f64 / sr as f64;
            (0.2 * ((2.0 * PI * 50.0 * t).sin() + (2.0 * PI * 1000.0 * t).sin() + (2.0 * PI * 6000.0 * t).sin())) as f32
        })
        .collect();
    let (mut left_only, mut both) = (settled(sr, 1.0, true), settled(sr, 1.0, true));
    let mut ms = [0.0f64; 3];
    for (k, &v) in x.iter().enumerate() {
        left_only.frame([v, 0.0]);
        both.frame([v, v]);
        let bands = left_only.bands();
        for b in 0..3 {
            let [l, r] = bands[b];
            assert_eq!(r, 0.0, "frame {k}: the silent right side's band {b}");
            let x2 = (l * l + r * r) / 2.0;
            let c = if x2 > ms[b] { coef(TA[b]) } else { coef(release_tau(b, 0.5)) };
            ms[b] += c * (x2 - ms[b]);
            if ms[b] < 1e-30 {
                ms[b] = 0.0;
            }
            let got = left_only.env()[b].powi(2);
            assert!((got - ms[b]).abs() <= 1e-9 * ms[b], "frame {k}, band {b}: the follower at {got:e}, the reference at {:e}", ms[b]);
            let want = (gain_db(b, 10.0 * ms[b].max(1e-20).log10(), 1.0, 1.0, 1.0) * (LN_10 / 20.0)).exp();
            assert!((left_only.gains()[b] / want - 1.0).abs() < 1e-9, "frame {k}, band {b}: gain {} against {want}", left_only.gains()[b]);
            // The same note on both sides reads twice the mean square: 3 dB more, frame for frame.
            if ms[b] > 1e-12 {
                let lift = 20.0 * (both.env()[b] / left_only.env()[b]).log10();
                assert!((lift - 10.0 * 2f64.log10()).abs() < 1e-6, "frame {k}, band {b}: both sides read {lift:+.4} dB over the left alone");
            }
        }
    }
    // The rise was real: every band's follower ends far above silence.
    for b in 0..3 {
        assert!(ms[b] > 1e-4, "band {b} never rose: {:e}", ms[b]);
    }
}

#[test]
fn every_glided_control_set_while_off_and_settled_is_taken_at_once() {
    // As a new engine's replay sends them: the controls, then the switch. It must come on at them, as an
    // OTT whose glides ran to the end while it was on, then went off and settled.
    let signal = sine(220.0, -12.0, 4_800, 48_000);
    let controls = [Setting::Depth(1.0), Setting::Upward(0.3), Setting::Downward(0.6), Setting::Time(0.9)];
    let mut at_once = MonoOtt::new(48_000);
    for c in controls {
        at_once.set(c);
    }
    at_once.set(Setting::On(true));
    let mut a = signal.clone();
    at_once.process(&mut a);

    let mut glided = MonoOtt::new(48_000);
    glided.set(Setting::On(true));
    for c in controls {
        glided.set(c);
    }
    glided.process(&mut vec![0.0f32; 48_000]);
    glided.set(Setting::On(false));
    glided.process(&mut vec![0.0f32; 48_000]);
    assert_eq!(glided.weight(), 0.0);
    glided.set(Setting::On(true));
    let mut b = signal;
    glided.process(&mut b);
    assert_eq!(first_difference(&a, &b), None, "the controls set while off are in force from the first frame on");
}

#[test]
fn a_control_that_is_no_number_is_dropped_and_one_out_of_range_clamps() {
    let mut ott = MonoOtt::new(48000);
    let set = [Setting::Depth(0.8), Setting::Time(0.7), Setting::Upward(0.6), Setting::Downward(0.4)];
    for s in set {
        ott.set(s);
    }
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for s in [Setting::Depth(bad), Setting::Time(bad), Setting::Upward(bad), Setting::Downward(bad)] {
            ott.set(s);
        }
    }
    assert_eq!(ott.controls(), [0.8, 0.7, 0.6, 0.4], "a value that is no number moved a control");
    for s in [Setting::Depth(3.0), Setting::Time(3.0), Setting::Upward(3.0), Setting::Downward(3.0)] {
        ott.set(s);
    }
    assert_eq!(ott.controls(), [1.0; 4]);
    for s in [Setting::Depth(-1.0), Setting::Time(-1.0), Setting::Upward(-1.0), Setting::Downward(-1.0)] {
        ott.set(s);
    }
    assert_eq!(ott.controls(), [0.0; 4]);
}

// ── The engine ─────────────────────────────────────────────────────────────────────────────────────

/// Commands to send at frames past the run's first frame.
type Script = Vec<(Frame, Command)>;

const PHYS: Frame = 1123; // input + output latency as the driver reports it
const PLUGIN: Frame = 57; // the amp-sim's reported latency
const LIMITER: Frame = 288; // the master limiter's pre-delay at 48 kHz
/// Where a take's REC is pressed, frames past the run's first frame; its count-in is 4 beats of 24 000.
const PRESS: Frame = 24_000;

/// The riff the player plays, looped from frame 0: a pluck phrase at 0.3 peak, one bar at 120 BPM.
fn riff() -> impl Fn(Frame) -> f32 + 'static {
    let p = pluck::periodic(&pluck::RIFF_A, 12000.0, 48000, 8.0, 0.3);
    move |f| p[f as usize % p.len()]
}

fn ott(depth: f64) -> Script {
    vec![(1_000, Command::SetInputSendParam(InputSendParam::OttDepth, depth)), (1_001, Command::SetInputSend(InputSend::Ott, true))]
}

/// The rig as a host runs it with the player's input: `input` from the first frame, every output kept
/// from it, `script` sent at its frames past it; with `plugin`, an amp-sim (57 frames of latency) in the
/// live slot 0, else that slot live and empty. Nothing is rendered yet.
fn rig(block: usize, script: &Script, plugin: bool, input: impl Fn(Frame) -> f32 + 'static) -> (Rig, Frame) {
    let mut rig = Rig::with(Opts { align: PHYS + LIMITER, block, ..Default::default() });
    if plugin {
        rig.install(0, Box::new(Delay::new(PLUGIN)));
    }
    rig.set_input(input);
    let t0 = rig.frame;
    rig.keep_output();
    for (at, command) in script {
        rig.send_at(t0 + at, *command);
    }
    (rig, t0)
}

/// `script` over `frames` of [`rig`].
fn play(block: usize, script: &Script, plugin: bool, frames: Frame) -> Rig {
    let (mut rig, _) = rig(block, script, plugin, riff());
    rig.advance(frames);
    rig
}

struct Take {
    rig: Rig,
    t0: Frame,
    /// The take's first frame (the loop's frame 0), absolute.
    start: Frame,
    pcm: Vec<f32>,
}

/// A FIXED one-bar first take on lane 0 of [`rig`], REC pressed at `PRESS`, rendered to its commit.
fn take(block: usize, script: &Script, plugin: bool, input: impl Fn(Frame) -> f32 + 'static) -> Take {
    let (mut rig, t0) = rig(block, script, plugin, input);
    rig.send_at(t0, Command::SetFixedLength(true));
    rig.send_at(t0, Command::SetFixedBars(1.0));
    rig.send_at(t0 + PRESS, Command::RecDub(0));
    rig.advance_to(t0 + PRESS + 1);
    let start = rig.start_frame();
    let downbeat = t0 + PRESS + 4 * 24_000;
    assert_eq!(start, downbeat + PHYS + if plugin { PLUGIN } else { 0 } + LIMITER, "the OTT adds nothing to the alignment");
    rig.advance_to(rig.end_frame() + 1);
    let pcm = rig.pcm(0);
    assert_eq!(pcm.len(), 96_000, "one bar");
    Take { rig, t0, start, pcm }
}

impl Take {
    /// The monitor over the take's frames.
    fn heard(&self) -> &[f32] {
        let s = (self.start - self.t0) as usize;
        &self.rig.monitor[s..s + self.pcm.len()]
    }
}

#[test]
fn what_is_heard_is_what_is_recorded() {
    // An amp-sim in the live slot, the OTT on: the take is the monitor's signal, OTT and all, from the
    // take's first frame, which is the alignment (input and output latency, the plugin's, the limiter's
    // pre-delay) after the downbeat. Sample for sample, in value: the record tap sums the slots' paths
    // onto a 0.0, which can turn a −0.0 into a 0.0.
    let off = take(128, &Script::new(), true, riff());
    for depth in [DEFAULT_DEPTH, 1.0] {
        let on = take(128, &ott(depth), true, riff());
        assert_eq!(first_value_difference(&on.pcm, on.heard()), None, "DEPTH {depth}: the take is not what was heard");
        assert!(first_difference(&on.pcm, &off.pcm).is_some(), "DEPTH {depth}: the take carries no OTT");
    }
    assert_eq!(first_value_difference(&off.pcm, off.heard()), None, "off: the take is not what was heard");
}

/// The OTT setting `command` changes, if any.
fn setting(command: &Command) -> Option<Setting> {
    Some(match *command {
        Command::SetInputSend(InputSend::Ott, on) => Setting::On(on),
        Command::SetInputSendParam(InputSendParam::OttDepth, v) => Setting::Depth(v),
        Command::SetInputSendParam(InputSendParam::OttTime, v) => Setting::Time(v),
        Command::SetInputSendParam(InputSendParam::OttUpward, v) => Setting::Upward(v),
        Command::SetInputSendParam(InputSendParam::OttDownward, v) => Setting::Downward(v),
        _ => return None,
    })
}

/// `x` through a standalone mono OTT, `script`'s settings applied on their frames.
fn standalone(x: &[f32], script: &Script) -> Vec<f32> {
    let mut ott = MonoOtt::new(48000);
    x.iter()
        .enumerate()
        .map(|(k, &v)| {
            for (_, s) in script.iter().filter(|(at, _)| *at as usize == k) {
                if let Some(s) = setting(s) {
                    ott.set(s);
                }
            }
            ott.frame([v])[0]
        })
        .collect()
}

#[test]
fn a_slots_ott_is_a_standalone_ott_on_its_output_every_control_on_its_frame() {
    // Every control moved to a value of its own (so a control routed to another fails), a fade reversed
    // midway: the monitor is the slot's output with the OTT off, through a standalone OTT.
    let script: Script = vec![
        (1_001, Command::SetInputSend(InputSend::Ott, true)),
        (9_333, Command::SetInputSendParam(InputSendParam::OttDepth, 1.0)),
        (15_013, Command::SetInputSendParam(InputSendParam::OttTime, 0.8)),
        (21_017, Command::SetInputSendParam(InputSendParam::OttUpward, 0.6)),
        (27_011, Command::SetInputSendParam(InputSendParam::OttDownward, 0.3)),
        (40_077, Command::SetInputSend(InputSend::Ott, false)),
        (40_237, Command::SetInputSend(InputSend::Ott, true)),
        (50_005, Command::SetInputSendParam(InputSendParam::OttDepth, 0.2)),
    ];
    let frames = 72_000;
    let off = play(128, &Script::new(), true, frames);
    let on = play(128, &script, true, frames);
    assert_eq!(first_value_difference(&on.monitor, &standalone(&off.monitor, &script)), None);
}

#[test]
fn a_stamped_toggle_inside_a_block_switches_the_slots_ott_on_its_frame() {
    // A press of the OTT's toggle, stamped on a frame inside a block: the rack's render-ahead
    // splits at it (`Command::reaches_slots`), so it switches on the frame its setter would.
    let at: Frame = 1_001;
    let frames = 24_000;
    let off = play(128, &Script::new(), true, frames);
    let setter = play(128, &vec![(at, Command::SetInputSend(InputSend::Ott, true))], true, frames);
    assert_eq!(first_difference(&setter.monitor, &off.monitor), Some(at as usize), "the setter switches on its frame");
    let toggle: Script = vec![(at, Command::Action(Action::Toggle(Toggle::Send(InputSend::Ott))))];
    for block in [64, 256, 480] {
        assert_ne!(at % block as Frame, 0, "block {block}: the toggle's frame is on a block start");
        let pressed = play(block, &toggle, true, frames);
        assert_eq!(first_difference(&pressed.monitor, &setter.monitor), None, "block {block}: the toggle is not its setter on its frame");
    }
}

#[test]
fn a_slots_ott_sits_after_its_gain() {
    // The slot at −12 dB: the monitor is the gained slot output through a standalone OTT, not the OTT's
    // output turned down (the OTT is level-dependent, so the order is heard).
    let gain: Script = vec![(0, Command::SetSlotGain(0, 0.25))];
    let controls: Script = vec![(1_000, Command::SetInputSendParam(InputSendParam::OttDepth, 1.0)), (1_001, Command::SetInputSend(InputSend::Ott, true))];
    let script: Script = gain.iter().chain(&controls).copied().collect();
    let frames = 72_000;
    let off = play(128, &gain, true, frames);
    let on = play(128, &script, true, frames);
    assert_eq!(first_value_difference(&on.monitor, &standalone(&off.monitor, &script)), None, "the OTT is not on the gained output");
    // OTT then gain, from where the gain's glide has settled.
    let ungained = play(128, &Script::new(), true, frames);
    let before: Vec<f32> = standalone(&ungained.monitor, &controls).iter().map(|v| v * 0.25).collect();
    let settled = 24_000;
    let worst = on.monitor[settled..].iter().zip(&before[settled..]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    let top = peak(&on.monitor[settled..]);
    println!("OTT after the gain vs before it: worst difference {worst:.4} against a peak of {top:.4}");
    assert!(worst > 0.05 * top, "OTT-then-gain is indistinguishable here ({worst} against {top}): the test cannot see the order");
}

#[test]
fn off_leaves_the_monitor_and_the_take_untouched() {
    let off = take(128, &Script::new(), true, riff());
    // Settings moved while off: nothing changes.
    let moved = take(
        128,
        &vec![
            (5, Command::SetInputSendParam(InputSendParam::OttDepth, 1.0)),
            (6_007, Command::SetInputSend(InputSend::Ott, false)),
            (7_001, Command::SetInputSendParam(InputSendParam::OttTime, 0.9)),
            (8_003, Command::SetInputSendParam(InputSendParam::OttUpward, 0.1)),
            (9_000, Command::SetInputSendParam(InputSendParam::OttDownward, 0.0)),
            (130_011, Command::SetInputSendParam(InputSendParam::OttDepth, 0.0)),
        ],
        true,
        riff(),
    );
    for (name, a, b) in [("monitor", &moved.rig.monitor, &off.rig.monitor), ("record tap", &moved.rig.record, &off.rig.record), ("take", &moved.pcm, &off.pcm)] {
        assert_eq!(first_difference(a, b), None, "the {name} moved with the OTT off");
    }
    // On, then off before the take: from the fade's last frame on, the monitor is the dry one again, bit
    // for bit, and so is the take.
    let fade = (FADE_SECONDS * 48000.0) as usize;
    let back = take(128, &vec![(1_000, Command::SetInputSend(InputSend::Ott, true)), (20_000, Command::SetInputSend(InputSend::Ott, false))], true, riff());
    assert_eq!(first_difference(&back.rig.monitor, &off.rig.monitor), Some(1_000), "it was on from its frame");
    let dry = 20_000 + fade - 1;
    assert_eq!(first_difference(&back.rig.monitor[dry..], &off.rig.monitor[dry..]), None, "off and settled: the dry monitor");
    assert_eq!(first_difference(&back.pcm, &off.pcm), None, "off and settled: the dry take");
}

/// [`play`] with the Lead selected and a chord held from frame 300 to 40 000, then ringing out, two
/// seconds.
fn with_chord(block: usize, script: &Script) -> Rig {
    let mut s: Script = vec![
        (0, Command::SetMetronome(false)),
        (0, Command::SelectInstrument(NoteTarget::Builtin(Instrument::Lead))),
        (300, Command::NoteOn(64, 0.8)),
        (301, Command::NoteOn(71, 0.8)),
        (40_000, Command::NoteOff(64)),
        (40_000, Command::NoteOff(71)),
    ];
    s.extend(script.iter().copied());
    play(block, &s, false, 96_000)
}

#[test]
fn a_control_lands_on_its_frame() {
    // The OTT on from frame 1 001; each control moved at 30 077 (off the quanta) against the same run
    // without it: bit for bit the same before it, on the monitor (the slot's instance) and the bus (the
    // instruments'). DEPTH glides from its frame, so it is heard on it; TIME, UP and DOWN change what
    // the envelopes or the curve's sides do, so they are heard when those next matter.
    let at = 30_077usize;
    let on = ott(DEFAULT_DEPTH);
    let base = with_chord(128, &on);
    for (name, command) in [
        ("DEPTH", Command::SetInputSendParam(InputSendParam::OttDepth, 1.0)),
        ("TIME", Command::SetInputSendParam(InputSendParam::OttTime, 1.0)),
        ("UP", Command::SetInputSendParam(InputSendParam::OttUpward, 0.0)),
        ("DOWN", Command::SetInputSendParam(InputSendParam::OttDownward, 0.0)),
    ] {
        let mut moved = on.clone();
        moved.push((at as Frame, command));
        let rig = with_chord(128, &moved);
        for (tap, x, y) in [("monitor", &base.monitor, &rig.monitor), ("bus left", &base.bus, &rig.bus), ("bus right", &base.bus_right, &rig.bus_right)] {
            let first = first_difference(x, y);
            if name == "DEPTH" {
                assert_eq!(first, Some(at), "{name}: the {tap}");
            } else {
                assert!(first.is_some_and(|k| (at..at + 48_000).contains(&k)), "{name}: the {tap} first moved at {first:?}, not within a second of {at}");
            }
        }
    }
}

#[test]
fn on_every_control_moved_and_a_reversed_fade_render_the_same_at_any_block_size() {
    // A take through the amp-sim with the Lead playing over it, the OTT's every change off the quanta,
    // and a second past the commit, the live riff over the loop.
    let fade = (FADE_SECONDS * 48000.0) as Frame;
    let script: Script = vec![
        (0, Command::SelectInstrument(NoteTarget::Builtin(Instrument::Lead))),
        (300, Command::NoteOn(64, 0.8)),
        (301, Command::NoteOn(71, 0.8)),
        (1_001, Command::SetInputSend(InputSend::Ott, true)),
        (9_333, Command::SetInputSendParam(InputSendParam::OttDepth, 1.0)),
        (12_345, Command::SetInputSendParam(InputSendParam::OttTime, 0.3)),
        (20_011, Command::SetInputSendParam(InputSendParam::OttUpward, 0.7)),
        (25_013, Command::SetInputSendParam(InputSendParam::OttDownward, 0.6)),
        (30_077, Command::SetInputSend(InputSend::Ott, false)),
        // Mid-fade: it turns back from the weight reached.
        (30_077 + fade / 3, Command::SetInputSend(InputSend::Ott, true)),
        (40_000, Command::NoteOff(64)),
        (50_005, Command::SetInputSendParam(InputSendParam::OttDepth, 0.2)),
        (130_003, Command::NoteOn(67, 0.9)),
        (150_017, Command::SetInputSendParam(InputSendParam::OttTime, 0.95)),
        (180_001, Command::NoteOff(67)),
    ];
    let render = |block: usize| {
        let mut t = take(block, &script, true, riff());
        t.rig.advance(48_000);
        t
    };
    let reference = render(128);
    let plain = take(128, &Script::new(), true, riff());
    let n = plain.rig.monitor.len();
    assert!(first_difference(&reference.rig.monitor[..n], &plain.rig.monitor).is_some_and(|k| k >= 1_001), "the OTT changed the monitor from its frame on");
    for block in [1, 64, 127, 480] {
        let t = render(block);
        let r = &reference.rig;
        for (name, a, b) in [
            ("monitor", &t.rig.monitor, &r.monitor),
            ("record tap", &t.rig.record, &r.record),
            ("bus left", &t.rig.bus, &r.bus),
            ("bus right", &t.rig.bus_right, &r.bus_right),
            ("device left", &t.rig.heard, &r.heard),
            ("device right", &t.rig.heard_right, &r.heard_right),
            ("share left", &t.rig.share, &r.share),
            ("share right", &t.rig.share_right, &r.share_right),
            ("take", &t.pcm, &reference.pcm),
        ] {
            assert_eq!(first_difference(a, b), None, "block {block}: the {name} differs from block 128");
        }
    }
}

/// The Lead's chord on a silent input, the click off, the device's input side 400 frames: the OTT on
/// at DEPTH `depth` from the first kept frame (None: off). 1.5 s.
fn lead(depth: Option<f64>) -> Rig {
    let mut rig = Rig::new();
    rig.input_latency = 400;
    rig.set(Command::SetMetronome(false));
    rig.set(Command::SelectInstrument(NoteTarget::Builtin(Instrument::Lead)));
    let t0 = rig.frame;
    rig.keep_output();
    if let Some(d) = depth {
        rig.send_at(t0, Command::SetInputSendParam(InputSendParam::OttDepth, d));
        rig.send_at(t0, Command::SetInputSend(InputSend::Ott, true));
    }
    rig.send_at(t0 + 300, Command::NoteOn(64, 0.9));
    rig.send_at(t0 + 301, Command::NoteOn(71, 0.9));
    rig.send_at(t0 + 302, Command::NoteOn(40, 1.0));
    rig.send_at(t0 + 40_000, Command::NoteOff(64));
    rig.advance(72_000);
    rig
}

#[test]
fn the_built_in_instruments_ott_is_on_what_is_heard_and_what_is_recorded() {
    // Nothing but the Lead on the bus: the bus is the instruments' sum after their OTT, and the record
    // tap is that sum's mono half, the input side less one quantum (272 frames) late.
    let lag = 400 - 128;
    let off = lead(None);
    for depth in [None, Some(DEFAULT_DEPTH), Some(1.0)] {
        let rig = lead(depth);
        let mono: Vec<f32> = rig.bus.iter().zip(&rig.bus_right).map(|(&l, &r)| 0.5 * (l + r)).collect();
        let n = mono.len() - lag;
        assert_eq!(first_value_difference(&rig.record[lag..], &mono[..n]), None, "DEPTH {depth:?}: the take records what the bus hears");
        if let Some(d) = depth {
            let mut ott = StereoOtt::new(48000);
            ott.set(Setting::Depth(d));
            ott.set(Setting::On(true));
            let (mut l, mut r) = (off.bus.clone(), off.bus_right.clone());
            ott.process(&mut l, &mut r);
            assert_eq!(first_value_difference(&rig.bus, &l), None, "DEPTH {d}: the bus, left, is the OTT on the instruments");
            assert_eq!(first_value_difference(&rig.bus_right, &r), None, "DEPTH {d}: the bus, right");
            assert!(first_difference(&rig.bus, &off.bus).is_some(), "DEPTH {d}: the OTT is on the bus");
        }
    }
}

#[test]
fn the_loops_and_the_click_never_pass_it() {
    // A count-in over an empty looper: the device carries the click alone, the same to the bit.
    let count_in = |on: bool| {
        let mut rig = Rig::new();
        rig.set(Command::SetInputSendParam(InputSendParam::OttDepth, 1.0));
        rig.set(Command::SetInputSend(InputSend::Ott, on));
        rig.keep_output();
        rig.press(Command::RecDub(0));
        rig.advance(rig.seconds(1.5));
        rig
    };
    let (off, on) = (count_in(false), count_in(true));
    assert!(peak(&off.heard) > 0.05, "the count-in clicks");
    assert_eq!(first_difference(&on.heard, &off.heard), None, "the click");
    // A loop playing (recorded with the OTT off) over a silent input, the click on.
    let looping = |on: bool| {
        let mut rig = Rig::new();
        rig.set_input(riff());
        rig.record_first_take(0, 1, 2400);
        rig.set_level(0.0);
        rig.idle();
        rig.advance(rig.seconds(1.0));
        rig.set(Command::SetInputSendParam(InputSendParam::OttDepth, 1.0));
        rig.set(Command::SetInputSend(InputSend::Ott, on));
        rig.keep_output();
        rig.advance(rig.master());
        rig
    };
    let (off, on) = (looping(false), looping(true));
    assert!(peak(&off.heard) > 0.1, "the loop plays");
    assert_eq!(first_difference(&on.heard, &off.heard), None, "the loop");
    assert_eq!(first_difference(&on.heard_right, &off.heard_right), None, "the loop, right");
}

/// A plugin instrument that plays a square at ±`amp`, `half` frames a half period, from device frame
/// `start` (silent before): a hard synth onset through its slot's OTT, with no click and no monitor.
struct Square {
    start: Frame,
    half: Frame,
    amp: f32,
}

impl UnitProcessor for Square {
    fn info(&self) -> UnitInfo {
        UnitInfo { kind: UnitKind::Plugin, source: true, latency: 0 }
    }

    /// A mono source: the same square on both sides.
    fn process(&mut self, cx: &UnitCx, _input: [&[f32]; 2], _events: &[SlotEvent], out: [&mut [f32]; 2]) {
        let (frame, [out, right]) = (cx.frame, out);
        for (k, y) in out.iter_mut().enumerate() {
            let f = frame + k as Frame;
            *y = if f < self.start {
                0.0
            } else if ((f - self.start) / self.half) % 2 == 0 {
                self.amp
            } else {
                -self.amp
            };
        }
        right.copy_from_slice(out);
    }

    fn stop(&mut self) {}

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
        self
    }
}

/// The OTT on at `depth` (None: off), settled.
fn ott_on(rig: &mut Rig, depth: Option<f64>) {
    if let Some(d) = depth {
        rig.set(Command::SetInputSendParam(InputSendParam::OttDepth, d));
        rig.set(Command::SetInputSend(InputSend::Ott, true));
    }
}

/// A square at ±`amp` and `freq` Hz out of a second of silence from a plugin instrument in slot 1,
/// 48 kHz, the OTT at `depth`: the device's and the Share's peaks after their limiters and the bus's
/// before them, linear, over the onset and two seconds after it.
fn square_onset(freq: f64, amp: f32, depth: Option<f64>) -> (f64, f64, f64) {
    let mut rig = Rig::new();
    rig.set(Command::SetMetronome(false));
    ott_on(&mut rig, depth);
    let start = rig.frame + rig.seconds(1.0);
    rig.install(1, Box::new(Square { start, half: (48000.0 / (2.0 * freq)).round() as Frame, amp }));
    rig.advance(rig.seconds(0.5));
    rig.keep_output();
    rig.advance(rig.seconds(2.5));
    let both = |a: &[f32], b: &[f32]| {
        assert!(a.iter().chain(b).all(|v| v.is_finite()), "a sample that is no number");
        peak(a).max(peak(b)) as f64
    };
    (both(&rig.heard, &rig.heard_right), both(&rig.share, &rig.share_right), both(&rig.bus, &rig.bus_right))
}

/// A square at ±`amp` and `freq` Hz on the live input (slot 0, empty) out of a second of silence, the
/// OTT at `depth`: the monitor's peak, which no limiter follows.
fn live_square(freq: f64, amp: f32, depth: Option<f64>) -> f64 {
    let mut rig = Rig::new();
    rig.set(Command::SetMetronome(false));
    ott_on(&mut rig, depth);
    let start = rig.frame + rig.seconds(1.0);
    let half = (48000.0 / (2.0 * freq)).round() as Frame;
    rig.set_input(move |f| if f < start { 0.0 } else if ((f - start) / half) % 2 == 0 { amp } else { -amp });
    rig.keep_output();
    rig.advance(rig.seconds(3.0));
    assert!(rig.monitor.iter().all(|v| v.is_finite()), "a sample that is no number");
    peak(&rig.monitor) as f64
}

/// −0.3 dBFS: what the ceiling guarantees at the device and in the Share mix, after the limiter's
/// +0.57 dB makeup.
const DEVICE_CEILING_DB: f64 = -0.3;

#[test]
fn a_hard_onset_leaves_the_device_the_share_and_the_monitor_under_full_scale() {
    // A square out of silence: its first milliseconds meet the silence's upward gain (up to about +50 dB
    // at DEPTH 1) and the crossovers' phase spikes; the ceiling holds the bus under −1.5 dBFS and the
    // limiter's makeup leaves the device under −0.3.
    for (amp, freq) in [(0.8f32, 100.0), (0.8, 200.0), (1.0, 200.0)] {
        for depth in [0.0, 0.5, 1.0] {
            let (device, share, _) = square_onset(freq, amp, Some(depth));
            for (name, x) in [("device", device), ("Share", share)] {
                assert!(db(x) <= DEVICE_CEILING_DB, "a plugin instrument's ±{amp} {freq} Hz at DEPTH {depth}: the {name} at {:+.2} dBFS", db(x));
            }
            // The monitor has no limiter: the ceiling alone holds the live input under −1.5 dBFS.
            let monitor = live_square(freq, amp, Some(depth));
            assert!(monitor <= CEILING, "±{amp} {freq} Hz on the input at DEPTH {depth}: the monitor at {:+.2} dBFS", db(monitor));
        }
    }
}

// ── Latency ────────────────────────────────────────────────────────────────────────────────────────

/// Where the impulse and the pluck land, frames past the take's first frame.
const IMPULSE: usize = 20_000;
const PLUCK: usize = 50_000;

/// The first frame from `from` with |x| over −60 dBFS (0.001), and the loudest frame within `len` of
/// `from`, both counted from `from`.
fn arrival(x: &[f32], from: usize, len: usize) -> (usize, usize) {
    let w = &x[from..from + len];
    let first = w.iter().position(|v| v.abs() > 0.001).expect("nothing arrived");
    let loudest = w.iter().enumerate().fold((0, 0.0f32), |m, (k, v)| if v.abs() > m.1 { (k, v.abs()) } else { m }).0;
    (first, loudest)
}

/// The crossover network's group delay at `freq` (the unity bands' sum, AP88 · AP2500), frames: from
/// the coefficients, and measured on the OTT at DEPTH 0 (−dφ/dω between `freq` ∓ 1 Hz).
fn crossover_delay(freq: f64) -> (f64, f64) {
    let sr = 48000.0;
    let computed = Section::new(Kind::Allpass, LOW_SPLIT, sr).group_delay(freq, sr) + Section::new(Kind::Allpass, HIGH_SPLIT, sr).group_delay(freq, sr);
    let phase = |f: f64| {
        let x = sine(f, -12.0, 96_000, 48_000);
        let mut ott = settled(48_000, 0.0, true);
        let (mut l, mut r) = (x.clone(), x.clone());
        run(&mut ott, &mut l, &mut r);
        // A whole second: a whole number of periods of an integer frequency.
        let dft = |v: &[f32]| (48_000..96_000).fold(Complex::new(0.0, 0.0), |acc, k| acc + Complex::from_polar(v[k] as f64, -2.0 * PI * f * k as f64 / sr));
        (dft(&l) / dft(&x)).arg()
    };
    let mut d = phase(freq + 1.0) - phase(freq - 1.0);
    d = (d + PI).rem_euclid(2.0 * PI) - PI;
    (computed, -d / (2.0 * PI * 2.0 / sr))
}

#[test]
fn the_ott_adds_no_latency_samples() {
    // An impulse at 0.5 and a plucked E3 played into a live empty slot during a take, the OTT off and on
    // at its defaults: each arrives on the same frame on the monitor and in the take. The crossovers
    // turn the phase, a group delay of their own below (most of it at the low split), which moves no
    // first sample: the high band passes an impulse's first frame at about 0.62 of it.
    let start = 48_000 + PRESS + 4 * 24_000 + PHYS + LIMITER;
    let note = pluck::once(&[pluck::accent(0.0, 52, 2.0)], 24000.0, 48_000, 48_000, 0.3);
    let input = move |f: Frame| {
        let k = f - start;
        let impulse = if k == IMPULSE as Frame { 0.5 } else { 0.0 };
        let pluck = if k >= PLUCK as Frame { note.get((k - PLUCK as Frame) as usize).copied().unwrap_or(0.0) } else { 0.0 };
        impulse + pluck
    };
    let input = Rc::new(input);
    let mut seen = Vec::new();
    for (name, script) in [("off", Script::new()), ("on at the defaults", vec![(1_000, Command::SetInputSend(InputSend::Ott, true))])] {
        let i = input.clone();
        let t = take(128, &script, false, move |f| i(f));
        assert_eq!(t.start, start);
        let s = (t.start - t.t0) as usize;
        let rows = [
            ("impulse, monitor", arrival(&t.rig.monitor, s + IMPULSE, 4_800)),
            ("impulse, take", arrival(&t.pcm, IMPULSE, 4_800)),
            ("pluck, monitor", arrival(&t.rig.monitor, s + PLUCK, 9_600)),
            ("pluck, take", arrival(&t.pcm, PLUCK, 9_600)),
        ];
        for (what, (first, loudest)) in rows {
            println!("OTT {name:<18} {what:<17}: first frame over −60 dBFS +{first}, loudest +{loudest} ({:.2} ms)", loudest as f64 / 48.0);
        }
        seen.push(rows.map(|r| r.1 .0));
    }
    assert_eq!(seen[0], seen[1], "the first arrivals (impulse monitor, impulse take, pluck monitor, pluck take) moved with the OTT on");
    for f in [100.0, 1000.0, 5000.0] {
        let (computed, measured) = crossover_delay(f);
        println!("crossover group delay at {f:>4} Hz: {computed:.2} frames ({:.3} ms) from the coefficients, {measured:.2} measured", computed / 48.0);
        assert!((computed - measured).abs() < 0.05 * computed.abs().max(1.0), "at {f} Hz: computed {computed:.3}, measured {measured:.3}");
    }
}

// ── Measurements ───────────────────────────────────────────────────────────────────────────────────

/// The input's and output's RMS per band over `window`, frame by frame through `ott` (so its band taps
/// can be read); returns `(band in, band out)` RMS, dBFS, and the output.
fn by_band(ott: &mut StereoOtt, l: &[f32], r: &[f32], window: std::ops::Range<usize>) -> ([f64; 3], [f64; 3], Vec<f32>, Vec<f32>) {
    let (mut pin, mut pout) = ([0.0f64; 3], [0.0f64; 3]);
    let (mut ol, mut or) = (l.to_vec(), r.to_vec());
    for k in 0..l.len() {
        [ol[k], or[k]] = ott.frame([l[k], r[k]]);
        if window.contains(&k) {
            let (bands, gains) = (ott.bands(), ott.gains());
            for b in 0..3 {
                let p = 0.5 * (bands[b][0] * bands[b][0] + bands[b][1] * bands[b][1]);
                pin[b] += p;
                pout[b] += p * gains[b] * gains[b];
            }
        }
    }
    let n = window.len() as f64;
    (pin.map(|p| db((p / n).sqrt())), pout.map(|p| db((p / n).sqrt())), ol, or)
}

/// The instantaneous amplitude of `x` (its analytic signal's magnitude, through an FFT).
fn envelope(x: &[f32]) -> Vec<f64> {
    let n = x.len();
    let mut s: Vec<Complex<f64>> = x.iter().map(|&v| Complex::new(v as f64, 0.0)).collect();
    let mut planner = FftPlanner::new();
    planner.plan_fft_forward(n).process(&mut s);
    for (k, v) in s.iter_mut().enumerate() {
        if k == 0 || (n % 2 == 0 && k == n / 2) {
            continue;
        }
        *v *= if k < n.div_ceil(2) { 2.0 } else { 0.0 };
    }
    planner.plan_fft_inverse(n).process(&mut s);
    s.iter().map(|v| v.norm() / n as f64).collect()
}

/// A single-frequency DFT over whole periods' worth of `x` from `from`: the complex amplitude at `freq`.
fn phasor(x: &[f32], from: usize, len: usize, freq: f64, sr: u32) -> Complex<f64> {
    let mut acc = Complex::new(0.0, 0.0);
    for k in from..from + len {
        let w = 2.0 * PI * freq * k as f64 / sr as f64;
        acc += Complex::new(w.cos(), -w.sin()) * x[k] as f64;
    }
    acc * (2.0 / len as f64)
}

/// The on/off crossfade's dip on a sustained sine at `freq`: on at 1 s, off at 2 s. Returns the deepest
/// momentary drop in each fade from the analytic envelope, and the phasor model's, dB against the dry
/// level.
fn crossfade_dip(freq: f64, level: f64, depth: f64) -> (f64, f64, f64) {
    let sr = 48000;
    let n = 3 * sr as usize;
    let x = sine(freq, level, n, sr);
    let mut ott = settled(sr, depth, false);
    let (mut l, mut r) = (x.clone(), x.clone());
    let s = sr as usize;
    run(&mut ott, &mut l[..s], &mut r[..s]);
    ott.set(Setting::On(true));
    run(&mut ott, &mut l[s..2 * s], &mut r[s..2 * s]);
    ott.set(Setting::On(false));
    run(&mut ott, &mut l[2 * s..], &mut r[2 * s..]);
    let env = envelope(&l);
    let dry = 10f64.powf(level / 20.0);
    let fade = (FADE_SECONDS * sr as f64) as usize;
    let deepest = |at: usize| db(env[at..at + fade + 1].iter().fold(f64::INFINITY, |m, &v| m.min(v)) / dry);
    // The model: (1 - w) · dry + w · wet, the wet's phasor measured where it is settled.
    let period = (sr as f64 / freq).round() as usize;
    let len = (0.5 * sr as f64 / period as f64).floor() as usize * period;
    let wet = phasor(&l, s + s / 3, len, freq, sr) / phasor(&x, s + s / 3, len, freq, sr);
    let model = (0..=1000).map(|k| k as f64 / 1000.0).map(|w| (Complex::new(1.0 - w, 0.0) + wet * w).norm()).fold(f64::INFINITY, f64::min);
    (deepest(s), deepest(2 * s), db(model))
}

/// Harmonic distortion of a sustained sine through `ott`: the harmonics 2 to 10 against the
/// fundamental, dB, from a Blackman-Harris-windowed FFT of 2^16 settled frames.
fn thd(ott: &mut StereoOtt, freq: f64, level: f64, sr: u32) -> f64 {
    let n = 1 << 16;
    let settle = 3 * sr as usize;
    let x = sine(freq, level, settle + n, sr);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(ott, &mut l, &mut r);
    let mut s: Vec<Complex<f64>> = (0..n)
        .map(|k| {
            let t = 2.0 * PI * k as f64 / n as f64;
            let w = 0.35875 - 0.48829 * t.cos() + 0.14128 * (2.0 * t).cos() - 0.01168 * (3.0 * t).cos();
            Complex::new(l[settle + k] as f64 * w, 0.0)
        })
        .collect();
    FftPlanner::new().plan_fft_forward(n).process(&mut s);
    let power = |h: usize| {
        let c = (h as f64 * freq * n as f64 / sr as f64).round() as usize;
        (c - 6..=c + 6).map(|k| s[k].norm_sqr()).sum::<f64>()
    };
    let fundamental = power(1);
    let harmonics: f64 = (2..=10).map(power).sum();
    10.0 * (harmonics / fundamental).log10()
}

#[test]
#[ignore = "a measurement: prints the numbers the OTT was accepted on"]
fn measurements() {
    println!("makeup at DEPTH 1 (low / mid / high): {:+.2} / {:+.2} / {:+.2} dB, default DEPTH {DEFAULT_DEPTH}", db(makeup(0, 1.0)), db(makeup(1, 1.0)), db(makeup(2, 1.0)));

    println!("\n## Split (unity bands, DEPTH 0, on)");
    for sr in [44100, 48000] {
        println!("sr={sr}: null against AP88 · AP2500 {:.1} dB re peak; flatness 20 Hz-20 kHz: max |dev| {:.6} dB", null_depth(sr), flatness(sr));
    }
    for f in [100.0, 1000.0, 5000.0] {
        let (computed, measured) = crossover_delay(f);
        println!("group delay at {f} Hz: {computed:.2} frames ({:.3} ms at 48 kHz), measured {measured:.2}", computed / 48.0);
    }

    println!("\n## A full-scale 100 Hz square out of a second of silence, DEPTH 1, 48 kHz, the OTT alone");
    {
        let mut ott = settled(48000, 1.0, true);
        let square: Vec<f32> = (0..2 * 48000).map(|k| if (k / 240) % 2 == 0 { 1.0 } else { -1.0 }).collect();
        let (mut l, mut r) = (square.clone(), square.clone());
        run(&mut ott, &mut l, &mut r);
        let mut off = settled(48000, 0.0, true);
        let (mut ol, mut or) = (square.clone(), square);
        run(&mut off, &mut ol, &mut or);
        // Without the ceiling, +5.2 at DEPTH 0 (the crossovers' phase alone).
        println!("  peak {:+.1} dBFS (DEPTH 0: {:+.1} dBFS), the ceiling's", db(peak(&l) as f64), db(peak(&ol) as f64));
    }

    println!("\n## A square out of a second of silence through the engine, 48 kHz: peak dBFS");
    for (amp, freq) in [(0.8f32, 100.0), (0.8, 200.0), (1.0, 100.0), (1.0, 200.0)] {
        for depth in [None, Some(0.0), Some(0.5), Some(1.0)] {
            let (device, share, bus) = square_onset(freq, amp, depth);
            let monitor = live_square(freq, amp, depth);
            let name = depth.map_or("OTT off".to_string(), |d| format!("DEPTH {d}"));
            println!(
                "  ±{amp} {freq} Hz, {name:<9}: a plugin instrument: device {:+.2}, Share {:+.2}, bus before the limiters {:+.2}; on the live input: monitor {:+.2}",
                db(device),
                db(share),
                db(bus),
                db(monitor)
            );
        }
    }

    println!("\n## Pink noise at -18 dBFS RMS, DEPTH 1, RMS over seconds 2-12, 48 kHz, the OTT alone");
    let sr = 48000;
    let n = 12 * sr as usize;
    let settled_from = 2 * sr as usize;
    for (name, seed_r) in [("both sides identical (correlation 1)", None), ("independent sides (correlation ~0)", Some(99u64))] {
        let l = pink(1, n, sr, -18.0);
        let r = seed_r.map_or_else(|| l.clone(), |s| pink(s, n, sr, -18.0));
        let mut ott = settled(sr, 1.0, true);
        let (mut ol, mut or) = (l.clone(), r.clone());
        run(&mut ott, &mut ol, &mut or);
        let w = settled_from..n;
        let (i, o) = (0.5 * (db(rms(&l[w.clone()])) + db(rms(&r[w.clone()]))), 0.5 * (db(rms(&ol[w.clone()])) + db(rms(&or[w.clone()]))));
        println!("{name}: in {i:.2} dBFS, out {o:.2} dBFS, out - in {:+.2} dB", o - i);
    }

    println!("\n## Per band, RMS dBFS in -> out (low / mid / high), total RMS and peak, 48 kHz, seconds 2-6");
    let n = 6 * sr as usize;
    let window = 2 * sr as usize..n;
    let mut inputs: Vec<(String, Vec<f32>)> = Vec::new();
    for level in [-18.0, -30.0, -45.0] {
        inputs.push((format!("pink {level} dBFS RMS"), pink(1, n, sr, level)));
    }
    for level in [-1.0, -50.0] {
        for f in [100.0, 1000.0, 6000.0] {
            inputs.push((format!("sine {f} Hz {level} dBFS"), sine(f, level, n, sr)));
        }
    }
    for depth in [0.5, 1.0] {
        println!("DEPTH {depth}:");
        for (name, x) in &inputs {
            let mut ott = settled(sr, depth, true);
            let (bi, bo, ol, _) = by_band(&mut ott, x, x, window.clone());
            let finite = ol.iter().all(|v| v.is_finite());
            println!(
                "  {name:<26} low {:6.1} -> {:6.1}  mid {:6.1} -> {:6.1}  high {:6.1} -> {:6.1}  | RMS {:6.1} -> {:6.1}, peak {:6.1} -> {:6.1}{}",
                bi[0],
                bo[0],
                bi[1],
                bo[1],
                bi[2],
                bo[2],
                db(rms(&x[window.clone()])),
                db(rms(&ol[window.clone()])),
                db(peak(&x[window.clone()]) as f64),
                db(peak(&ol[window.clone()]) as f64),
                if finite { "" } else { "  NON-FINITE" }
            );
        }
    }

    println!("\n## On/off crossfade dip (10 ms linear), sustained sine at -12 dBFS, 48 kHz: deepest momentary drop vs the dry level");
    for depth in [0.0, DEFAULT_DEPTH, 1.0] {
        for f in [85.0, 2580.0] {
            let (on, off, model) = crossfade_dip(f, -12.0, depth);
            println!("  DEPTH {depth}, {f} Hz: switching on {on:.1} dB, switching off {off:.1} dB (phasor model {model:.1} dB)");
        }
    }

    println!("\n## A decaying pluck into steady hiss at -66 dBFS RMS (white, both sides), 48 kHz");
    let n = 10 * sr as usize;
    let note = pluck::once(&[pluck::held(0.0, 52, 16.0, 4.0)], 24000.0, sr, n, 0.5);
    let hiss = hiss(n);
    let x: Vec<f32> = note.iter().zip(&hiss).map(|(a, b)| a + b).collect();
    for depth in [DEFAULT_DEPTH, 1.0] {
        let mut ott = settled(sr, depth, true);
        let (mut ol, mut or) = (x.clone(), x.clone());
        run(&mut ott, &mut ol, &mut or);
        let win = sr as usize / 10;
        let mut rows = Vec::new();
        let (mut swell, mut worst_rise) = (f64::NEG_INFINITY, 0.0f64);
        let mut last_out = f64::INFINITY;
        for k in (0..n / win).map(|k| k * win) {
            let (i, o) = (db(rms(&x[k..k + win])), db(rms(&ol[k..k + win])));
            swell = swell.max(o - i);
            if k > sr as usize / 2 && o > last_out {
                worst_rise = worst_rise.max(o - last_out);
            }
            last_out = o;
            if k % (sr as usize) == 0 {
                rows.push(format!("{:.0}s {:.1}->{:.1}", k as f64 / sr as f64, i, o));
            }
        }
        let tail = 8 * sr as usize..n;
        let hiss_alone = hiss_lift(depth);
        println!(
            "  DEPTH {depth}: per second (RMS in->out over 100 ms) {}; largest lift over the tail {swell:+.1} dB; largest rise of the output between 100 ms windows after 0.5 s {worst_rise:+.2} dB; lift at the hiss (seconds 8-10) {:+.1} dB; hiss alone {hiss_alone:+.1} dB",
            rows.join(", "),
            db(rms(&ol[tail.clone()])) - db(rms(&x[tail]))
        );
    }

    println!("\n## Quiet-to-loud: plucks at -40 dBFS peak for 2 s, then one at -3 dBFS peak (48 kHz)");
    let (x, onset) = quiet_to_loud();
    for depth in [DEFAULT_DEPTH, 1.0] {
        let mut ott = settled(sr, depth, true);
        let (mut ol, mut or) = (x.clone(), x.clone());
        run(&mut ott, &mut ol, &mut or);
        let (pi, po) = onset_peaks(&x, &ol, onset);
        let mut limiter = Compressor::master_limiter(sr as f32);
        let (mut ll, mut lr) = (ol.clone(), or.clone());
        for (k, (a, b)) in ll.chunks_mut(128).zip(lr.chunks_mut(128)).enumerate() {
            limiter.process((k * 128) as Frame, a, b);
        }
        let after = peak(&ll[onset..]) as f64;
        let settled_out = peak(&ol[onset + sr as usize / 2..]) as f64 / peak(&x[onset + sr as usize / 2..]) as f64;
        println!(
            "  DEPTH {depth}: first 50 ms of the loud note: in peak {:.1} dBFS, out peak {:.1} dBFS (overshoot {:+.1} dB; half a second later the gain is {:+.1} dB); through a master limiter {:.1} dBFS",
            db(pi),
            db(po),
            db(po) - db(pi),
            db(settled_out),
            db(after)
        );
    }

    println!("\n## TIME: the release per band (low / mid / high), the model's");
    for time in [0.0, 0.25, 0.5, 0.75, 1.0] {
        println!("  TIME {time} (Time {:.0} %): {:.1} / {:.1} / {:.1} ms", 100.0 * model_time(time), 1e3 * release_tau(0, time), 1e3 * release_tau(1, time), 1e3 * release_tau(2, time));
    }

    println!("\n## THD, low E (82.4 Hz) at -12 dBFS, 48 kHz (harmonics 2-10 against the fundamental)");
    let mut dry = settled(sr, 0.0, false);
    println!("  off (the method's floor): {:.1} dB", thd(&mut dry, 82.4, -12.0, sr));
    for depth in [DEFAULT_DEPTH, 1.0] {
        let mut ott = settled(sr, depth, true);
        println!("  DEPTH {depth}: {:.1} dB", thd(&mut ott, 82.4, -12.0, sr));
    }
}

// ── Playing over a loop ────────────────────────────────────────────────────────────────────────────

/// A guitar-like phrase on the input at `amp` peak, a one-bar loop of it on lane 0 with `dubs` overdub
/// passes on top, then two bars of playing over the loop: the device's, the Share's, the monitor's and
/// the bus's peaks (linear) and how many device samples pass full scale. The OTT at `depth` (None: off)
/// from the start, so the loop holds what the OTT made of the phrase.
fn over_a_loop(notes: &'static [pluck::Note], amp: f32, dubs: usize, depth: Option<f64>) -> (f64, f64, f64, f64, usize) {
    let mut rig = Rig::new();
    rig.set(Command::SetMetronome(false));
    let p = pluck::periodic(notes, 12000.0, 48000, 8.0, amp);
    rig.set_input(move |f| p[f.rem_euclid(p.len() as Frame) as usize]);
    ott_on(&mut rig, depth);
    let master = rig.record_first_take(0, 1, 2400);
    for _ in 0..dubs {
        rig.press(Command::RecDub(0));
        rig.advance(master);
        rig.press(Command::RecDub(0));
        rig.advance(rig.seconds(0.25));
    }
    rig.keep_output();
    rig.advance(2 * master);
    let both = |a: &[f32], b: &[f32]| peak(a).max(peak(b)) as f64;
    let over = rig.heard.iter().zip(&rig.heard_right).filter(|(l, r)| l.abs() > 1.0 || r.abs() > 1.0).count();
    (both(&rig.heard, &rig.heard_right), both(&rig.share, &rig.share_right), both(&rig.monitor, &rig.monitor_right), both(&rig.bus, &rig.bus_right), over)
}

#[test]
#[ignore = "a measurement: the device's peak while playing over a loop"]
fn measure_playing_over_a_loop() {
    for (name, notes) in [("riff", &pluck::RIFF_A[..]), ("stabs", &pluck::STABS[..])] {
        for amp in [0.3f32, 0.5, 0.9] {
            for dubs in [0usize, 2] {
                for depth in [None, Some(0.5), Some(1.0)] {
                    let (device, share, monitor, bus, over) = over_a_loop(notes, amp, dubs, depth);
                    println!("{name} amp {amp} dubs {dubs} depth {depth:?}: device {:+.2} dBFS, Share {:+.2}, monitor {:+.2}, bus {:+.2}, {over} samples over full scale", db(device), db(share), db(monitor), db(bus));
                }
            }
        }
    }
}

#[test]
fn playing_over_a_loop_leaves_the_device_and_the_share_under_the_safety_knees_top() {
    // The monitor joins after the limiter, so nothing but the safety knee bounds what leaves: a riff
    // played over its own loop and overdubs, the OTT off and on. Its top is −0.1 dBFS; compared in f32,
    // as the engine rounds it, so no sample can pass full scale either.
    let top = 10f64.powf(-0.1 / 20.0) as f32;
    for (amp, dubs) in [(0.5f32, 0usize), (0.3, 2), (0.9, 2)] {
        for depth in [None, Some(0.5), Some(1.0)] {
            let (device, share, _, _, over) = over_a_loop(&pluck::RIFF_A, amp, dubs, depth);
            for (name, x) in [("device", device), ("Share", share)] {
                assert!(x as f32 <= top, "riff at {amp} with {dubs} dubs, OTT {depth:?}: the {name} at {:+.2} dBFS ({over} device samples over full scale)", db(x));
            }
            // The hot cases reach the knee, so a sum that bypassed it would show here.
            if dubs > 0 {
                assert!(device > SAFETY_KNEE, "riff at {amp} with {dubs} dubs, OTT {depth:?}: the device at {:+.2} dBFS never reached the knee", db(device));
            }
        }
    }
}
