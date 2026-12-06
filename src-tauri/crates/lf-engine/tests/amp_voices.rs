//! The amp's captured voices at its plugin seam, at 48 kHz (the captures' own rate). Each test passes
//! at once in a build without the local capture files (`CAPTURES`), where those voices play Classic.
mod common;

use assert_no_alloc::assert_no_alloc;
use lf_engine::dsp::amp::{Amp, AmpParams, AmpVoice, CAPTURES};
use nam_rs::{Model, ModelConfig, NamModel};
use std::f64::consts::TAU;

const RATE: usize = 48000;
const CAPTURED: [AmpVoice; 3] = [AmpVoice::Clean, AmpVoice::Crunch, AmpVoice::Lead];
const ALL: [AmpVoice; 4] = [AmpVoice::Classic, AmpVoice::Clean, AmpVoice::Crunch, AmpVoice::Lead];
// The switch's crossfade, in frames (`amp_voice.rs`).
const FADE: f64 = 0.02 * RATE as f64;

fn amp(p: AmpParams) -> Amp {
    let mut amp = Amp::new(RATE as u32);
    amp.set_params(&p);
    amp.reset();
    amp
}

fn voice(voice: AmpVoice) -> AmpParams {
    AmpParams {
        voice,
        ..Default::default()
    }
}

fn render(amp: &mut Amp, input: &[f32]) -> Vec<f32> {
    let mut left = vec![0.0; input.len()];
    let mut right = left.clone();
    for ((x, l), r) in input.chunks(64).zip(left.chunks_mut(64)).zip(right.chunks_mut(64)) {
        amp.process([x, x], [l, r]);
    }
    assert_eq!(left, right);
    left
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

fn peak(x: &[f32]) -> f64 {
    x.iter().map(|&v| f64::from(v.abs())).fold(0.0, f64::max)
}

fn sine(hz: f64, amplitude: f64, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| (amplitude * (TAU * hz * i as f64 / RATE as f64).sin()) as f32)
        .collect()
}

struct Lcg(u32);

impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        f64::from(self.0 as i32) / 2147483648.0
    }
}

/// A deterministic DI-like phrase: Karplus-Strong plucked strings through a pickup's 3 kHz roll-off, a low riff,
/// a strummed chord and single notes, peaking at −8 dBFS (real DI peaks −5 to −17 dBFS).
fn guitar() -> Vec<f32> {
    let mut out = vec![0.0f64; RATE * 6];
    let mut noise = Lcg(0x2545f491);
    // (start s, MIDI note, accent, length s): a string rings until the next pick on it.
    let mut notes = vec![];
    for k in 0..8 {
        notes.push((0.25 * k as f64, 40 + 3 * (k % 3), 0.9, 0.25));
    }
    for (k, note) in [40, 47, 52, 56, 59, 64].into_iter().enumerate() {
        notes.push((2.0 + 0.012 * k as f64, note, 0.7, 1.45));
    }
    for (k, note) in [64, 67, 69, 71, 74, 76].into_iter().enumerate() {
        notes.push((3.5 + 0.3 * k as f64, note, 0.8, if k == 5 { 1.0 } else { 0.3 }));
    }
    for (start, note, accent, length) in notes {
        let hz = 440.0 * 2f64.powf((f64::from(note) - 69.0) / 12.0);
        let period = (RATE as f64 / hz).round() as usize;
        // A pluck's triangle at 15 % of the string, roughened with a little noise.
        let mut line: Vec<f64> = (0..period)
            .map(|i| {
                let phase = i as f64 / period as f64;
                let triangle = if phase < 0.15 { phase / 0.15 } else { (1.0 - phase) / 0.85 };
                accent * (triangle - 0.5 + 0.1 * noise.next())
            })
            .collect();
        let begin = (start * RATE as f64) as usize;
        let frames = (length * RATE as f64) as usize;
        for (k, sample) in out[begin..].iter_mut().take(frames).enumerate() {
            let at = k % period;
            let next = line[(at + 1) % period];
            // A 10 ms damping at the end.
            let release = ((frames - k) as f64 / (0.01 * RATE as f64)).min(1.0);
            *sample += release * line[at];
            line[at] = 0.997 * 0.5 * (line[at] + next);
        }
    }
    // The pickup's roll-off: a one-pole low-pass at 3 kHz.
    let g = (std::f64::consts::PI * 3000.0 / RATE as f64).tan();
    let mut state = 0.0;
    for x in &mut out {
        let v = (*x - state) * g / (1.0 + g);
        let y = v + state;
        state = y + v;
        *x = y;
    }
    let top = out.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    out.iter().map(|x| (x * 0.4 / top) as f32).collect()
}

