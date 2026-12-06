//! Put the engine's OTT beside a reference model of Xfer Records' OTT on the same clips: dry, the
//! engine's `StereoOtt` and a port of the Faust libraries' `co.xfer_ott` ([`reference`]), each at two
//! settings (engine DEPTH 0.5 and 1 at TIME 0.5, UP 1, DOWN 1; reference depth 0.5 and 1 at time 1,
//! upward 1, downward 1). It renders loudness-matched listening files and measures the static curves,
//! the ballistics, each clip's levels and bands, the engine's distance from the reference and the hiss
//! each lets through.
//! From src-tauri: cargo run --release -p lf-engine --example ott_compare -- <out> [--in <dir>]
//! `--in` reads every 48 kHz WAV in `<dir>` (PCM 16/24-bit or float 32, mono or stereo); a built-in
//! drum-and-synth clip always runs. Writes `<out>/clips/*.wav`, `<out>/clips/index.json` and
//! `<out>/measure.txt`.

use lf_engine::dsp::ott::{Setting, StereoOtt, CEILING_KNEE};
use std::{
    env,
    error::Error,
    f64::consts::TAU,
    fmt::Write as _,
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::Path,
    thread,
};

const RATE: u32 = 48000;
const R: usize = RATE as usize;
const FS: f64 = RATE as f64;
type Frame = [f32; 2];

/// A literal f64 port of `co.xfer_ott`, stereo, one sample at a time.
///
/// Source: the Faust libraries' `compressors.lib`, `xfer_ott`: a model of Xfer Records' OTT 1.3.1
/// fitted to measurements of the plug-in binary, by David Braun, MIT licence
/// (<https://github.com/grame-cncm/faustlibraries>). Not affiliated with or endorsed by Xfer Records.
/// Its crossover is `fi.crossover3LR4` from `filters.lib` (Dario Sanfilippo; its filters are the `svf`
/// environment by Oleg Nesterov; STK-4.3 licence): LP/HP LR4 at F1 (two Butterworth SVF sections
/// each), the low band through `svf.ap(F2)`, the rest split by LP/HP LR4 at F2. Every constant keeps its
/// Faust name. The plug-in's other controls sit at their defaults: in and out gain 0 dB, thresholds 1
/// (no shift), band gains 0 dB, no bypass.
mod reference {
    use std::f64::consts::{FRAC_1_SQRT_2, PI};

    pub const F1: f64 = 88.3;
    pub const F2: f64 = 2500.0;
    pub const TU: [f64; 3] = [-46.0171, -46.5885, -47.4393];
    pub const WU: [f64; 3] = [0.0552, 0.4509, 0.0338];
    pub const SU: [f64; 3] = [0.74786, 0.75601, 0.74738];
    pub const TD: [f64; 3] = [-38.9401, -34.8204, -41.6879];
    pub const WD: [f64; 3] = [0.5, 0.530023, 0.5];
    pub const MK: [f64; 3] = [14.0348, 9.05203, 14.064];
    pub const CU: [f64; 3] = [35.901, 36.285, 35.872];
    pub const GMIN: [f64; 3] = [-26.26, -31.70, -25.95];
    pub const TA: [f64; 3] = [0.00621537, 0.006, 0.0096577];
    /// `tr(K, pct)`: the release tau, seconds, against Time in percent (0, 50, 100).
    const TR: [[(f64, f64); 3]; 3] = [
        [(0.0, 0.0100376), (50.0, 0.0148167), (100.0, 0.030877)],
        [(0.0, 0.0118089), (50.0, 0.0174314), (100.0, 0.030877)],
        [(0.0, 0.00702632), (50.0, 0.00702632), (100.0, 0.0103717)],
    ];
    /// `mkshape(K, d)` and `dnshape(K, d)`: d · (c0 + d · (c1 + d · c2)).
    const MKSHAPE: [[f64; 3]; 3] = [
        [1.83819, -1.21424, 0.37606],
        [1.63851, -0.83224, 0.19373],
        [1.84440, -1.22723, 0.38284],
    ];
    const DNSHAPE: [[f64; 3]; 3] = [
        [0.96509, 0.03154, 0.00337],
        [0.96161, 0.02205, 0.01634],
        [0.97286, 0.05778, -0.03064],
    ];
    const FDSTR: [(f64, f64); 7] = [
        (0.0, 0.0),
        (0.2, 0.189716),
        (0.4, 0.389364),
        (0.6, 0.590038),
        (0.8, 0.793116),
        (1.0, 1.0),
        (2.0, 2.0),
    ];

    /// `ba.bpf`: piecewise linear through `points`, held at the end values outside them.
    fn bpf(points: &[(f64, f64)], x: f64) -> f64 {
        let (first, last) = (points[0], points[points.len() - 1]);
        if x <= first.0 {
            return first.1;
        }
        for w in points.windows(2) {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            if x <= x1 {
                return y0 + (y1 - y0) * (x - x0) / (x1 - x0);
            }
        }
        last.1
    }

    fn cubic(c: [f64; 3], d: f64) -> f64 {
        d * (c[0] + d * (c[1] + d * c[2]))
    }

    /// The softplus hinge: asymptotes 0 and slope 1.
    pub fn soft(w: f64, z: f64) -> f64 {
        z.max(0.0) + w * (1.0 + (-z.abs() / w).exp()).ln()
    }

