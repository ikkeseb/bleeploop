//! Amp measurements at its plugin seam. Distortion and alias measurements use coherent records at 48 kHz.
mod common;

use assert_no_alloc::assert_no_alloc;
use lf_engine::dsp::amp::{Amp, AmpParams};
use rustfft::{num_complex::Complex, FftPlanner};
use std::{f64::consts::TAU, hint::black_box, time::Instant};

const RATE: usize = 48000;

fn panel(gain: f32, cab: bool) -> AmpParams {
    AmpParams {
        gain,
        cab,
        ..Default::default()
    }
}

fn amp(p: AmpParams) -> Amp {
    amp_at(p, RATE)
}

fn amp_at(p: AmpParams, rate: usize) -> Amp {
    let mut amp = Amp::new(rate as u32);
    amp.set_params(&p);
    amp.reset();
    amp
}

fn render(amp: &mut Amp, input: &[f32]) -> Vec<f32> {
    let mut left = vec![0.0; input.len()];
    let mut right = left.clone();
    amp.process([input, input], [&mut left, &mut right]);
    assert_eq!(left, right);
    left
}

fn sine(i: usize, hz: f64) -> f32 {
    (TAU * hz * i as f64 / RATE as f64).sin() as f32
}
fn db(x: f64) -> f64 {
    20.0 * x.log10()
}
fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

fn spectrum(x: &[f32]) -> Vec<f64> {
    let mut data: Vec<_> = x.iter().map(|&v| Complex::new(f64::from(v), 0.0)).collect();
    FftPlanner::new().plan_fft_forward(x.len()).process(&mut data);
    data[..=x.len() / 2].iter().map(|z| z.norm()).collect()
}

#[test]
fn arbitrary_blocks_are_finite_and_allocation_free() {
    let mut peak = 0.0f32;
    for rate in [44100, 48000, 96000] {
        let mut amp = Amp::new(rate);
        let mut seed = 731u32;
        for size in [0, 1, 32, 64, 127, 128, 480, 4096, 10000] {
            let mut left = vec![0.0; size];
            let mut right = left.clone();
            for kind in 0..5 {
                let input: Vec<_> = (0..size)
                    .map(|i| match kind {
                        0 | 4 => 0.0,
                        1 => {
                            if i % 234 < 117 {
                                1.0
                            } else {
                                -1.0
                            }
                        }
                        2 => {
                            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                            (seed as i32) as f32 / 2147483648.0
                        }
                        _ => [f32::MAX, f32::MIN, f32::INFINITY, f32::NAN, 0.25][i % 5],
                    })
                    .collect();
                let params = AmpParams {
                    gain: if kind == 4 { f32::NAN } else { 100.0 },
                    bass: -100.0,
                    mid: 100.0,
                    treble: f32::INFINITY,
                    level_db: 100.0,
                    cab: kind % 2 == 0,
                };
                let before = common::violation_count();
                assert_no_alloc(|| {
                    amp.set_params(&params);
                    amp.process([&input, &input], [&mut left, &mut right]);
                });
                assert_eq!(before, common::violation_count());
                assert_eq!(left, right);
                for &x in &left {
                    assert!(x.is_finite() && x.abs() < 8.0);
                    peak = peak.max(x.abs());
                }
            }
        }
    }
    println!("stress peak {peak:.3}");
}

#[test]
fn reset_mono_mean_and_uneven_blocks() {
    let input: Vec<_> = (0..10000).map(|i| sine(i, 113.0) * 0.2).collect();
    let mut a = Amp::new(RATE as u32);
    let mut b = Amp::new(RATE as u32);
    let p = AmpParams {
        gain: 9.0,
        bass: 8.0,
        mid: 3.0,
        treble: 1.5,
        level_db: -3.0,
        cab: false,
    };
    a.set_params(&p);
    b.set_params(&p);
    let whole = render(&mut a, &input);
    let mut split = Vec::new();
    for size in [1, 127, 93, 480, 4096, 3].into_iter().cycle() {
        let tail = &input[split.len()..];
        split.extend(render(&mut b, &tail[..size.min(tail.len())]));
        if split.len() == whole.len() {
            break;
        }
    }
    assert_eq!(whole, split);
    b.reset();
    let opposite: Vec<_> = input.iter().map(|x| -x).collect();
    let mut l = vec![1.0; input.len()];
    let mut r = l.clone();
    b.process([&input, &opposite], [&mut l, &mut r]);
    assert!(l.iter().chain(&r).all(|&v| v == 0.0));
    assert_eq!(render(&mut b, &input), render(&mut amp(p), &input));
}

