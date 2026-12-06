//! The amp's delay and reverb at their seam, each test something a player would hear: the dry left
//! alone, echoes on time and fading darker, bounded feedback, a decay that follows the size knob with
//! no ringing mode, a wide wet that keeps its mono sum, no clicks from the switches or the time knob,
//! and no audio-thread allocation. 48 kHz unless a test says otherwise.

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use lf_engine::dsp::ambience::{Ambience, AmbienceParams};
use rustfft::{num_complex::Complex, FftPlanner};
use std::f64::consts::{PI, TAU};

// Debug builds count allocations inside `assert_no_alloc` (the `warn_debug` feature); release does not
// check.
#[cfg(debug_assertions)]
#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

fn violations() -> u32 {
    #[cfg(debug_assertions)]
    return assert_no_alloc::violation_count();
    #[cfg(not(debug_assertions))]
    0
}

const RATE: usize = 48000;

fn unit_at(p: AmbienceParams, rate: usize) -> Ambience {
    let mut a = Ambience::new(rate as u32);
    a.set_params(&p);
    a.reset();
    a
}

fn unit(p: AmbienceParams) -> Ambience {
    unit_at(p, RATE)
}

fn delay_only(ms: f32, feedback: f32, mix: f32) -> AmbienceParams {
    AmbienceParams {
        delay_on: true,
        delay_ms: ms,
        delay_feedback: feedback,
        delay_mix: mix,
        ..Default::default()
    }
}

fn reverb_only(size: f32, mix: f32) -> AmbienceParams {
    AmbienceParams {
        reverb_on: true,
        reverb_size: size,
        reverb_mix: mix,
        ..Default::default()
    }
}

fn render(a: &mut Ambience, input: &[f32], block: usize) -> (Vec<f32>, Vec<f32>) {
    let mut left = vec![0.0; input.len()];
    let mut right = left.clone();
    for ((x, l), r) in input.chunks(block).zip(left.chunks_mut(block)).zip(right.chunks_mut(block)) {
        a.process(x, [l, r]);
    }
    (left, right)
}

fn noise(n: usize, seed: u32) -> Vec<f32> {
    let mut s = seed;
    (0..n)
        .map(|_| {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            (s as i32) as f32 / 2147483648.0
        })
        .collect()
}

fn impulse(n: usize) -> Vec<f32> {
    let mut x = vec![0.0; n];
    x[0] = 1.0;
    x
}

fn wet(out: &[f32], dry: &[f32]) -> Vec<f64> {
    out.iter().zip(dry).map(|(&o, &d)| f64::from(o) - f64::from(d)).collect()
}

fn energy(x: &[f64]) -> f64 {
    x.iter().map(|v| v * v).sum()
}

fn power_spectrum(x: &[f64], size: usize) -> Vec<f64> {
    let mut data: Vec<_> = (0..size).map(|i| Complex::new(x.get(i).copied().unwrap_or(0.0), 0.0)).collect();
    FftPlanner::new().plan_fft_forward(size).process(&mut data);
    data[..=size / 2].iter().map(|z| z.norm_sqr()).collect()
}

fn centroid(x: &[f64]) -> f64 {
    let size = x.len().next_power_of_two() * 2;
    let p = power_spectrum(x, size);
    let hz = |k: usize| k as f64 * RATE as f64 / size as f64;
    p.iter().enumerate().map(|(k, &v)| hz(k) * v).sum::<f64>() / p.iter().sum::<f64>()
}

#[test]
fn both_off_is_the_dry_bit_for_bit() {
    let mut special = noise(20000, 5);
    for (i, v) in [f32::NAN, f32::INFINITY, -0.0, f32::MIN_POSITIVE / 8.0, f32::MAX, 1e-30].into_iter().enumerate() {
        special[100 + 37 * i] = v;
    }
    for rate in [16000, 44100, 48000, 192000] {
        for block in [1, 64, 333, 4096] {
            let mut a = unit_at(AmbienceParams::default(), rate);
            let (l, r) = render(&mut a, &special, block);
            for (k, ((&x, &l), &r)) in special.iter().zip(&l).zip(&r).enumerate() {
                assert!(x.to_bits() == l.to_bits() && x.to_bits() == r.to_bits(), "{rate} Hz frame {k}");
            }
        }
    }
    // Switched on, played, switched off: once the fades end the dry is exact again.
    let mut a = unit(AmbienceParams::default());
    a.set_params(&AmbienceParams {
        delay_on: true,
        reverb_on: true,
        ..Default::default()
    });
    render(&mut a, &noise(RATE, 9), 64);
    a.set_params(&AmbienceParams::default());
    render(&mut a, &noise(RATE / 20, 10), 64);
    let x = noise(RATE, 11);
    let (l, r) = render(&mut a, &x, 64);
    assert!(x.iter().zip(&l).zip(&r).all(|((x, l), r)| x.to_bits() == l.to_bits() && x.to_bits() == r.to_bits()));
}