    /// `svf`'s coefficients at `f`, Q = 1/√2: `g`, `k` and the normaliser 1 / (1 + g(g + k)).
    #[derive(Clone, Copy)]
    struct Coefs {
        g: f64,
        k: f64,
        norm: f64,
    }

    impl Coefs {
        fn new(f: f64, sr: f64) -> Coefs {
            let g = (f * PI / sr).clamp(0.0, 0.499 * PI).tan();
            let k = 1.0 / FRAC_1_SQRT_2;
            Coefs { g, k, norm: 1.0 / (1.0 + g * (g + k)) }
        }
    }

    /// One `svf` state (ic1eq, ic2eq); `tick` answers (v0, v1, v2), which each mode mixes.
    #[derive(Clone, Copy, Default)]
    struct Svf([f64; 2]);

    impl Svf {
        fn tick(&mut self, c: Coefs, v0: f64) -> [f64; 3] {
            let [ic1, ic2] = self.0;
            let hp = (v0 - (c.g + c.k) * ic1 - ic2) * c.norm;
            let v1 = c.g * hp + ic1;
            let v2 = c.g * v1 + ic2;
            self.0 = [v1 + c.g * hp, v2 + c.g * v1];
            [v0, v1, v2]
        }
        fn lp(&mut self, c: Coefs, x: f64) -> f64 {
            self.tick(c, x)[2]
        }
        fn hp(&mut self, c: Coefs, x: f64) -> f64 {
            let [v0, v1, v2] = self.tick(c, x);
            v0 - c.k * v1 - v2
        }
        fn ap(&mut self, c: Coefs, x: f64) -> f64 {
            let [v0, v1, _] = self.tick(c, x);
            v0 - 2.0 * c.k * v1
        }
    }

    /// `fi.crossover3LR4(F1, F2)` on one channel: (low, mid, high).
    #[derive(Clone, Copy)]
    pub struct Crossover {
        c1: Coefs,
        c2: Coefs,
        lp1: [Svf; 2],
        hp1: [Svf; 2],
        ap2: Svf,
        lp2: [Svf; 2],
        hp2: [Svf; 2],
    }

    impl Crossover {
        pub fn new(sr: f64) -> Crossover {
            Crossover {
                c1: Coefs::new(F1, sr),
                c2: Coefs::new(F2, sr),
                lp1: [Svf::default(); 2],
                hp1: [Svf::default(); 2],
                ap2: Svf::default(),
                lp2: [Svf::default(); 2],
                hp2: [Svf::default(); 2],
            }
        }

        pub fn tick(&mut self, x: f64) -> [f64; 3] {
            // `lowpassLR4` and `highpassLR4`: two sections in series.
            fn lp4([a, b]: &mut [Svf; 2], c: Coefs, x: f64) -> f64 {
                let y = a.lp(c, x);
                b.lp(c, y)
            }
            fn hp4([a, b]: &mut [Svf; 2], c: Coefs, x: f64) -> f64 {
                let y = a.hp(c, x);
                b.hp(c, y)
            }
            let (c1, c2) = (self.c1, self.c2);
            let low = lp4(&mut self.lp1, c1, x);
            let rest = hp4(&mut self.hp1, c1, x);
            [self.ap2.ap(c2, low), lp4(&mut self.lp2, c2, rest), hp4(&mut self.hp2, c2, rest)]
        }
    }

    pub struct Ott {
        xo: [Crossover; 2],
        env: [f64; 3],
        ca: [f64; 3],
        cr: [f64; 3],
        /// `mks * mk(K)`, `ups * su(K)` and `dns` per band: fixed while the controls are.
        makeup: [f64; 3],
        up: [f64; 3],
        dns: [f64; 3],
        /// The `ad` counter: `(+(1) : %(4)) ~ _`.
        count: u32,
        /// The last frame's bands (per channel), `E` (dB) and linear gain per band.
        pub bands: [[f64; 2]; 3],
        pub level_db: [f64; 3],
        pub gains: [f64; 3],
    }

    impl Ott {
        pub fn new(sr: f64, depth: f64, time: f64, upward: f64, downward: f64) -> Ott {
            let tp = 100.0 * time.max(0.0);
            let ups = depth.max(0.0) * upward.max(0.0);
            let fdstr = bpf(&FDSTR, downward);
            let per = |f: &dyn Fn(usize) -> f64| [f(0), f(1), f(2)];
            Ott {
                xo: [Crossover::new(sr); 2],
                env: [0.0; 3],
                ca: per(&|k| -(-1.0 / (TA[k].max(1e-5) * sr)).exp_m1()),
                cr: per(&|k| {
                    let trel = bpf(&TR[k], tp.min(100.0)) * (tp / 100.0).max(1.0);
                    -(-1.0 / (trel.max(1e-4) * sr)).exp_m1()
                }),
                makeup: per(&|k| cubic(MKSHAPE[k], depth) * MK[k]),
                up: per(&|k| ups * SU[k]),
                dns: per(&|k| (cubic(DNSHAPE[k], depth) * fdstr).min(1.0)),
                count: 0,
                bands: [[0.0; 2]; 3],
                level_db: [-200.0; 3],
                gains: [1.0; 3],
            }
        }

        /// `gdb` of band `k` at envelope level `e` dB, floored at `gmin(K)`.
        pub fn gain_db(&self, k: usize, e: f64) -> f64 {
            let gdb = self.makeup[k] + (self.up[k] * soft(WU[k], TU[k] - e)).min(CU[k])
                - self.dns[k] * soft(WD[k], e - TD[k]);
            gdb.max(GMIN[k])
        }