#[test]
fn impulse_peak_matches_reported_latency() {
    for rate in [44100, RATE, 96000] {
        let mut a = amp_at(panel(0.0, false), rate);
        let mut impulse = [0.0; 128];
        impulse[0] = 0.0001;
        let output = render(&mut a, &impulse);
        let peak = output
            .iter()
            .enumerate()
            .max_by(|(_, x), (_, y)| x.abs().total_cmp(&y.abs()))
            .unwrap()
            .0;
        assert_eq!(peak, a.latency() as usize);
        assert_eq!(peak, 39);
    }
}

#[test]
fn decay_to_silence_has_no_subnormal_samples() {
    for cab in [false, true] {
        let mut a = amp(panel(10.0, cab));
        let pick: Vec<_> = (0..RATE / 10).map(|i| 0.5 * sine(i, 110.0)).collect();
        render(&mut a, &pick);
        let tail = render(&mut a, &vec![0.0; RATE * 3]);
        assert!(rms(&tail[..128]) > 0.001);
        assert!(tail
            .iter()
            .all(|&x| x == 0.0 || x.abs() >= f32::MIN_POSITIVE));
        assert!(tail[tail.len() - 128..].iter().all(|&x| x == 0.0));
    }
}

#[cfg(not(debug_assertions))]
#[test]
fn mismatched_buffers_process_the_common_prefix_and_clear_both_tails() {
    let input: Vec<_> = (0..137).map(|i| 0.5 * sine(i, 440.0)).collect();
    for lengths in [
        [73, 137, 128, 99],
        [137, 0, 72, 137],
        [137, 121, 69, 137],
        [137, 128, 137, 68],
    ] {
        let [il, ir, ol, or] = lengths;
        let n = *lengths.iter().min().unwrap();
        let mut a = amp(panel(5.0, true));
        let mut reference = amp(panel(5.0, true));
        let expected = render(&mut reference, &input[..n]);
        let (mut left, mut right) = (vec![f32::NAN; ol], vec![f32::NAN; or]);
        a.process([&input[..il], &input[..ir]], [&mut left, &mut right]);
        for channel in [left, right] {
            assert_eq!(channel[..n], expected);
            assert!(channel[n..].iter().all(|&x| x == 0.0));
        }
        assert_eq!(render(&mut a, &input), render(&mut reference, &input));
    }
}

#[test]
fn asymmetric_drive_rejects_dc() {
    let input: Vec<_> = (0..RATE * 2).map(|i| if i % 240 < 37 { 0.92 } else { -0.13 }).collect();
    for cab in [false, true] {
        let out = render(&mut amp(panel(10.0, cab)), &input);
        let mean = out[RATE..].iter().map(|&x| f64::from(x)).sum::<f64>() / RATE as f64;
        println!("DC cab {cab} {:.1} dBFS", db(mean.abs()));
        assert!(mean.abs() < 0.001 && rms(&out[RATE..]) > 0.01);
    }
}