#[test]
fn process_never_allocates() {
    for rate in [16000, 48000, 192000] {
        let mut a = Ambience::new(rate);
        let x = noise(4096, 3);
        let mut left = vec![0.0; 4096];
        let mut right = left.clone();
        let before = violations();
        for (step, size) in [1usize, 7, 64, 480, 4096, 64, 64, 128, 31, 2048, 64, 64].into_iter().cycle().take(400).enumerate() {
            let p = AmbienceParams {
                delay_on: step % 50 < 40,
                delay_ms: 60.0 + (step * 37 % 1141) as f32,
                delay_feedback: (step % 11) as f32,
                delay_mix: 10.0,
                reverb_on: step % 70 < 55,
                reverb_size: (step % 13) as f32 * 0.8,
                reverb_mix: 10.0,
            };
            assert_no_alloc(|| {
                a.set_params(&p);
                a.process(&x[..size], [&mut left[..size], &mut right[..size]]);
            });
        }
        assert_eq!(violations(), before, "{rate} Hz allocated in process");
    }
}

#[test]
fn echoes_land_on_time_each_quieter_and_darker() {
    let ms = 250.0;
    let period = (ms as f64 * 1e-3 * RATE as f64) as usize;
    let x = impulse(period * 6);
    let mut a = unit(delay_only(ms, 6.0, 10.0));
    let (l, r) = render(&mut a, &x, 64);
    let mono: Vec<f64> = l.iter().zip(&r).zip(&x).map(|((&l, &r), &x)| 0.5 * (f64::from(l) + f64::from(r)) - f64::from(x)).collect();
    // Nothing before the first echo.
    assert!(mono[..period - 48].iter().all(|v| v.abs() < 1e-9));
    let mut last = (f64::INFINITY, f64::INFINITY);
    for n in 1..=5 {
        let window = &mono[n * period - period / 2..n * period + period / 2];
        let e = energy(window);
        let at = window.iter().enumerate().map(|(i, v)| i as f64 * v * v).sum::<f64>() / e;
        let error_ms = (at - (period / 2) as f64) / RATE as f64 * 1e3;
        let c = centroid(window);
        println!("echo {n}: {error_ms:+.3} ms, {:.1} dB, centroid {c:.0} Hz", 10.0 * e.log10());
        // The filters' group delay and the wow, well under a timing a player could feel.
        assert!(error_ms.abs() < 1.0, "echo {n} lands {error_ms} ms off");
        assert!(e < last.0 * 0.8 && c < last.1, "echo {n} is not quieter and darker");
        last = (e, c);
    }
}

#[test]
fn full_feedback_stays_bounded() {
    let seconds = 30;
    let n = seconds * RATE;
    let hiss = noise(n, 21);
    let x: Vec<f32> = (0..n).map(|i| if i % 436 < 218 { 0.9 } else { -0.9 } + 0.1 * hiss[i]).collect();
    for ms in [60.0, 1200.0] {
        let mut a = unit(AmbienceParams {
            delay_on: true,
            delay_ms: ms,
            delay_feedback: 10.0,
            delay_mix: 10.0,
            reverb_on: true,
            reverb_size: 10.0,
            reverb_mix: 10.0,
        });
        let (l, r) = render(&mut a, &x, 64);
        let peak = |from: usize, to: usize| l[from * RATE..to * RATE].iter().chain(&r[from * RATE..to * RATE]).fold(0.0f32, |m, &v| m.max(v.abs()));
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        let (middle, end) = (peak(15, 20), peak(25, 30));
        println!("{ms} ms: peak 15-20 s {middle:.2}, 25-30 s {end:.2}");
        assert!(end < 12.0, "{ms} ms peaks at {end}");
        assert!(end < middle * 1.25, "{ms} ms keeps growing: {middle} then {end}");
    }
}

// The mid band, a Hann taper from 250 Hz to 1.6 kHz (smooth, so the filter itself rings only for
// milliseconds), where a reverb's decay time is specified: the highs die faster on purpose, and the wet
// has no lows.
fn mid_band(x: &[f64]) -> Vec<f64> {
    let size = x.len().next_power_of_two();
    let mut data: Vec<_> = (0..size).map(|i| Complex::new(x.get(i).copied().unwrap_or(0.0), 0.0)).collect();
    let mut planner = FftPlanner::new();
    planner.plan_fft_forward(size).process(&mut data);
    let hz = RATE as f64 / size as f64;
    for (k, z) in data.iter_mut().enumerate() {
        let f = k.min(size - k) as f64 * hz;
        let w = if (250.0..=1600.0).contains(&f) { (PI * (f - 250.0) / 1350.0).sin().powi(2) } else { 0.0 };
        *z *= w;
    }
    planner.plan_fft_inverse(size).process(&mut data);
    data[..x.len()].iter().map(|z| z.re / size as f64).collect()
}