        pub fn frame(&mut self, x: [f64; 2]) -> [f64; 2] {
            self.count = (self.count + 1) % 4;
            let ad = 1e-30 * (1.0 + f64::from(u8::from(self.count == 0)) - f64::from(u8::from(self.count == 2)));
            let l = self.xo[0].tick(x[0] + ad);
            let r = self.xo[1].tick(x[1] + ad);
            let mut out = [0.0; 2];
            for k in 0..3 {
                let (bl, br) = (l[k], r[k]);
                let x2 = 0.5 * (bl * bl + br * br);
                let e = self.env[k];
                let en = e + if x2 > e { self.ca[k] } else { self.cr[k] } * (x2 - e);
                self.env[k] = if en > 1e-30 { en } else { 0.0 };
                let level = 10.0 * self.env[k].max(1e-20).log10();
                let gl = 10f64.powf(self.gain_db(k, level) / 20.0);
                self.bands[k] = [bl, br];
                self.level_db[k] = level;
                self.gains[k] = gl;
                out[0] += gl * bl;
                out[1] += gl * br;
            }
            out
        }
    }

    /// Steady-state checks of the port against the closed-form gain from the Faust formulas, on a 500 Hz
    /// sine in the mid band at depth, upward and downward 1. The mid band's own output is read (as the
    /// plug-in with its low and high band gains at -inf, the way the model was fitted): in the full sum
    /// the other bands' crossover leakage rides their +50 dB of upward gain to within 6–10 dB of the tone.
    /// The closed form is taken at the envelope's measured mean level, which sits above the tone's mean
    /// square because the attack is faster than the release.
    pub fn self_check() -> Vec<String> {
        let closed = |e: f64| {
            MK[1] + (SU[1] * soft(WU[1], TU[1] - e)).min(CU[1]) - soft(WD[1], e - TD[1])
        };
        let mut lines = vec![];
        for (ms_db, what) in [(-60.0, "upward"), (-10.0, "downward")] {
            let amp = 2f64.sqrt() * 10f64.powf(ms_db / 20.0);
            let mut ott = Ott::new(super::FS, 1.0, 1.0, 1.0, 1.0);
            let (mut si, mut so, mut e_sum, mut n) = (0.0, 0.0, 0.0, 0.0);
            for i in 0..2 * super::R {
                let x = amp * (std::f64::consts::TAU * 500.0 * i as f64 / super::FS).sin();
                ott.frame([x, x]);
                if i >= 3 * super::R / 2 {
                    let m = ott.gains[1] * ott.bands[1][0];
                    si += x * x;
                    so += m * m;
                    e_sum += ott.level_db[1];
                    n += 1.0;
                }
            }
            let e = e_sum / n;
            let measured = 10.0 * (so / si).log10();
            let expected = closed(e);
            assert!(
                (ms_db..ms_db + 3.0).contains(&e),
                "{what}: envelope mean {e:.2} dB for a {ms_db} dB mean square"
            );
            assert!(
                (measured - expected).abs() < 0.5,
                "{what}: mid band gain {measured:.2} dB, closed form {expected:.2} dB at E {e:.2}"
            );
            lines.push(format!(
                "self_check {what}: 500 Hz, mean square {ms_db} dB, E {e:.2} dB: mid gain {measured:.2} dB, closed form {expected:.2} dB (at E = {ms_db}: {:.2})",
                closed(ms_db)
            ));
        }
        lines
    }
}

/// One of the two settings compared.
#[derive(Clone, Copy)]
struct Set {
    tag: &'static str,
    depth: f64,
}

const SETS: [Set; 2] = [Set { tag: "d50", depth: 0.5 }, Set { tag: "d100", depth: 1.0 }];
/// (is the engine, its name).
const KINDS: [(bool, &str); 2] = [(true, "engine"), (false, "reference")];
/// The test tones, one per band.
const TONES: [(&str, f64); 3] = [("low 40 Hz", 40.0), ("mid 500 Hz", 500.0), ("high 8 kHz", 8000.0)];

enum Comp {
    Engine(Box<StereoOtt>),
    Reference(Box<reference::Ott>),
}

impl Comp {
    /// On and settled: 1 s of silence already through it.
    fn new(engine: bool, set: Set) -> Comp {
        let mut c = if engine {
            let mut e = StereoOtt::new(RATE);
            for s in [
                Setting::Depth(set.depth),
                Setting::Time(0.5),
                Setting::Upward(1.0),
                Setting::Downward(1.0),
                Setting::On(true),
            ] {
                e.set(s);
            }
            Comp::Engine(Box::new(e))
        } else {
            Comp::Reference(Box::new(reference::Ott::new(FS, set.depth, 1.0, 1.0, 1.0)))
        };
        for _ in 0..R {
            c.frame([0.0; 2]);
        }
        c
    }

    fn frame(&mut self, x: Frame) -> Frame {
        match self {
            Comp::Engine(e) => e.frame(x),
            Comp::Reference(r) => r.frame([f64::from(x[0]), f64::from(x[1])]).map(|v| v as f32),
        }
    }

    /// The last frame's linear gain per band.
    fn gains(&self) -> [f64; 3] {
        match self {
            Comp::Engine(e) => e.gains(),
            Comp::Reference(r) => r.gains,
        }
    }