#[test]
fn driven_alias_spurs_and_clean_harmonics() {
    for (gain, hz, amplitude) in [(10.0, 3500, 0.9), (10.0, 7000, 0.9), (0.0, 500, 0.178)] {
        let n = 4800;
        let input: Vec<_> = (0..n * 4).map(|i| amplitude * sine(i, hz as f64)).collect();
        let out = render(&mut amp(panel(gain, false)), &input);
        let bins = spectrum(&out[3 * n..]);
        let fundamental = hz * n / RATE;
        assert!(bins[fundamental] > 0.01 * n as f64);
        if gain == 0.0 {
            let thd = bins
                .iter()
                .skip(2 * fundamental)
                .step_by(fundamental)
                .map(|a| a * a)
                .sum::<f64>()
                .sqrt();
            let thd = db(thd / bins[fundamental]);
            println!("clean THD {thd:.2} dB");
            assert!(thd < -38.0);
        } else {
            let spur = bins
                .iter()
                .enumerate()
                .skip(1)
                .filter(|(i, _)| i % fundamental != 0)
                .max_by(|a, b| a.1.total_cmp(b.1))
                .unwrap();
            let dbc = db(spur.1 / bins[fundamental]);
            println!("{hz} Hz strongest alias {dbc:.2} dBc at {} Hz", spur.0 * RATE / n);
            assert!(dbc < -50.0);
        }
    }
}

fn response(p: AmpParams, rate: usize) -> Vec<f64> {
    // A one-second small-signal impulse gives 1 Hz bins and includes the entire LF decay.
    let mut impulse = vec![0.0; rate];
    impulse[0] = 0.0001;
    spectrum(&render(&mut amp_at(p, rate), &impulse))
        .into_iter()
        .map(|x| db(x / 0.0001))
        .collect()
}

#[test]
fn neutral_response_and_panel_ranges() {
    let base = response(panel(0.0, false), RATE);
    let reference = base[1000];
    let flat = base[50..=10000]
        .iter()
        .map(|v| (v - reference).abs())
        .fold(0.0, f64::max);
    println!("neutral deviation {flat:.2} dB");
    assert!(flat < 1.0);
    for (name, hz) in [("bass", 25), ("mid", 650), ("treble", 14000)] {
        for (knob, expected) in [(0.0, -12.0), (10.0, 12.0)] {
            let mut p = panel(0.0, false);
            match name {
                "bass" => p.bass = knob,
                "mid" => p.mid = knob,
                _ => p.treble = knob,
            }
            let delta = response(p, RATE)[hz] - base[hz];
            println!("{name} {knob} at {hz} Hz {delta:+.2} dB");
            assert!((delta - expected).abs() < 1.2);
        }
    }
}

#[test]
fn cabinet_response() {
    for rate in [44100, RATE, 96000] {
        let dry = response(panel(0.0, false), rate);
        let cab = response(panel(0.0, true), rate);
        // dB relative to the same head with the cabinet bypassed, tolerance 1 dB per point.
        // The 4.9 kHz fourth-order Butterworth has a rate-dependent digital stopband.
        let warped = |hz: f64| (0.5 * TAU * hz / rate as f64).tan();
        let ratio = warped(8000.0) / warped(4900.0);
        let stopband_db = -10.0 * (1.0 + ratio.powi(8)).log10();
        for (hz, expected) in [
            (75, 0.0),
            (110, 4.0),
            (400, -3.0),
            (2500, 3.0),
            (5000, -3.0),
            (8000, stopband_db),
        ] {
            let delta = cab[hz] - dry[hz];
            println!("cab {rate} Hz, {hz} Hz {delta:+.2} dB");
            assert!(
                (delta - expected).abs() < 1.0,
                "{rate} Hz, {hz} Hz: {delta:+.2} dB"
            );
        }
    }
}

#[test]
fn drive_makeup_tracks_a_fixed_di() {
    let input: Vec<_> = (0..RATE / 2)
        .map(|i| 0.16 * sine(i, 110.0) + 0.075 * sine(i, 220.0) + 0.045 * sine(i, 330.0))
        .collect();
    for (input_db, limit) in [(0.0, 6.0), (-12.0, 12.0)] {
        let scale = 10f32.powf(input_db / 20.0);
        let input: Vec<_> = input.iter().map(|x| x * scale).collect();
        let mut levels = Vec::new();
        for gain in 0..=10 {
            let out = render(&mut amp(panel(gain as f32, true)), &input);
            levels.push(db(rms(&out[RATE / 4..])));
        }
        let span = levels.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            - levels.iter().copied().fold(f64::INFINITY, f64::min);
        println!("DI {input_db:+} dB gain 0..10 levels {levels:.1?} spread {span:.2} dB");
        assert!(span <= limit);
    }
}