// RT60 from the Schroeder integral of an impulse's mid-band wet, by the T30 slope (−5 to −35 dB).
fn rt60(l: &[f64], r: &[f64]) -> f64 {
    let (l, r) = (mid_band(l), mid_band(r));
    let mut tail: Vec<f64> = l.iter().zip(&r).map(|(a, b)| a * a + b * b).collect();
    let mut acc = 0.0;
    for v in tail.iter_mut().rev() {
        acc += *v;
        *v = acc;
    }
    let total = tail[0];
    let cross = |db: f64| tail.iter().position(|&v| 10.0 * (v / total).log10() < db).unwrap() as f64;
    2.0 * (cross(-35.0) - cross(-5.0)) / RATE as f64
}

// The tail's spectrum against its own envelope: Welch over Hann segments, each scaled to unit power
// so the decay does not weight the early ones, then each bin over the median of the bins within a
// third of an octave. Returns the largest excess in dB between 150 Hz and 4 kHz.
fn ringing(x: &[f64]) -> f64 {
    let size = 4096;
    let hann: Vec<f64> = (0..size).map(|i| 0.5 - 0.5 * (TAU * i as f64 / size as f64).cos()).collect();
    let mut psd = vec![0.0; size / 2 + 1];
    let mut start = 0;
    while start + size <= x.len() {
        let seg: Vec<f64> = x[start..start + size].iter().zip(&hann).map(|(a, w)| a * w).collect();
        let p = power_spectrum(&seg, size);
        let total: f64 = p.iter().sum();
        for (acc, v) in psd.iter_mut().zip(p) {
            *acc += v / total;
        }
        start += size / 2;
    }
    let hz = RATE as f64 / size as f64;
    let mut worst: f64 = 0.0;
    for k in (150.0 / hz) as usize..(4000.0 / hz) as usize {
        let (lo, hi) = ((k as f64 / 2f64.powf(1.0 / 6.0)) as usize, (k as f64 * 2f64.powf(1.0 / 6.0)).ceil() as usize);
        let mut band = psd[lo..=hi].to_vec();
        band.sort_by(f64::total_cmp);
        worst = worst.max(psd[k] / band[band.len() / 2]);
    }
    10.0 * worst.log10()
}

#[test]
fn reverb_decay_follows_size_with_no_ringing_mode() {
    for (size, want) in [(0.0, 0.4), (2.5, 0.8), (5.0, 1.6), (7.5, 3.1), (10.0, 6.0)] {
        let n = ((want * 2.5 + 1.0) * RATE as f64) as usize;
        let x = impulse(n);
        let mut a = unit(reverb_only(size, 10.0));
        let (l, r) = render(&mut a, &x, 64);
        let (wl, wr) = (wet(&l, &x), wet(&r, &x));
        let t = rt60(&wl, &wr);
        println!("size {size}: RT60 {t:.2} s (want {want})");
        assert!((t / want - 1.0).abs() < 0.2, "size {size} decays in {t} s, not about {want} s");
        // Ringing is a long tail's fault: no mode outlasts a short decay, and a tail under a second
        // is too few segments for the statistic.
        if want < 1.0 {
            continue;
        }
        // The late tail: from 150 ms to about two thirds of the decay (−40 dB). A dense tail's bins
        // scatter, Welch-averaged over 20 or more segments, to about +4 dB at the worst of the ~330
        // bins; a metallic mode stands 10 dB and more above its neighbours.
        let late = (0.15 * RATE as f64) as usize..((0.15 + want * 0.6) * RATE as f64) as usize;
        let ring = ringing(&wl[late.clone()]).max(ringing(&wr[late]));
        println!("  worst bin {ring:.1} dB over its third-octave median");
        assert!(ring < 6.0, "size {size} rings: a bin {ring} dB over its neighbours");
    }
}