    fn run(&mut self, x: &[Frame]) -> Vec<Frame> {
        x.iter().map(|&f| self.frame(f)).collect()
    }
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

fn undb(x: f64) -> f64 {
    10f64.powf(x / 20.0)
}

fn sine(freq: f64, amp: f64, i: usize) -> f32 {
    (amp * (TAU * freq * i as f64 / FS).sin()) as f32
}

fn power(f: Frame) -> f64 {
    0.5 * (f64::from(f[0]).powi(2) + f64::from(f[1]).powi(2))
}

/// 5a: output/input gain, dB, of a steady tone at `level` dBFS peak, read from 3 s to 3.5 s.
fn static_gain(engine: bool, set: Set, freq: f64, level: f64) -> f64 {
    let mut c = Comp::new(engine, set);
    let (mut si, mut so) = (0.0, 0.0);
    for i in 0..7 * R / 2 {
        let x = sine(freq, undb(level), i);
        let y = c.frame([x, x]);
        if i >= 3 * R {
            si += f64::from(x).powi(2);
            so += power(y);
        }
    }
    10.0 * (so / si).log10()
}

/// 5b: a tone at -60 dBFS for 3 s, -10 for 2 s, -60 for 3 s. Answers the attack and release (ms to
/// 90 % of the band gain's move), the onset's output peak over the settled one (dB, first 100 ms), and
/// the band's settled gains at -60 and -10 (dB).
fn ballistics(engine: bool, set: Set, band: usize, freq: f64) -> [f64; 5] {
    let mut c = Comp::new(engine, set);
    let (on, off, end) = (3 * R, 5 * R, 8 * R);
    let mut g = Vec::with_capacity(end);
    let mut peak = Vec::with_capacity(end);
    for i in 0..end {
        let level = if (on..off).contains(&i) { -10.0 } else { -60.0 };
        let x = sine(freq, undb(level), i);
        let y = c.frame([x, x]);
        g.push(db(c.gains()[band]));
        peak.push(f64::from(y[0].abs().max(y[1].abs())));
    }
    let mean = |a: usize, b: usize| g[a..b].iter().sum::<f64>() / (b - a) as f64;
    let (lo, hi, back) = (mean(on - R / 2, on), mean(off - R / 2, off), mean(end - R / 2, end));
    let cross = |from: usize, a: f64, b: f64| {
        g[from..].iter().position(|&v| (v - a) / (b - a) >= 0.9).map_or(f64::NAN, |n| n as f64 / FS * 1e3)
    };
    let max = |a: usize, b: usize| peak[a..b].iter().copied().fold(0.0, f64::max);
    [cross(on, lo, hi), cross(off, hi, back), db(max(on, on + R / 10) / max(off - R / 2, off)), lo, hi]
}

struct Lcg(u32);

impl Lcg {
    /// Uniform in -1..1.
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        f64::from(self.0 as i32) / 2147483648.0
    }
}

/// 5e: output RMS, dBFS, of independent white noise at -80 dBFS RMS per channel (seconds 2–4).
fn hiss(comp: Option<(bool, Set)>) -> f64 {
    let mut c = comp.map(|(engine, set)| Comp::new(engine, set));
    let mut noise = Lcg(0x9e3779b9);
    let scale = undb(-80.0) * 3f64.sqrt();
    let (mut sum, mut n) = (0.0, 0.0);
    for i in 0..4 * R {
        let x = [(noise.next() * scale) as f32, (noise.next() * scale) as f32];
        let y = c.as_mut().map_or(x, |c| c.frame(x));
        if i >= 2 * R {
            sum += power(y);
            n += 1.0;
        }
    }
    10.0 * (sum / n).log10()
}

/// A 2nd-order section, transposed direct form II.
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    s: [f64; 2],
}

