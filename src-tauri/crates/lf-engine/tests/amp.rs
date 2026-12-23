//! Amp measurements at its plugin seam. Distortion and alias measurements use coherent records at 48 kHz.
mod common;

use assert_no_alloc::assert_no_alloc;
use lf_engine::dsp::ambience::AmbienceParams;
use lf_engine::dsp::amp::{Amp, AmpParams, AmpVoice};
use rustfft::{num_complex::Complex, FftPlanner};
use sha2::{Digest, Sha256};
use std::f64::consts::TAU;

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
                    drive_on: kind != 3,
                    drive: if kind == 4 { f32::NAN } else { 100.0 },
                    tone: if kind % 2 == 0 { 100.0 } else { -100.0 },
                    od_level: 100.0,
                    gate: if kind == 2 { 100.0 } else { f32::NAN },
                    input_db: if kind == 4 { f32::NAN } else { 100.0 },
                    ambience: AmbienceParams {
                        delay_on: kind % 2 == 1,
                        reverb_on: kind % 2 == 1,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let before = common::violation_count();
                assert_no_alloc(|| {
                    amp.set_params(&params);
                    amp.process([&input, &input], [&mut left, &mut right]);
                });
                assert_eq!(before, common::violation_count());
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
fn delay_and_reverb_ring_on_in_stereo_and_off_leave_the_amp_mono() {
    let mut input = vec![0.0f32; RATE * 2];
    for (i, x) in input[..RATE / 2].iter_mut().enumerate() {
        *x = 0.3 * sine(i, 220.0);
    }
    for voice in [AmpVoice::Classic, AmpVoice::Clean] {
        let p = AmpParams {
            voice,
            ..Default::default()
        };
        let dry = render(&mut amp(p), &input);
        let mut wet = amp(AmpParams {
            ambience: AmbienceParams {
                delay_on: true,
                reverb_on: true,
                ..Default::default()
            },
            ..p
        });
        let mut left = vec![0.0; input.len()];
        let mut right = left.clone();
        wet.process([&input, &input], [&mut left, &mut right]);
        // Half a second after the note stops, the dry amp is silent and the tail still sounds.
        let tail = RATE..RATE + RATE / 2;
        assert!(rms(&dry[tail.clone()]) < 1e-4, "{voice:?}");
        assert!(rms(&left[tail.clone()]) > 1e-3, "{voice:?}");
        assert_ne!(left[tail.clone()], right[tail]);
    }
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
        drive_on: true,
        drive: 7.0,
        gate: 3.0,
        input_db: 6.0,
        ..Default::default()
    };
    // Classic, and an own-built voice through the recorded cabinet, whose convolver takes each
    // block whole.
    for q in [p, AmpParams { voice: AmpVoice::Lead, cab: true, ..p }] {
        a.set_params(&q);
        b.set_params(&q);
        a.reset();
        b.reset();
        let whole = render(&mut a, &input);
        let mut split = Vec::new();
        for size in [1, 127, 93, 480, 4096, 3].into_iter().cycle() {
            let tail = &input[split.len()..];
            split.extend(render(&mut b, &tail[..size.min(tail.len())]));
            if split.len() == whole.len() {
                break;
            }
        }
        assert_eq!(whole, split, "{:?}", q.voice);
    }
    b.set_params(&p);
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
    for (cab, drive_on, gate) in [
        (false, false, 0.0),
        (true, false, 0.0),
        (true, true, 0.0),
        (true, true, 5.0),
    ] {
        let mut a = amp(AmpParams {
            drive_on,
            gate,
            ..panel(10.0, cab)
        });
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

// The bit-identity pin. The input uses no libm, so only the amp's own maths is in the render.
fn pinned_input(n: usize) -> Vec<f32> {
    let mut seed = 9127u32;
    (0..n)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (seed as i32) as f32 / 2147483648.0;
            // Picked notes: a decaying triangle plus a little noise, then a rest with a faint floor.
            let at = i % 6000;
            let triangle = ((i % 437) as f32 / 437.0 - 0.5).abs() * 4.0 - 1.0;
            let envelope = if at < 4500 {
                1.0 - at as f32 / 4500.0
            } else {
                0.0
            };
            0.4 * envelope * envelope * (triangle + 0.1 * noise) + 0.0002 * noise
        })
        .collect()
}

