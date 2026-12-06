//! The amp's voices at its plugin seam, at 48 kHz: what a player would notice breaking when the
//! voice, the cabinet, the pedal or GAIN moves. Classic's own sound is `tests/amp.rs`'.
mod common;

use assert_no_alloc::assert_no_alloc;
use lf_engine::dsp::amp::{Amp, AmpParams, AmpVoice};
use rustfft::{num_complex::Complex, FftPlanner};
use std::f64::consts::TAU;

const RATE: usize = 48000;
const OWN: [AmpVoice; 3] = [AmpVoice::Clean, AmpVoice::Crunch, AmpVoice::Lead];
const ALL: [AmpVoice; 4] = [AmpVoice::Classic, AmpVoice::Clean, AmpVoice::Crunch, AmpVoice::Lead];
// The switch's dip: out over 10 ms, in over 15 ms (`amp.rs`), in frames.
const FADE_OUT: f64 = 0.01 * RATE as f64;
const FADE_IN: f64 = 0.015 * RATE as f64;

fn amp(p: AmpParams) -> Amp {
    amp_at(RATE, p)
}

fn amp_at(rate: usize, p: AmpParams) -> Amp {
    let mut amp = Amp::new(rate as u32);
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
    sine_at(RATE, hz, amplitude, frames)
}

fn sine_at(rate: usize, hz: f64, amplitude: f64, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| (amplitude * (TAU * hz * i as f64 / rate as f64).sin()) as f32)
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
    guitar_at(RATE)
}