#[test]
fn captured_voices_render_finite_audio_without_allocating() {
    if !CAPTURES {
        return;
    }
    let input = guitar();
    for v in CAPTURED {
        for (cab, drive_on) in [(true, false), (false, false), (true, true)] {
            let p = AmpParams {
                cab,
                drive_on,
                ..voice(v)
            };
            let mut a = amp(p);
            let mut left = vec![0.0; input.len()];
            let mut right = left.clone();
            let before = common::violation_count();
            for (k, ((x, l), r)) in input
                .chunks(480)
                .zip(left.chunks_mut(480))
                .zip(right.chunks_mut(480))
                .enumerate()
            {
                // A voice switch, a cab toggle and back, mid-phrase.
                let p = match k {
                    200..260 => voice(AmpVoice::Lead),
                    260..320 => AmpParams { cab: !cab, ..p },
                    _ => p,
                };
                assert_no_alloc(|| {
                    a.set_params(&p);
                    a.process([x, x], [l, r]);
                    if k == 400 {
                        a.reset();
                    }
                });
            }
            assert_eq!(before, common::violation_count(), "{v:?} allocated");
            assert!(left.iter().all(|x| x.is_finite() && x.abs() < 8.0));
            let level = db(rms(&left));
            assert!(level > -40.0, "{v:?} cab {cab} pedal {drive_on}: {level:.1} dBFS");
        }
    }
}