/// The amp as it was before the input trim, gate and pedal: panel recalls mid-stream, uneven blocks.
fn pinned_render() -> Vec<f32> {
    let panels = [
        AmpParams::default(),
        panel(0.0, false),
        AmpParams {
            gain: 10.0,
            bass: 8.0,
            mid: 3.0,
            treble: 7.5,
            level_db: -4.0,
            ..Default::default()
        },
        AmpParams {
            gain: 2.5,
            level_db: 6.0,
            ..Default::default()
        },
    ];
    let input = pinned_input(24000);
    let mut all = Vec::new();
    for rate in [44100, RATE, 96000] {
        let mut a = Amp::new(rate as u32);
        let mut at = 0;
        for (i, size) in [1, 127, 93, 480, 4096, 3, 64]
            .into_iter()
            .cycle()
            .enumerate()
        {
            if i % 5 == 0 {
                a.set_params(&panels[i / 5 % panels.len()]);
            }
            let end = (at + size).min(input.len());
            all.extend(render(&mut a, &input[at..end]));
            at = end;
            if at == input.len() {
                break;
            }
        }
    }
    all
}

// Captured from the amp before it had an input trim, a gate and a pedal. The hash is Linux x86-64's
// (debug and release agree); another libm may differ in a last bit, so every OS also holds the
// sparse samples.
const PIN: &str = "773ebd80216cb54b5639e6cd4bf1e41a50a35dd8250977eb84b10a60ab4697d3";
const PIN_SAMPLES: [(usize, f32); 24] = [
    (137, -1.5467706e-1),
    (3136, -7.5178795e-2),
    (6135, 6.7075156e-2),
    (9134, 1.5894425e-1),
    (12133, 1.7174625e-1),
    (15132, 3.5305034e-2),
    (18131, -1.6230947e-1),
    (21130, -2.1449293e-1),
    (24129, -9.855175e-2),
    (27128, -5.119817e-2),
    (30127, 7.579725e-2),
    (33126, 2.0952529e-1),
    (36125, 5.0206844e-2),
    (39124, -1.297863e-3),
    (42123, -1.8334992e-1),
    (45122, -2.3641154e-1),
    (48121, -1.5440813e-2),
    (51120, 6.070584e-2),
    (54119, 7.462336e-2),
    (57118, 5.9700314e-2),
    (60117, -1.0897973e-1),
    (63116, -7.9107314e-2),
    (66115, -1.8236405e-1),
    (69114, -2.3812165e-2),
];

#[test]
fn defaults_render_the_amp_without_the_stompboxes_bit_for_bit() {
    let defaults = AmpParams::default();
    assert_eq!(
        (defaults.drive_on, defaults.gate, defaults.input_db),
        (false, 0.0, 0.0)
    );
    assert_eq!(
        (defaults.drive, defaults.tone, defaults.od_level),
        (5.0, 5.0, 5.0)
    );
    let out = pinned_render();
    for (i, expected) in PIN_SAMPLES {
        assert!(
            (out[i] - expected).abs() < 1e-5,
            "{i}: {} vs {expected}",
            out[i]
        );
    }
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        let bytes: Vec<_> = out.iter().flat_map(|x| x.to_bits().to_le_bytes()).collect();
        let hash: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(hash, PIN);
    }
    // The knobs of a bypassed pedal are silent too.
    let input = pinned_input(4000);
    let turned = AmpParams {
        drive: 10.0,
        tone: 0.0,
        od_level: 10.0,
        ..Default::default()
    };
    assert_eq!(
        render(&mut amp(turned), &input),
        render(&mut amp(defaults), &input)
    );
}

fn pedal(gain: f32, drive: f32) -> AmpParams {
    AmpParams {
        drive_on: true,
        drive,
        ..panel(gain, true)
    }
}

#[test]
fn stompboxes_add_no_latency() {
    for rate in [44100, RATE, 96000] {
        let p = AmpParams {
            drive_on: true,
            drive: 0.0,
            tone: 10.0,
            gate: 1.0,
            input_db: 24.0,
            ..panel(0.0, false)
        };
        let mut a = amp_at(p, rate);
        assert_eq!(a.latency(), 39);
        // The gate opens on the impulse itself: -80 dBFS threshold, a -56 dBFS impulse.
        let mut impulse = [0.0; 128];
        impulse[0] = 0.0001;
        let output = render(&mut a, &impulse);
        let peak = output
            .iter()
            .enumerate()
            .max_by(|(_, x), (_, y)| x.abs().total_cmp(&y.abs()))
            .unwrap()
            .0;
        // The pedal's own filters may lean the peak one frame late; the transport delay is 39.
        println!("{rate} Hz pedal impulse peak at {peak}");
        assert!((39..=40).contains(&peak));
    }
}