#[test]
fn gain_and_level_jumps_follow_the_waveform() {
    let n = RATE / 5;
    // An integer number of cycles per section keeps the DI continuous at both recalls.
    let input: Vec<_> = (0..n).map(|i| 0.18 * sine(i, 200.0)).collect();
    let max_step = |x: &[f32]| {
        x.windows(2)
            .map(|v| (v[1] - v[0]).abs())
            .fold(0.0, f32::max)
    };
    let window = RATE / 50;
    for (low_trim, high_trim) in [(-24.0, 12.0), (0.0, 0.0)] {
        let low = AmpParams {
            level_db: low_trim,
            ..panel(0.0, true)
        };
        let high = AmpParams {
            level_db: high_trim,
            ..panel(10.0, true)
        };
        let mut a = amp(low);
        let mut before = render(&mut a, &input);
        let high_reference = render(&mut amp(high), &input);
        let settled = |x: &[f32]| rms(&x[n - window..]);
        let loudest = settled(&before).max(settled(&high_reference));
        let natural_step = max_step(&before[n - window..]).max(max_step(&high_reference[n - window..]));
        for (target, target_rms) in [(high, settled(&high_reference)), (low, settled(&before))] {
            a.set_params(&target);
            let after = render(&mut a, &input);
            assert!(db(settled(&after) / target_rms).abs() < 0.01);
            let step = max_step(&after).max((after[0] - before[n - 1]).abs());
            // On the way down the glide starts at the louder settled level. Compare every
            // 20 ms window starting in the first 20 ms to the louder of the two endpoints.
            let peak_rms = after[..2 * window]
                .windows(window)
                .map(rms)
                .fold(0.0, f64::max);
            let swell = db(peak_rms / loudest);
            println!("jump to gain {} trim {} dB: step {step:.5} (settled {natural_step:.5}), swell {swell:+.2} dB", target.gain, target.level_db);
            assert!(swell <= 3.0, "swell {swell:+.2} dB");
            assert!(
                step <= 1.10 * natural_step,
                "step {step:.5} vs {natural_step:.5}"
            );
            before = after;
        }
    }
}

#[test]
fn cab_reversal_follows_the_waveform() {
    let n = 4800;
    let input: Vec<_> = (0..n * 2).map(|i| 0.18 * sine(i, 200.0)).collect();
    // On/off reference signals bound the natural slope at each frame. A 5 ms one-pole
    // crossfade can add at most 1/240 of the instantaneous separation per frame at 48 kHz.
    let dry = render(&mut amp(panel(7.0, false)), &input);
    let wet = render(&mut amp(panel(7.0, true)), &input);
    let mut a = amp(panel(7.0, false));
    let mut y = render(&mut a, &input[..n]);
    for (i, x) in input[n..].chunks(149).enumerate() {
        a.set_params(&panel(7.0, i % 2 == 0));
        y.extend(render(&mut a, x));
    }
    let mut excess = 0.0f32;
    for i in n..y.len() {
        let natural = (dry[i] - dry[i - 1]).abs().max((wet[i] - wet[i - 1]).abs());
        let extra = (y[i] - y[i - 1]).abs() - natural;
        excess = excess.max(extra);
        assert!(extra < (dry[i] - wet[i]).abs() / 240.0 + 0.00015);
    }
    println!("cab toggle max excess step {excess:.6}");
}

#[test]
#[ignore = "release timing on the target CPU"]
fn block_cost() {
    let mut a = amp(panel(8.5, true));
    let input: Vec<_> = (0..128).map(|i| 0.3 * sine(i, 375.0)).collect();
    let (mut l, mut r) = ([0.0; 128], [0.0; 128]);
    let start = Instant::now();
    let blocks = 20000;
    for _ in 0..blocks {
        a.process([black_box(&input), &input], [&mut l, &mut r]);
        black_box((&l, &r));
    }
    println!("{} ns / 128 frames", start.elapsed().as_nanos() / blocks);
}