/// The full-width model the amp runs for one capture, built straight from its file.
fn capture(name: &str) -> Model {
    let bytes = std::fs::read(format!("{}/assets/amp/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let file = NamModel::from_slice(&bytes).unwrap();
    let file = match file.config {
        ModelConfig::Slimmable(c) => c.submodels.into_iter().last().unwrap().model,
        _ => file,
    };
    Model::from_nam(&file).unwrap()
}

#[test]
fn latency_is_39_frames_in_every_voice_pedal_on_and_off() {
    if !CAPTURES {
        return;
    }
    // White noise through the amp, correlated with the same noise through the bare capture: the lag
    // of the best match is the amp's transport delay. GAIN 5 sets the drive both runs share.
    let mut noise = Lcg(99);
    let input: Vec<f32> = (0..RATE / 2).map(|_| (0.1 * noise.next()) as f32).collect();
    for (v, file, drive_db) in [
        (AmpVoice::Clean, "clean-cab.nam", -12.0),
        (AmpVoice::Crunch, "crunch-cab.nam", -9.0),
        (AmpVoice::Lead, "lead-cab.nam", -12.0),
    ] {
        let mut reference: Vec<f32> = input.iter().map(|x| x * 10f32.powf(drive_db / 20.0)).collect();
        capture(file).process_buffer(&mut reference);
        for drive_on in [false, true] {
            // The pedal as a clean boost with its tone open, so its own filters move the match least.
            let mut a = amp(AmpParams {
                drive_on,
                drive: 0.0,
                tone: 10.0,
                ..voice(v)
            });
            assert_eq!(a.latency(), 39);
            let out = render(&mut a, &input);
            let lag = (0..100)
                .max_by(|&p, &q| {
                    let c = |lag: usize| {
                        out[lag..]
                            .iter()
                            .zip(&reference)
                            .map(|(&y, &r)| f64::from(y) * f64::from(r))
                            .sum::<f64>()
                    };
                    c(p).total_cmp(&c(q))
                })
                .unwrap();
            println!("{v:?} pedal {drive_on}: best match at {lag}");
            if drive_on {
                assert!((39..=40).contains(&lag), "{v:?} with the pedal: {lag}");
            } else {
                assert_eq!(lag, 39, "{v:?}");
            }
        }
    }
}

/// The largest sample-to-sample step in `x`.
fn step(x: &[f32]) -> f64 {
    x.windows(2)
        .map(|w| f64::from(w[1] - w[0]).abs())
        .fold(0.0, f64::max)
}

#[test]
fn voice_and_cab_switches_do_not_click() {
    if !CAPTURES {
        return;
    }
    // A sustained G3 at a DI's level. A crossfade y = (1 − g)·a + g·b steps by at most the larger
    // step of a or b plus |b − a|·Δg, and |b − a| ≤ the sum of their peaks, Δg = 1/FADE. So the
    // switch may step no further than either source does on its own, plus that term; 10 % over the
    // sources' own steps covers the incoming capture, which has heard only its 50 ms run-in.
    let input = sine(196.0, 0.25, RATE * 3 / 2);
    let at = RATE / 2 / 64 * 64;
    for (from, to) in [
        (voice(AmpVoice::Clean), voice(AmpVoice::Lead)),
        (voice(AmpVoice::Classic), voice(AmpVoice::Crunch)),
        (voice(AmpVoice::Lead), voice(AmpVoice::Classic)),
        (
            voice(AmpVoice::Crunch),
            AmpParams {
                cab: false,
                ..voice(AmpVoice::Crunch)
            },
        ),
    ] {
        let steady = |p| {
            let out = render(&mut amp(p), &input);
            (step(&out[RATE / 4..]), peak(&out[RATE / 4..]))
        };
        let (step_a, peak_a) = steady(from);
        let (step_b, peak_b) = steady(to);
        let mut a = amp(from);
        let mut out = render(&mut a, &input[..at]);
        a.set_params(&to);
        out.extend(render(&mut a, &input[at..]));
        let switched = step(&out[at - 1..at + RATE / 5]);
        let bound = 1.1 * step_a.max(step_b) + (peak_a + peak_b) / FADE;
        println!(
            "{:?} cab {} -> {:?} cab {}: step {switched:.4}, alone {step_a:.4} / {step_b:.4}, bound {bound:.4}",
            from.voice, from.cab, to.voice, to.cab
        );
        assert!(switched <= bound);
        // And the switch lands: the end sounds like the incoming source alone.
        let alone = render(&mut amp(to), &input);
        let tail = RATE * 5 / 4..RATE * 3 / 2;
        let diff: Vec<f32> = out[tail.clone()].iter().zip(&alone[tail.clone()]).map(|(x, y)| x - y).collect();
        assert!(db(rms(&diff) / rms(&alone[tail])) < -40.0);
    }
}

#[test]
fn silence_settles_below_minus_70_dbfs() {
    if !CAPTURES {
        return;
    }
    let pluck = guitar();
    for v in CAPTURED {
        for (cab, drive_on) in [(true, false), (false, false), (false, true)] {
            let mut a = amp(AmpParams {
                gain: 10.0,
                bass: 10.0,
                treble: 10.0,
                level_db: 12.0,
                cab,
                drive_on,
                ..voice(v)
            });
            render(&mut a, &pluck[..RATE]);
            let tail = render(&mut a, &vec![0.0; RATE]);
            let level = db(peak(&tail[RATE / 2..]));
            println!("{v:?} cab {cab} pedal {drive_on}: idle {level:.1} dBFS");
            assert!(level < -70.0);
        }
    }
}

/// The share of a steady sine's output that is not the fundamental, in dB.
fn distortion(out: &[f32], hz: f64) -> f64 {
    let (mut c, mut s) = (0.0, 0.0);
    for (i, &y) in out.iter().enumerate() {
        let w = TAU * hz * i as f64 / RATE as f64;
        c += f64::from(y) * w.cos();
        s += f64::from(y) * w.sin();
    }
    let fundamental = 2.0 * (c * c + s * s) / (out.len() as f64).powi(2);
    let total = rms(out).powi(2);
    10.0 * ((total - fundamental).max(1e-30) / total).log10()
}

#[test]
fn gain_drives_each_voice_harder() {
    if !CAPTURES {
        return;
    }
    // 220 Hz at −20 dBFS, the amp alone; 0.5 s holds a whole number of cycles.
    let input = sine(220.0, 0.1, RATE);
    for v in CAPTURED {
        let thd = |gain| {
            let out = render(
                &mut amp(AmpParams {
                    gain,
                    cab: false,
                    ..voice(v)
                }),
                &input,
            );
            distortion(&out[RATE / 2..], 220.0)
        };
        let (low, high) = (thd(0.0), thd(10.0));
        println!("{v:?}: distortion {low:.1} dB at GAIN 0, {high:.1} dB at 10");
        assert!(high > low + 6.0);
    }
}

#[test]
fn default_knobs_match_loudness_within_3_db() {
    if !CAPTURES {
        return;
    }
    let input = guitar();
    let levels: Vec<f64> = ALL
        .iter()
        .map(|&v| db(rms(&render(&mut amp(voice(v)), &input))))
        .collect();
    println!("input {:.1} dBFS RMS, peak {:.1}", db(rms(&input)), db(peak(&input)));
    println!("default loudness, dBFS RMS: {levels:.1?}");
    let spread = levels.iter().fold(f64::MIN, |m, &x| m.max(x)) - levels.iter().fold(f64::MAX, |m, &x| m.min(x));
    assert!(spread <= 3.0, "{spread:.1} dB");
}