#[test]
fn wet_sides_decorrelate_and_the_mono_sum_keeps_the_dry() {
    let x = noise(4 * RATE, 7);
    let mut a = unit(reverb_only(5.0, 10.0));
    let (l, r) = render(&mut a, &x, 64);
    let skip = RATE / 10;
    let (wl, wr) = (wet(&l[skip..], &x[skip..]), wet(&r[skip..], &x[skip..]));
    let rho = wl.iter().zip(&wr).map(|(a, b)| a * b).sum::<f64>() / (energy(&wl) * energy(&wr)).sqrt();
    println!("reverb wet L/R correlation {rho:.3}");
    assert!(rho.abs() < 0.25, "the reverb's sides correlate at {rho}");

    // Both effects as loud as the dry: in mono no third-octave band loses level against the dry.
    let mut a = unit(AmbienceParams {
        delay_on: true,
        delay_mix: 10.0,
        reverb_on: true,
        reverb_mix: 10.0,
        ..Default::default()
    });
    let (l, r) = render(&mut a, &x, 64);
    let mono: Vec<f64> = l.iter().zip(&r).map(|(&l, &r)| 0.5 * (f64::from(l) + f64::from(r))).collect();
    let dry: Vec<f64> = x.iter().map(|&v| f64::from(v)).collect();
    let size = mono.len().next_power_of_two();
    let (pm, pd) = (power_spectrum(&mono, size), power_spectrum(&dry, size));
    let hz = RATE as f64 / size as f64;
    let mut f = 100.0;
    let mut worst = f64::INFINITY;
    while f < 8000.0 {
        let band = (f / hz) as usize..(f * 2f64.powf(1.0 / 3.0) / hz) as usize;
        let ratio = pm[band.clone()].iter().sum::<f64>() / pd[band].iter().sum::<f64>();
        worst = worst.min(10.0 * ratio.log10());
        f *= 2f64.powf(1.0 / 3.0);
    }
    println!("mono sum against the dry, worst third octave {worst:+.2} dB");
    assert!(worst > -0.5, "the mono sum loses {worst} dB in a band");
}

#[test]
fn switches_and_time_jumps_do_not_click() {
    let seconds = 5;
    let amp = 0.3;
    let hz = 330.0;
    let x: Vec<f32> = (0..seconds * RATE).map(|i| (amp * (TAU * hz * i as f64 / RATE as f64).sin()) as f32).collect();
    let mut p = AmbienceParams::default();
    let mut a = unit(p);
    let mut left = vec![0.0; x.len()];
    let mut right = left.clone();
    for (b, ((x, l), r)) in x.chunks(64).zip(left.chunks_mut(64)).zip(right.chunks_mut(64)).enumerate() {
        match b * 64 * 10 / RATE {
            5 => p.delay_on = true,
            10 => p.reverb_on = true,
            15 => p.delay_ms = 900.0,
            20 => p.delay_ms = 75.0,
            25 => p.delay_on = false,
            30 => p.reverb_on = false,
            35 => (p.delay_on, p.reverb_on) = (true, true),
            40 => p.delay_ms = 1200.0,
            _ => {}
        }
        a.set_params(&p);
        a.process(x, [l, r]);
    }
    // The fourth difference passes a step at up to 6 times its size and the 330 Hz tone at
    // (2 sin(ω/2))⁴ ≈ 3.5e-6 of its level. The wet stays near 330 Hz, so its share is as small.
    let tone = amp * (2.0 * (PI * hz / RATE as f64).sin()).powi(4);
    for out in [&left, &right] {
        let o: Vec<f64> = out.iter().map(|&v| f64::from(v)).collect();
        let worst = (RATE / 4..o.len()).map(|n| (o[n] - 4.0 * o[n - 1] + 6.0 * o[n - 2] - 4.0 * o[n - 3] + o[n - 4]).abs()).fold(0.0, f64::max);
        println!("worst fourth difference {worst:.2e}, the dry tone's {tone:.2e}");
        // A step of s shows as at least 3 s here: 2e-5 catches any step above about −100 dBFS.
        assert!(worst < 2e-5, "a switch or the time knob clicks: {worst}");
    }
}

#[test]
fn extreme_input_leaves_it_finite_and_reset_silences_it() {
    let p = AmbienceParams {
        delay_on: true,
        delay_ms: 60.0,
        delay_feedback: 10.0,
        delay_mix: 10.0,
        reverb_on: true,
        reverb_size: 10.0,
        reverb_mix: 10.0,
    };
    let mut a = unit(p);
    let burst: Vec<f32> = (0..RATE / 10).map(|i| [f32::MAX, f32::MIN, f32::INFINITY, f32::NAN, 1e30, -1e30, f32::NEG_INFINITY][i % 7]).collect();
    render(&mut a, &burst, 64);
    let x: Vec<f32> = (0..3 * RATE).map(|i| (0.3 * (TAU * 220.0 * i as f64 / RATE as f64).sin()) as f32).collect();
    let (l, r) = render(&mut a, &x, 64);
    let peak = l.iter().chain(&r).fold(0.0f32, |m, &v| m.max(v.abs()));
    println!("peak after the burst {peak:.2}");
    assert!(l.iter().chain(&r).all(|v| v.is_finite()) && peak < 16.0, "peak {peak}");
    a.reset();
    let (l, r) = render(&mut a, &vec![0.0; RATE], 64);
    assert!(l.iter().chain(&r).all(|&v| v == 0.0), "reset left a tail");
}