#[test]
fn pedal_alias_spurs_at_full_drive() {
    // Into the clean amp with everything on the pedal at 10, and into the driven amp at LEVEL 5.
    // LEVEL 10 into GAIN 10 is the amp's own aliasing with an input 12 dB hotter.
    let n = 4800;
    for (gain, od_level) in [(0.0, 10.0), (10.0, 5.0)] {
        for hz in [3500, 7000] {
            let input: Vec<_> = (0..n * 4).map(|i| 0.9 * sine(i, hz as f64)).collect();
            let p = AmpParams {
                tone: 10.0,
                od_level,
                cab: false,
                ..pedal(gain, 10.0)
            };
            let out = render(&mut amp(p), &input);
            let bins = spectrum(&out[3 * n..]);
            let fundamental = hz * n / RATE;
            assert!(bins[fundamental] > 0.01 * n as f64);
            let spur = bins
                .iter()
                .enumerate()
                .skip(1)
                .filter(|(i, _)| i % fundamental != 0)
                .map(|(_, &a)| a)
                .fold(0.0, f64::max);
            let dbc = db(spur / bins[fundamental]);
            println!("pedal, gain {gain} level {od_level}, {hz} Hz strongest alias {dbc:.2} dBc");
            assert!(dbc < -50.0);
        }
    }
}

// A low A with a pickup's overtones, at about the DI level the amp's compensation assumes.
fn di(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            0.16 * sine(i, 110.0)
                + 0.075 * sine(i, 220.0)
                + 0.045 * sine(i, 330.0)
                + 0.02 * sine(i, 880.0)
                + 0.012 * sine(i, 1760.0)
        })
        .collect()
}

#[test]
fn pedal_at_level_five_is_about_unity_or_a_bit_louder() {
    let input = di(RATE / 2);
    let level = |p| db(rms(&render(&mut amp(p), &input)[RATE / 4..]));
    for gain in [0.0, 1.5, 5.0, 8.5] {
        let off = level(panel(gain, true));
        let deltas: Vec<_> = [0.0, 2.5, 5.0, 7.5, 10.0]
            .iter()
            .map(|&drive| level(pedal(gain, drive)) - off)
            .collect();
        println!("gain {gain}: pedal on-off at drive 0..10 {deltas:.2?} dB");
        assert!(deltas.iter().all(|d| (-1.5..=4.5).contains(d)));
    }
}

#[test]
fn pedal_drive_tone_and_level_do_their_jobs() {
    let n = 4800;
    let input: Vec<_> = (0..n * 4).map(|i| 0.15 * sine(i, 800.0)).collect();
    let bins = |p| spectrum(&render(&mut amp(p), &input)[3 * n..]);
    let clean = |drive, tone, od_level| AmpParams {
        tone,
        od_level,
        cab: false,
        ..pedal(0.0, drive)
    };
    let third = |b: &[f64]| db(b[240] / b[80]);
    let boost = third(&bins(clean(0.0, 5.0, 5.0)));
    let lead = third(&bins(clean(10.0, 5.0, 5.0)));
    println!("third harmonic: drive 0 {boost:.1} dBc, drive 10 {lead:.1} dBc");
    assert!(boost < -30.0 && lead > -22.0);
    let dark = third(&bins(clean(10.0, 0.0, 5.0)));
    let bright = third(&bins(clean(10.0, 10.0, 5.0)));
    assert!(bright - dark > 4.0, "tone {dark:.1} to {bright:.1}");
    // LEVEL is the pedal's volume: silent at 0.
    assert!(bins(clean(5.0, 5.0, 0.0))[80] < 1e-6);
    assert!(bins(clean(5.0, 5.0, 10.0))[80] > 1.5 * bins(clean(5.0, 5.0, 5.0))[80]);
}