impl Biquad {
    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.s[0];
        self.s[0] = self.b[1] * x - self.a[0] * y + self.s[1];
        self.s[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Integrated loudness, LUFS: ITU-R BS.1770-4 K-weighting at 48 kHz, 400 ms blocks every 100 ms,
/// gated at -70 LUFS and 10 LU under the ungated mean.
fn loudness(x: &[Frame]) -> f64 {
    let mut z = vec![0.0; x.len()];
    for c in 0..2 {
        let mut shelf = Biquad {
            b: [1.53512485958697, -2.69169618940638, 1.19839281085285],
            a: [-1.69065929318241, 0.73248077421585],
            s: [0.0; 2],
        };
        let mut hp = Biquad { b: [1.0, -2.0, 1.0], a: [-1.99004745483398, 0.99007225036621], s: [0.0; 2] };
        for (z, f) in z.iter_mut().zip(x) {
            *z += hp.tick(shelf.tick(f64::from(f[c]))).powi(2);
        }
    }
    let (block, hop) = (2 * R / 5, R / 10);
    let blocks: Vec<f64> = (0..=x.len().saturating_sub(block) / hop)
        .map(|j| z[j * hop..j * hop + block].iter().sum::<f64>() / block as f64)
        .collect();
    let lufs = |p: f64| -0.691 + 10.0 * p.log10();
    let gated = |floor: f64| {
        let kept: Vec<f64> = blocks.iter().copied().filter(|&p| lufs(p) > floor).collect();
        kept.iter().sum::<f64>() / kept.len() as f64
    };
    let relative = lufs(gated(-70.0)) - 10.0;
    lufs(gated(relative.max(-70.0)))
}

/// 5c: one version's levels, dB.
struct Stats {
    lufs: f64,
    peak: f64,
    rms: f64,
    bands: [f64; 3],
}

fn stats(x: &[Frame]) -> Stats {
    let mut xo = [reference::Crossover::new(FS); 2];
    let (mut bands, mut sum, mut peak) = ([0.0; 3], 0.0, 0.0f64);
    for f in x {
        for (c, xo) in xo.iter_mut().enumerate() {
            let v = f64::from(f[c]);
            for (b, s) in bands.iter_mut().zip(xo.tick(v)) {
                *b += s * s;
            }
            sum += v * v;
            peak = peak.max(v.abs());
        }
    }
    let n = 2.0 * x.len() as f64;
    Stats {
        lufs: loudness(x),
        peak: db(peak),
        rms: 10.0 * (sum / n).log10(),
        bands: bands.map(|b| 10.0 * (b / n).log10()),
    }
}

/// 5d: engine against reference after the loudness match: the median and 95th percentile of the
/// absolute difference of their 50 ms RMS envelopes (frames where both are under -70 dBFS left out),
/// and the RMS of their difference relative to the reference, dB.
fn distance(e: &[Frame], r: &[Frame]) -> [f64; 3] {
    let env = |x: &[Frame]| -> Vec<f64> {
        x.chunks(R / 20).map(|c| 10.0 * (c.iter().map(|&f| power(f)).sum::<f64>() / c.len() as f64).log10()).collect()
    };
    let mut d: Vec<f64> = env(e)
        .into_iter()
        .zip(env(r))
        .filter(|&(a, b)| a > -70.0 || b > -70.0)
        .map(|(a, b)| (a - b).abs())
        .collect();
    d.sort_by(f64::total_cmp);
    let at = |q: f64| d.get(((d.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or(f64::NAN);
    let (mut diff, mut refp) = (0.0, 0.0);
    for (a, b) in e.iter().zip(r) {
        diff += power([a[0] - b[0], a[1] - b[1]]);
        refp += power(*b);
    }
    [at(0.5), at(0.95), 10.0 * (diff / refp).log10()]
}

/// The share of samples, %, past the ceiling's knee in the engine's output (on and settled, so the wet
/// path): the ceiling is the identity under its knee and monotonic over it, so these are the samples it
/// shaped.
fn ceiling_share(x: &[Frame]) -> f64 {
    let past = x.iter().flatten().filter(|v| f64::from(v.abs()) > CEILING_KNEE).count();
    100.0 * past as f64 / (2 * x.len()) as f64
}

fn read_wav(path: &Path) -> Result<Vec<Frame>, String> {
    let b = fs::read(path).map_err(|e| e.to_string())?;
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("not a RIFF WAVE file".into());
    }
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let (mut fmt, mut data) = (None, None);
    let mut i = 12;
    while i + 8 <= b.len() {
        let (size, body) = (u32_at(i + 4) as usize, i + 8);
        match &b[i..i + 4] {
            b"fmt " if size >= 16 => {
                // WAVE_FORMAT_EXTENSIBLE carries the real tag in its subformat GUID's first two bytes.
                let tag = match u16_at(body) {
                    0xFFFE if size >= 26 => u16_at(body + 24),
                    tag => tag,
                };
                fmt = Some((tag, u16_at(body + 2), u32_at(body + 4), u16_at(body + 14)));
            }
            // A file still being written may announce more data than it has.
            b"data" => data = Some(&b[body..(body + size).min(b.len())]),
            _ => {}
        }
        i = body + size + (size & 1);
    }
    let (tag, channels, rate, bits) = fmt.ok_or("no fmt chunk")?;
    let data = data.ok_or("no data chunk")?;
    if rate != RATE {
        return Err(format!("{rate} Hz; only 48000 Hz is read"));
    }
    if !(1..=2).contains(&channels) {
        return Err(format!("{channels} channels; only mono or stereo"));
    }
    let width = match (tag, bits) {
        (1, 16) => 2,
        (1, 24) => 3,
        (3, 32) => 4,
        _ => return Err(format!("format tag {tag} at {bits} bits; only PCM 16/24-bit or float 32-bit")),
    };
    let sample = |s: &[u8]| match width {
        2 => f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0,
        3 => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8388608.0,
        _ => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
    };
    let stereo = channels == 2;
    Ok(data
        .chunks_exact(width * usize::from(channels))
        .map(|f| {
            let l = sample(f);
            [l, if stereo { sample(&f[width..]) } else { l }]
        })
        .collect())
}

/// 24-bit PCM stereo.
fn write_wav(path: &Path, x: &[Frame]) -> io::Result<()> {
    let mut w = BufWriter::new(File::create(path)?);
    let bytes = 6 * x.len() as u32;
    w.write_all(b"RIFF")?;
    w.write_all(&(36 + bytes).to_le_bytes())?;
    w.write_all(b"WAVEfmt ")?;
    w.write_all(&16u32.to_le_bytes())?;
    w.write_all(&1u16.to_le_bytes())?; // integer PCM, stereo
    w.write_all(&2u16.to_le_bytes())?;
    w.write_all(&RATE.to_le_bytes())?;
    w.write_all(&(RATE * 6).to_le_bytes())?;
    w.write_all(&6u16.to_le_bytes())?;
    w.write_all(&24u16.to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&bytes.to_le_bytes())?;
    for f in x {
        for &v in f {
            let pcm = (f64::from(v) * 8388608.0).round().clamp(-8388608.0, 8388607.0) as i32;
            w.write_all(&pcm.to_le_bytes()[..3])?;
        }
    }
    w.flush()
}

/// The built-in clip's mix bus and its noise source.
struct Mix {
    l: Vec<f64>,
    r: Vec<f64>,
    noise: Lcg,
}

impl Mix {
    /// Add `voice(t, noise)` for `len` seconds from `at`, `gains` to the left and right.
    fn add(&mut self, at: f64, len: f64, gains: (f64, f64), mut voice: impl FnMut(f64, &mut Lcg) -> f64) {
        let start = (at * FS) as usize;
        let end = (start + (len * FS) as usize).min(self.l.len());
        for (i, (l, r)) in self.l[start..end].iter_mut().zip(&mut self.r[start..end]).enumerate() {
            let v = voice(i as f64 / FS, &mut self.noise);
            *l += gains.0 * v;
            *r += gains.1 * v;
        }
    }

    fn kick(&mut self, at: f64, vel: f64) {
        let mut phase = 0.0;
        self.add(at, 0.5, (vel, vel), move |t, _| {
            phase += TAU * (45.0 + 80.0 * (-t / 0.035).exp()) / FS;
            (t / 0.001).min(1.0) * (-t / 0.2).exp() * phase.sin()
        });
        self.add(at, 0.004, (0.3 * vel, 0.3 * vel), |t, n| n.next() * (1.0 - t / 0.004));
    }

    fn snare(&mut self, at: f64, vel: f64) {
        let mut phase = 0.0;
        self.add(at, 0.25, (0.5 * vel, 0.5 * vel), move |t, _| {
            phase += TAU * 185.0 / FS;
            (-t / 0.05).exp() * phase.sin()
        });
        let mut prev = 0.0;
        self.add(at, 0.3, (0.27 * vel, 0.3 * vel), move |t, n| {
            let w = n.next();
            let hp = w - prev;
            prev = w;
            hp * (-t / 0.1).exp()
        });
    }

    fn hat(&mut self, at: f64, vel: f64, decay: f64) {
        let (mut p1, mut p2) = (0.0, 0.0);
        self.add(at, 5.0 * decay, (0.3 * vel, 0.5 * vel), move |t, n| {
            let w = n.next();
            let d1 = w - p1;
            let d2 = d1 - p2;
            (p1, p2) = (w, d1);
            d2 * (-t / decay).exp()
        });
    }

    /// A band-limited (polyBLEP) saw through a one-pole lowpass at `cutoff`, decaying with `decay`.
    fn saw(&mut self, at: f64, len: f64, note: f64, gains: (f64, f64), cutoff: f64, decay: f64) {
        let dt = 440.0 * 2f64.powf((note - 69.0) / 12.0) / FS;
        let a = 1.0 - (-TAU * cutoff / FS).exp();
        let (mut phase, mut lp) = (0.0, 0.0);
        self.add(at, len, gains, move |t, _| {
            phase = (phase + dt) % 1.0;
            let blep = if phase < dt {
                let x = phase / dt;
                2.0 * x - x * x - 1.0
            } else if phase > 1.0 - dt {
                let x = (phase - 1.0) / dt;
                x * x + 2.0 * x + 1.0
            } else {
                0.0
            };
            lp += a * (2.0 * phase - 1.0 - blep - lp);
            (t / 0.004).min(1.0) * (-t / decay).exp() * ((len - t) / 0.02).min(1.0) * lp
        });
    }

    /// A chord of two detuned saws per note, one to each side.
    fn stab(&mut self, at: f64, len: f64, notes: [f64; 3], vel: f64, decay: f64) {
        for n in notes {
            self.saw(at, len, n - 0.07, (0.16 * vel, 0.04 * vel), 2500.0, decay);
            self.saw(at, len, n + 0.07, (0.04 * vel, 0.16 * vel), 2500.0, decay);
        }
    }
}

/// The built-in clip: 8 s at 120 BPM in A minor. Three full bars (kick, snare, hats, a saw bass, saw
/// chord stabs) around a quiet breakdown (soft hats, a long soft chord, a snare roll rising into the
/// last bar). Peak at -3 dBFS; deterministic.
fn builtin_beat() -> Vec<Frame> {
    let mut m = Mix { l: vec![0.0; 8 * R], r: vec![0.0; 8 * R], noise: Lcg(0x2545f491) };
    let beat = 0.5;
    let chords = [[57.0, 60.0, 64.0], [53.0, 57.0, 60.0], [57.0, 60.0, 64.0], [55.0, 59.0, 62.0]];
    let roots = [33.0, 29.0, 33.0, 31.0];
    for bar in 0..4 {
        let t0 = bar as f64 * 4.0 * beat;
        if bar == 2 {
            for s in 0..16 {
                m.hat(t0 + s as f64 * beat / 4.0, if s % 4 == 0 { 0.1 } else { 0.06 }, 0.02);
            }
            m.stab(t0, 3.0 * beat, chords[bar], 0.25, 0.9);
            m.saw(t0, 2.0 * beat, roots[bar], (0.12, 0.12), 300.0, 0.8);
            for s in 0..8 {
                m.snare(t0 + 2.0 * beat + s as f64 * beat / 4.0, 0.1 + 0.1 * s as f64);
            }
            continue;
        }
        let accent = if bar == 3 { 1.0 } else { 0.85 };
        for (b, v) in [1.0, 0.8, 0.92, 0.8].into_iter().enumerate() {
            m.kick(t0 + b as f64 * beat, accent * v);
        }
        for b in [1.0, 3.0] {
            m.snare(t0 + b * beat, accent * 0.9);
        }
        for e in 0..8 {
            let t = t0 + e as f64 * beat / 2.0;
            m.hat(t, if e % 2 == 1 { 0.35 } else { 0.2 }, if e == 7 { 0.12 } else { 0.03 });
            let step = [0.0, 0.0, 12.0, 0.0, 0.0, 7.0, 12.0, 0.0][e];
            let v = 0.35 * accent * if e % 2 == 0 { 1.0 } else { 0.65 };
            m.saw(t, 0.22, roots[bar] + step, (v, v), 500.0, 0.4);
        }
        for e in [1.0, 3.0, 6.0] {
            m.stab(t0 + e * beat / 2.0, 0.3, chords[bar], accent, 0.15);
        }
    }
    let peak = m.l.iter().chain(&m.r).fold(0.0f64, |p, v| p.max(v.abs()));
    let scale = undb(-3.0) / peak;
    m.l.iter().zip(&m.r).map(|(l, r)| [(l * scale) as f32, (r * scale) as f32]).collect()
}

fn json_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Print a line and keep it for `measure.txt`.
macro_rules! say {
    ($rep:expr, $($t:tt)*) => {{
        let line = format!($($t)*);
        println!("{line}");
        writeln!($rep, "{line}").unwrap();
    }};
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let (mut out, mut input) = (None, None);
    while let Some(a) = args.next() {
        if a == "--in" {
            input = args.next();
        } else {
            out = Some(a);
        }
    }
    let out = out.ok_or("pass the output directory (and optionally --in <dir of 48 kHz WAVs>)")?;
    let out = Path::new(&out);
    let clips_dir = out.join("clips");
    fs::create_dir_all(&clips_dir)?;
    let mut rep = String::new();

    for line in reference::self_check() {
        say!(rep, "{line}");
    }

    let mut clips = vec![("builtin_beat".to_string(), builtin_beat())];
    match &input {
        Some(dir) => match fs::read_dir(dir) {
            Ok(entries) => {
                let mut paths: Vec<_> = entries
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")))
                    .collect();
                paths.sort();
                for p in paths {
                    let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    match read_wav(&p) {
                        Ok(x) if x.len() < R => println!("skipped {}: shorter than 1 s", p.display()),
                        Ok(x) => clips.push((name, x)),
                        Err(why) => println!("skipped {}: {why}", p.display()),
                    }
                }
            }
            Err(e) => println!("no inputs read from {}: {e}", Path::new(dir).display()),
        },
        None => println!("no --in: the built-in clip only"),
    }
    say!(rep, "clips: {}", clips.iter().map(|(n, x)| format!("{n} ({:.1} s)", x.len() as f64 / FS)).collect::<Vec<_>>().join(", "));
    say!(rep, "settings: engine DEPTH 0.5|1, TIME 0.5, UP 1, DOWN 1; reference depth 0.5|1, time 1, upward 1, downward 1");

    // 5a and 5b: one thread per (setting, kind, band).
    let jobs: Vec<(usize, usize, usize)> =
        (0..2).flat_map(|s| (0..2).flat_map(move |k| (0..3).map(move |b| (s, k, b)))).collect();
    let levels: Vec<f64> = (0..16).map(|i| 0.0 - 6.0 * f64::from(i)).collect();
    let (curves, balls): (Vec<Vec<f64>>, Vec<[f64; 5]>) = thread::scope(|sc| {
        let handles: Vec<_> = jobs
            .iter()
            .map(|&(s, k, b)| {
                let levels = &levels;
                sc.spawn(move || {
                    let (engine, set, freq) = (KINDS[k].0, SETS[s], TONES[b].1);
                    let curve = levels.iter().map(|&l| static_gain(engine, set, freq, l)).collect();
                    (curve, ballistics(engine, set, b, freq))
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).unzip()
    });
    let at = |s: usize, k: usize, b: usize| jobs.iter().position(|&j| j == (s, k, b)).unwrap();

    say!(rep, "\n5a. Static curves: output/input gain, dB, steady tone (read 3.0-3.5 s); E = engine, R = reference");
    for (s, set) in SETS.iter().enumerate() {
        say!(rep, "{}  {:>18} {:>18} {:>18}", set.tag, TONES[0].0, TONES[1].0, TONES[2].0);
        say!(rep, "dBFS pk {:>9}{:>9}{:>9}{:>9}{:>9}{:>9}", "E", "R", "E", "R", "E", "R");
        for (i, l) in levels.iter().enumerate() {
            let mut row = format!("{l:>7.0}");
            for b in 0..3 {
                for k in 0..2 {
                    write!(row, "{:>9.2}", curves[at(s, k, b)][i])?;
                }
            }
            say!(rep, "{row}");
        }
    }

    say!(rep, "\n5b. Ballistics: tone -60 -> -10 -> -60 dBFS; ms for the band's gain to cover 90 % of its move; onset peak over settled peak");
    say!(rep, "{:<5} {:<11} {:<9} {:>9} {:>9} {:>9} {:>9} {:>9}", "set", "band", "kind", "attack", "release", "overshoot", "gain@-60", "gain@-10");
    for (s, set) in SETS.iter().enumerate() {
        for (b, tone) in TONES.iter().enumerate() {
            for (k, kind) in KINDS.iter().enumerate() {
                let [a, r, o, lo, hi] = balls[at(s, k, b)];
                say!(rep, "{:<5} {:<11} {:<9} {a:>7.1}ms {r:>7.1}ms {o:>7.2}dB {lo:>7.2}dB {hi:>7.2}dB", set.tag, tone.0, kind.1);
            }
        }
    }

    say!(rep, "\n5e. Hiss: white noise at -80 dBFS RMS in; output RMS, dBFS (seconds 2-4)");
    say!(rep, "dry {:.2}", hiss(None));
    for set in SETS {
        say!(rep, "{}: engine {:.2}  reference {:.2}", set.tag, hiss(Some((true, set))), hiss(Some((false, set))));
    }

    say!(rep, "\n5c. Per clip and version, before the loudness match: LUFS, sample peak dBFS, crest dB, band RMS (low/mid/high, LR4 88.3 Hz / 2.5 kHz): dry in dBFS, the rest in dB against dry");
    let mut d_rows = vec![];
    let mut index = vec![];
    for (clip, x) in &clips {
        let mut versions: Vec<(String, Option<Set>, Vec<Frame>)> = vec![("dry".into(), None, x.clone())];
        let processed: Vec<_> = thread::scope(|sc| {
            let handles: Vec<_> = KINDS
                .iter()
                .flat_map(|&(engine, kind)| SETS.iter().map(move |&set| (engine, kind, set)))
                .map(|(engine, kind, set)| sc.spawn(move || (kind.to_string(), Some(set), Comp::new(engine, set).run(x))))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        versions.extend(processed);
        let st: Vec<Stats> = versions.iter().map(|v| stats(&v.2)).collect();
        say!(rep, "{clip} ({:.1} s)", x.len() as f64 / FS);
        say!(rep, "  {:<15} {:>7} {:>7} {:>6} {:>7} {:>7} {:>7}", "version", "LUFS", "peak", "crest", "low", "mid", "high");
        for (v, s) in versions.iter().zip(&st) {
            let name = v.1.map_or(v.0.clone(), |set| format!("{}_{}", v.0, set.tag));
            let dry = if v.1.is_some() { st[0].bands } else { [0.0; 3] };
            let bands: [f64; 3] = std::array::from_fn(|b| s.bands[b] - dry[b]);
            say!(rep, "  {name:<15} {:>7.2} {:>7.2} {:>6.2} {:>7.2} {:>7.2} {:>7.2}", s.lufs, s.peak, s.peak - s.rms, bands[0], bands[1], bands[2]);
        }
        // 4: one loudness for every version, as loud as the version with the least headroom allows.
        let target = st.iter().map(|s| s.lufs + (-1.0 - s.peak)).fold(f64::INFINITY, f64::min);
        let mut matched = vec![];
        for (v, s) in versions.iter().zip(&st) {
            let gain = target - s.lufs;
            let y: Vec<Frame> = v.2.iter().map(|f| f.map(|s| (f64::from(s) * undb(gain)) as f32)).collect();
            let file = match v.1 {
                Some(set) => format!("{clip}__{}_{}.wav", v.0, set.tag),
                None => format!("{clip}__{}.wav", v.0),
            };
            write_wav(&clips_dir.join(&file), &y)?;
            index.push(format!(
                "  {{\"clip\": {}, \"version\": \"{}\", \"setting\": {}, \"file\": {}, \"seconds\": {:.3}, \"gain_db\": {:.2}, \"loudness_lufs\": {:.2}}}",
                json_str(clip),
                v.0,
                v.1.map_or("null".into(), |set| format!("\"{}\"", set.tag)),
                json_str(&file),
                x.len() as f64 / FS,
                gain,
                s.lufs
            ));
            matched.push(y);
        }
        say!(rep, "  matched at {target:.2} LUFS");
        // versions: dry, engine d50, engine d100, reference d50, reference d100.
        for (s, set) in SETS.iter().enumerate() {
            let [median, p95, diff] = distance(&matched[1 + s], &matched[3 + s]);
            let ceil = ceiling_share(&versions[1 + s].2);
            d_rows.push(format!("{clip:<28} {:<5} {median:>8.2} {p95:>8.2} {diff:>10.2} {ceil:>9.4}", set.tag));
        }
    }

    say!(rep, "\n5d. Engine against reference after the loudness match: |50 ms RMS envelope difference| dB (median, p95), RMS(engine - reference) relative to reference, dB; the share of the engine's wet samples (before the match) past the ceiling's knee (-3 dBFS), %");
    say!(rep, "{:<28} {:<5} {:>8} {:>8} {:>10} {:>9}", "clip", "set", "median", "p95", "diff rms", "ceiling %");
    for row in d_rows {
        say!(rep, "{row}");
    }

    fs::write(clips_dir.join("index.json"), format!("[\n{}\n]\n", index.join(",\n")))?;
    fs::write(out.join("measure.txt"), rep)?;
    println!("\nwrote {} files to {} and measure.txt", index.len(), clips_dir.display());
    Ok(())
}