fn guitar_at(rate: usize) -> Vec<f32> {
    let mut out = vec![0.0f64; rate * 6];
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
        let period = (rate as f64 / hz).round() as usize;
        // A pluck's triangle at 15 % of the string, roughened with a little noise.
        let mut line: Vec<f64> = (0..period)
            .map(|i| {
                let phase = i as f64 / period as f64;
                let triangle = if phase < 0.15 { phase / 0.15 } else { (1.0 - phase) / 0.85 };
                accent * (triangle - 0.5 + 0.1 * noise.next())
            })
            .collect();
        let begin = (start * rate as f64) as usize;
        let frames = (length * rate as f64) as usize;
        for (k, sample) in out[begin..].iter_mut().take(frames).enumerate() {
            let at = k % period;
            let next = line[(at + 1) % period];
            // A 10 ms damping at the end.
            let release = ((frames - k) as f64 / (0.01 * rate as f64)).min(1.0);
            *sample += release * line[at];
            line[at] = 0.997 * 0.5 * (line[at] + next);
        }
    }
    // The pickup's roll-off: a one-pole low-pass at 3 kHz.
    let g = (std::f64::consts::PI * 3000.0 / rate as f64).tan();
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
fn voices_render_finite_audio_without_allocating() {
    let input = guitar();
    for v in ALL {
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
                // GAIN swept up and back, a voice switch, a cab toggle and back, mid-phrase.
                let p = match k {
                    100..160 => AmpParams {
                        gain: (k - 100) as f32 / 6.0,
                        ..p
                    },
                    200..260 => voice(AmpVoice::Lead),
                    260..320 => AmpParams { cab: !cab, ..p },
                    320..380 => voice(AmpVoice::Clean),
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

#[test]
fn latency_is_39_frames_in_every_voice_pedal_on_and_off() {
    for v in ALL {
        for drive_on in [false, true] {
            // The pedal as a clean boost with its tone open, so its own filters move the peak least.
            let mut a = amp(AmpParams {
                gain: 0.0,
                cab: false,
                drive_on,
                drive: 0.0,
                tone: 10.0,
                ..voice(v)
            });
            assert_eq!(a.latency(), 39);
            let mut impulse = [0.0; 128];
            impulse[0] = 0.0001;
            let output = render(&mut a, &impulse);
            let at = output
                .iter()
                .enumerate()
                .max_by(|(_, x), (_, y)| x.abs().total_cmp(&y.abs()))
                .unwrap()
                .0;
            println!("{v:?} pedal {drive_on}: impulse peak at {at}");
            // The transport delay is 39 frames. The pedal's filters and the own-built voices' filters
            // around their stages add phase that leans the peak up to two frames later (42 µs); Lead,
            // with 5 and 2.2 kHz low-passes between its stages, peaks two frames late and three with
            // the pedal (62 µs).
            match (v, drive_on) {
                (AmpVoice::Classic, false) => assert_eq!(at, 39),
                (AmpVoice::Classic, true) => assert!((39..=40).contains(&at), "{v:?} with the pedal: {at}"),
                (AmpVoice::Lead, true) => assert!((39..=42).contains(&at), "{v:?} with the pedal: {at}"),
                _ => assert!((39..=41).contains(&at), "{v:?} pedal {drive_on}: {at}"),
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
    // A sustained G3 at a DI's level. The dip scales one source down by 1/FADE_OUT a frame and the
    // other up by 1/FADE_IN, so a switch steps no further than either source does on its own plus
    // its peak times that; 10 % over the sources' own steps covers the incoming voice's first
    // moments from silence.
    let input = sine(196.0, 0.25, RATE * 3 / 2);
    let at = RATE / 2 / 64 * 64;
    for (from, to) in [
        (voice(AmpVoice::Clean), voice(AmpVoice::Lead)),
        (voice(AmpVoice::Classic), voice(AmpVoice::Crunch)),
        (voice(AmpVoice::Lead), voice(AmpVoice::Classic)),
        (voice(AmpVoice::Crunch), voice(AmpVoice::Clean)),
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
        let bound = 1.1 * step_a.max(step_b) + peak_a / FADE_OUT + peak_b / FADE_IN;
        println!(
            "{:?} cab {} -> {:?} cab {}: step {switched:.4}, alone {step_a:.4} / {step_b:.4}, bound {bound:.4}",
            from.voice, from.cab, to.voice, to.cab
        );
        assert!(switched <= bound);
        // And the switch lands: the end sounds like the incoming voice alone.
        let alone = render(&mut amp(to), &input);
        let tail = RATE * 5 / 4..RATE * 3 / 2;
        let diff: Vec<f32> = out[tail.clone()].iter().zip(&alone[tail.clone()]).map(|(x, y)| x - y).collect();
        assert!(db(rms(&diff) / rms(&alone[tail])) < -40.0);
    }
}

/// The plugin's amp tabs: each sets the voice and its own knob starts in one go.
fn tabs() -> [(&'static str, AmpParams); 4] {
    let tab = |voice, gain, treble, level_db, gate| AmpParams {
        gain,
        treble,
        level_db,
        gate,
        ..self::voice(voice)
    };
    [
        ("CLASSIC", tab(AmpVoice::Classic, 1.5, 5.5, 2.7, 0.0)),
        ("CLEAN", tab(AmpVoice::Clean, 5.0, 5.0, 0.0, 0.0)),
        ("CRUNCH", tab(AmpVoice::Crunch, 5.0, 5.0, 0.0, 1.5)),
        ("LEAD", tab(AmpVoice::Lead, 5.0, 5.0, 0.0, 2.0)),
    ]
}

#[test]
fn tab_switches_mid_note_stay_under_both_voices() {
    // A tab moves the voice and its knobs at once. While the outgoing voice fades out it must keep
    // its own drive and makeup, and the incoming one starts at its own: from the switch until the
    // incoming voice has settled, the output peaks no more than 1 dB over the louder voice alone
    // over the same stretch, and steps no further than the click test above allows.
    let margin = 10f64.powf(1.0 / 20.0);
    let (mut worst, mut failed) = (f64::MIN, vec![]);
    for rate in [44100, 48000, 96000] {
        let (fade_out, fade_in) = (0.01 * rate as f64, 0.015 * rate as f64);
        // A G3 at a hard pick (−12 dBFS), switched mid-note; the phrase, mid-chord.
        let inputs = [
            ("G3", sine_at(rate, 196.0, 0.25, rate), rate / 2),
            ("phrase", guitar_at(rate)[..rate * 3].to_vec(), rate * 23 / 10),
        ];
        for (signal, input, at) in &inputs {
            let at = at / 64 * 64;
            // The dip's 25 ms and as long again for the incoming voice to settle.
            let window = at..at + rate / 20;
            for (from_name, from) in tabs() {
                for (to_name, to) in tabs() {
                    if from_name == to_name {
                        continue;
                    }
                    let alone = |p| render(&mut amp_at(rate, p), input);
                    let (a, b) = (alone(from), alone(to));
                    let (peak_a, peak_b) = (peak(&a[window.clone()]), peak(&b[window.clone()]));
                    let (step_a, step_b) = (step(&a[window.clone()]), step(&b[window.clone()]));
                    let mut amp = amp_at(rate, from);
                    let mut out = render(&mut amp, &input[..at]);
                    amp.set_params(&to);
                    out.extend(render(&mut amp, &input[at..]));
                    let switched = &out[window.clone()];
                    let (top, jump) = (peak(switched), step(&out[at - 1..window.end]));
                    let over = db(top / peak_a.max(peak_b));
                    let bound = 1.1 * step_a.max(step_b) + peak_a / fade_out + peak_b / fade_in;
                    worst = worst.max(over);
                    println!(
                        "{rate} {signal} {from_name} -> {to_name}: peak {top:.3} (alone {peak_a:.3} / \
                         {peak_b:.3}, {over:+.1} dB), step {jump:.4} (bound {bound:.4})"
                    );
                    if top > margin * peak_a.max(peak_b) || jump > bound {
                        failed.push(format!("{rate} {signal} {from_name} -> {to_name}"));
                    }
                }
            }
        }
    }
    println!("worst: {worst:+.1} dB over the louder voice");
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn gain_drops_mid_note_stay_under_the_louder_setting() {
    // A preset recall or the CLEAN tab drops GAIN in one step on a held A2 at −12 dBFS. The makeup
    // glides up as GAIN glides down; the filters' memory from the louder setting must not be
    // amplified by it: the drop peaks no more than 3 dB over the louder settled setting (it reached
    // +22 dB in Clean with the makeup after the cabinet; +1.5 dB with it at the power stage).
    let input = sine(110.0, 0.25, RATE * 3 / 2);
    let at = RATE / 2 / 64 * 64;
    let margin = 10f64.powf(3.0 / 20.0);
    let mut failed = vec![];
    for v in OWN {
        for to in [0.0, 5.0] {
            let p = |gain| AmpParams { gain, cab: true, ..voice(v) };
            let settled = |gain| peak(&render(&mut amp(p(gain)), &input)[RATE..]);
            let louder = settled(10.0).max(settled(to));
            let mut a = amp(p(10.0));
            render(&mut a, &input[..at]);
            a.set_params(&p(to));
            let top = peak(&render(&mut a, &input[at..])[..RATE / 4]);
            println!("{v:?} GAIN 10 -> {to}: peak {top:.3}, louder settled {louder:.3} ({:+.1} dB)", db(top / louder));
            if top > margin * louder {
                failed.push(format!("{v:?} GAIN 10 -> {to}"));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn silence_settles_below_minus_70_dbfs() {
    let pluck = guitar();
    for v in OWN {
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

/// The fundamental's amplitude in a steady sine's output, re its input `amplitude`, in dB.
fn gain_at(p: AmpParams, hz: f64, amplitude: f64) -> f64 {
    let out = render(&mut amp(p), &sine(hz, amplitude, RATE));
    let tail = &out[RATE / 2..];
    let (mut c, mut s) = (0.0, 0.0);
    for (i, &y) in tail.iter().enumerate() {
        let w = TAU * hz * i as f64 / RATE as f64;
        c += f64::from(y) * w.cos();
        s += f64::from(y) * w.sin();
    }
    db(2.0 * (c * c + s * s).sqrt() / tail.len() as f64 / amplitude)
}

#[test]
fn gain_drives_each_voice_harder() {
    // G3, 196 Hz, amp alone: the compression at a hard pick (−12 dBFS) against a whisper (−60 dBFS).
    // 0.5 s holds a whole number of cycles.
    for v in OWN {
        let compression = |gain| {
            let p = AmpParams {
                gain,
                cab: false,
                ..voice(v)
            };
            gain_at(p, 196.0, 0.001) - gain_at(p, 196.0, 0.25)
        };
        let (low, high) = (compression(0.0), compression(10.0));
        println!("{v:?}: compression {low:.1} dB at GAIN 0, {high:.1} dB at 10");
        assert!(high > low + 3.0);
    }
}

#[test]
fn default_knobs_match_loudness_within_3_5_db() {
    // The voices are fitted level on real DI by integrated loudness averaged over seven clips; one
    // clip alone parts them by up to 2.8 dB (a palm-muted riff, Lead the loudest). This phrase opens
    // on a low riff and is measured by plain RMS, which parts them by about 3 dB. A coarse balance
    // check: it catches a voice far off its fit (an unfitted cabinet change ran 6 dB hot), not a dB.
    let input = guitar();
    let levels: Vec<f64> = ALL
        .iter()
        .map(|&v| db(rms(&render(&mut amp(voice(v)), &input))))
        .collect();
    println!("input {:.1} dBFS RMS, peak {:.1}", db(rms(&input)), db(peak(&input)));
    println!("default loudness, dBFS RMS: {levels:.2?}");
    let spread = levels.iter().fold(f64::MIN, |m, &x| m.max(x)) - levels.iter().fold(f64::MAX, |m, &x| m.min(x));
    assert!(spread <= 3.5, "{spread:.2} dB");
}

#[test]
fn aliasing_stays_70_db_under_the_note_in_every_voice() {
    // Notes from E4 to past the top fret at a hard pick (−12 dBFS), cab on, default knobs. Each is a
    // whole number of 10 Hz bins, so every harmonic lands on a bin and whatever lands between them
    // folded back from above Nyquist.
    let n = 4800;
    for v in ALL {
        let mut worst = f64::MIN;
        for hz in [330, 660, 1320, 2530, 3700, 5000] {
            let input = sine(f64::from(hz), 0.25, RATE + n);
            let out = render(&mut amp(voice(v)), &input);
            let mut bins: Vec<_> = out[RATE..].iter().map(|&x| Complex::new(f64::from(x), 0.0)).collect();
            FftPlanner::new().plan_fft_forward(n).process(&mut bins);
            let fundamental = hz as usize * n / RATE;
            let power = |i: usize| bins[i].norm_sqr();
            // A silent voice would make the ratio NaN, which `max` passes over.
            let note = power(fundamental);
            assert!(note.is_finite() && note > 1e-12, "{v:?} at {hz} Hz: fundamental {note:e}");
            // 30 Hz to 20 kHz, off the harmonics.
            let between: f64 = (3..2000).filter(|i| i % fundamental != 0).map(power).sum();
            worst = worst.max(10.0 * (between / note).log10());
        }
        println!("{v:?}: worst inharmonic {worst:.1} dB re the note");
        assert!(worst < -70.0, "{v:?}");
    }
}