#[test]
fn input_trim_is_a_gain_ahead_of_the_amp() {
    let input: Vec<_> = (0..RATE / 2).map(|i| 0.001 * sine(i, 500.0)).collect();
    let level = |input_db| {
        let p = AmpParams {
            input_db,
            ..panel(0.0, false)
        };
        db(rms(&render(&mut amp(p), &input)[RATE / 4..]))
    };
    for (knob, expected) in [
        (-12.0, -12.0),
        (6.0, 6.0),
        (24.0, 24.0),
        (-99.0, -12.0),
        (99.0, 24.0),
    ] {
        let delta = level(knob) - level(0.0);
        assert!(
            (delta - expected).abs() < 0.3,
            "trim {knob}: {delta:+.2} dB"
        );
    }
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|v| (v[1] - v[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn stompbox_switches_and_knobs_follow_the_waveform() {
    let n = RATE / 5;
    let base = pedal(2.0, 5.0);
    let off = AmpParams {
        drive_on: false,
        ..base
    };
    let cases = [
        ("pedal switch", off, base, 0.15),
        (
            "pedal switch, high gain",
            panel(8.5, true),
            pedal(8.5, 10.0),
            0.15,
        ),
        ("drive", pedal(2.0, 0.0), pedal(2.0, 10.0), 0.15),
        (
            "tone",
            AmpParams { tone: 0.0, ..base },
            AmpParams { tone: 10.0, ..base },
            0.15,
        ),
        (
            "level",
            AmpParams {
                od_level: 0.0,
                ..base
            },
            AmpParams {
                od_level: 10.0,
                ..base
            },
            0.15,
        ),
        (
            "input",
            AmpParams {
                input_db: -12.0,
                ..panel(2.0, true)
            },
            AmpParams {
                input_db: 24.0,
                ..panel(2.0, true)
            },
            0.05,
        ),
        // Below the knob-10 threshold, so the gate holds it shut until it is switched off.
        (
            "gate switch",
            panel(2.0, true),
            AmpParams {
                gate: 10.0,
                ..panel(2.0, true)
            },
            0.02,
        ),
    ];
    for (name, low, high, amplitude) in cases {
        // An integer number of cycles per section keeps the DI continuous at each recall.
        let input: Vec<_> = (0..n).map(|i| amplitude * sine(i, 200.0)).collect();
        let mut a = amp(low);
        let mut before = render(&mut a, &input);
        let mut reference = amp(high);
        render(&mut reference, &input);
        let settled = render(&mut reference, &input);
        let natural = max_step(&before).max(max_step(&settled));
        for target in [high, low, high, low] {
            a.set_params(&target);
            let after = render(&mut a, &input);
            let step = max_step(&after).max((after[0] - before[n - 1]).abs());
            println!("{name}: step {step:.5}, settled {natural:.5}");
            assert!(
                step <= 1.25 * natural,
                "{name}: step {step:.5} vs {natural:.5}"
            );
            before = after;
        }
    }
}

fn hiss(n: usize, peak: f32) -> Vec<f32> {
    let mut seed = 40503u32;
    (0..n)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            peak * (seed as i32) as f32 / 2147483648.0
        })
        .collect()
}

// Knob 5 opens at -55 dBFS and closes below -61.
fn gated(gate: f32) -> AmpParams {
    AmpParams {
        gate,
        ..panel(0.0, false)
    }
}

#[test]
fn gate_silences_noise_below_its_threshold() {
    // -63 dBFS peak: under the close threshold too, so an open gate shuts on it.
    let noise = hiss(RATE, 0.0007);
    assert!(rms(&render(&mut amp(gated(0.0)), &noise)) > 1e-4);
    assert!(render(&mut amp(gated(5.0)), &noise)
        .iter()
        .all(|&x| x == 0.0));
    // Engaged on a running amp, it closes and stays closed.
    let mut a = amp(gated(0.0));
    render(&mut a, &noise);
    a.set_params(&gated(5.0));
    let tail = render(&mut a, &noise);
    assert!(rms(&tail[RATE / 2..]) < 1e-9);
    // The knob moves the threshold: a -50 dBFS tone passes at 4 and not at 8.
    let tone: Vec<_> = (0..RATE / 2).map(|i| 0.00316 * sine(i, 220.0)).collect();
    assert!(rms(&render(&mut amp(gated(4.0)), &tone)[RATE / 4..]) > 0.001);
    assert!(render(&mut amp(gated(8.0)), &tone)
        .iter()
        .all(|&x| x == 0.0));
}

#[test]
fn gate_keeps_the_pick_attack() {
    // A note that starts on its crest after silence.
    let mut input = vec![0.0; RATE / 10];
    input.extend((0..RATE / 10).map(|i| 0.2 * sine(i + 109, 110.0)));
    let open = render(&mut amp(gated(0.0)), &input);
    let shut = render(&mut amp(gated(5.0)), &input);
    let from = RATE / 10 + 39;
    for ms in [2, 5, 20] {
        let window = from..from + RATE * ms / 1000;
        let delta = db(rms(&shut[window.clone()]) / rms(&open[window]));
        println!("first {ms} ms of a pick through the gate {delta:+.2} dB");
        assert!(delta > if ms == 2 { -2.0 } else { -0.5 });
    }
}

#[test]
fn gate_engaged_over_hum_between_its_thresholds_mutes_it() {
    // Gate 5 opens above -55 dBFS and closes below -61; this sits between the two.
    let hum: Vec<_> = (0..RATE).map(|i| 0.0012 * sine(i, 100.0)).collect();
    let mut amp = amp(gated(0.0));
    render(&mut amp, &hum);
    amp.set_params(&gated(5.0));
    let out = render(&mut amp, &hum);
    assert!(rms(&out[RATE / 2..]) < 1e-6);
}

#[test]
fn gate_opened_by_its_knob_fades_in() {
    // Muted at gate 7 (-45 dBFS), then let through by turning down to 5, mid-waveform.
    let note: Vec<_> = (0..RATE).map(|i| 0.003 * sine(i, 82.0)).collect();
    let mut amp = amp(gated(7.0));
    render(&mut amp, &note);
    amp.set_params(&gated(5.0));
    let out = render(&mut amp, &note[..RATE / 100]);
    let settled = render(&mut amp, &note);
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    // 1 ms after the turn (behind the 39-frame delay) the note is still fading in.
    let early = peak(&out[39..39 + RATE / 1000]);
    assert!(early < 0.35 * peak(&settled[RATE / 2..]), "{early}");

    // A knob on the move changes the threshold again while the note is still fading in.
    let largest_step = |knob: [f32; 2]| {
        let mut a = amp_at(gated(7.0), RATE);
        render(&mut a, &note);
        a.set_params(&gated(knob[0]));
        let mut out = render(&mut a, &note[..128]);
        a.set_params(&gated(knob[1]));
        out.extend(render(&mut a, &note[128..RATE / 10]));
        out.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
    };
    let (once, twice) = (largest_step([5.0, 5.0]), largest_step([5.0, 4.9]));
    println!("largest step of a note faded in by one turn {once:.2e}, by two {twice:.2e}");
    assert!(twice <= 1.01 * once, "{twice} against {once}");
}

#[test]
fn gate_releases_a_decaying_note_once_without_chatter() {
    // Two close partials beat by about 5 dB while the note dies into a hiss under the threshold.
    let n = RATE * 5;
    let input: Vec<_> = hiss(n, 0.0004)
        .into_iter()
        .enumerate()
        .map(|(i, noise)| {
            let decay = (-(i as f64) / (0.5 * RATE as f64)).exp() as f32;
            0.2 * decay * (sine(i, 110.0) + 0.28 * sine(i, 113.0)) + noise
        })
        .collect();
    let open = render(&mut amp(gated(0.0)), &input);
    let shut = render(&mut amp(gated(5.0)), &input);
    let window = RATE / 50;
    let gains: Vec<_> = shut
        .chunks(window)
        .zip(open.chunks(window))
        .map(|(a, b)| rms(a) / rms(b))
        .collect();
    let release = gains.iter().position(|&g| g < 0.99).unwrap();
    let seconds = release as f64 * window as f64 / RATE as f64;
    println!("gate releases at {seconds:.2} s");
    // The note crosses -55 dBFS near 2.4 s and -61 dBFS near 2.8 s.
    assert!((2.2..3.2).contains(&seconds));
    for pair in gains[release..].windows(2) {
        assert!(pair[1] <= pair[0] + 0.01, "the gate reopened: {pair:?}");
    }
    assert!(*gains.last().unwrap() < 1e-6);
}
