//! Bounce a deterministic electric-guitar DI and five latency-aligned amp settings for listening:
//! clean, crunch and lead, then crunch and lead with the overdrive pedal on.
//! All takes are intentionally RMS level-matched for tone comparison; each amp take's line also
//! gives its level before the match.
//! From src-tauri: cargo run --release -p lf-engine --example amp_render -- target/amp-render

use lf_engine::dsp::amp::{Amp, AmpParams};
use std::{
    env,
    error::Error,
    f64::consts::{PI, TAU},
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::Path,
};

const RATE: u32 = 48000;
const FS: f64 = RATE as f64;

struct Guitar {
    mix: Vec<f32>,
    seed: u32,
}

impl Guitar {
    fn noise(&mut self) -> f64 {
        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
        f64::from(self.seed as i32) / 2147483648.0
    }

    fn pick(&mut self, time: f64, midi: i32, length: f64, strength: f64, muted: bool) {
        let frequency = 440.0 * 2f64.powf(f64::from(midi - 69) / 12.0);
        // The two-tap loop damper contributes half a sample. A fractional delay allpass
        // supplies the remainder, keeping the upper strings in tune.
        let delay = FS / frequency - 0.5;
        let n = delay.floor() as usize;
        let frac = delay.fract();
        let allpass = (1.0 - frac) / (1.0 + frac);
        let position = 0.14 + 0.035 * self.noise();
        let pick_tap = (position * n as f64).round() as usize;
        let mut excitation = Vec::with_capacity(n);
        let mut color = 0.0;
        for _ in 0..n {
            color += 0.23 * (self.noise() - color);
            excitation.push(color);
        }
        let mut string = vec![0.0; n];
        for (i, v) in string.iter_mut().enumerate() {
            let phase = i as f64 / n as f64;
            let triangle = if phase < position {
                phase / position
            } else {
                (1.0 - phase) / (1.0 - position)
            };
            let comb = excitation[i] - excitation[(i + n - pick_tap) % n];
            *v = 1.65 * (triangle - 0.5) + 0.65 * comb;
        }
        // Palm contact increases the loss per round trip. Pickup aperture averages two
        // points on the string; both the comb and the damping follow the fretted period.
        let decay = if muted { 0.095 } else { 1.95 };
        let feedback = (-1.0 / (frequency * decay)).exp();
        let start = (time * FS).round() as usize;
        let frames = ((length * FS) as usize).min(self.mix.len() - start);
        let release = if muted { 0.018 } else { 0.055 };
        let mut last = string[n - 1];
        let mut ap_state = 0.0;
        let mut index = 0;
        for (i, sample) in self.mix[start..start + frames].iter_mut().enumerate() {
            let x = string[index];
            let pickup = 0.75 * x + 0.25 * string[(index + n / 8) % n];
            let lp = 0.5 * (x + last);
            last = x;
            let delayed = allpass * lp + ap_state;
            ap_state = lp - allpass * delayed;
            string[index] = feedback * delayed;
            index = (index + 1) % n;
            let attack = (i as f64 / (0.0015 * FS)).min(1.0);
            let tail = ((frames - 1 - i) as f64 / (release * FS)).min(1.0);
            *sample += (strength * pickup * attack * tail) as f32;
        }
    }

    fn strum(&mut self, time: f64, notes: &[i32], length: f64, strength: f64, spacing: f64) {
        for (i, &note) in notes.iter().enumerate() {
            self.pick(
                time + i as f64 * spacing,
                note,
                length,
                strength * (1.0 - 0.065 * i as f64),
                false,
            );
        }
    }

    fn phrase() -> Vec<f32> {
        let mut g = Self {
            mix: vec![0.0; (FS * 15.0) as usize],
            seed: 0x7bb851c3,
        };
        // Low-E pedal, three power chords with muted replies, then an open E major.
        for (beat, accent) in [
            (0.0, 0.94),
            (0.28, 0.66),
            (0.55, 0.8),
            (0.70, 0.58),
            (1.10, 1.0),
            (1.38, 0.68),
            (1.64, 0.9),
        ] {
            g.pick(0.08 + beat, 40, 0.18, accent, true);
        }
        for (time, root) in [(2.03, 40), (3.15, 43), (4.27, 45)] {
            g.strum(time, &[root, root + 7, root + 12], 0.68, 0.76, 0.009);
            g.pick(time + 0.79, 40, 0.15, 0.84, true);
            g.pick(time + 0.95, 40, 0.12, 0.63, true);
        }
        g.strum(5.52, &[40, 47, 52, 56, 59, 64], 1.72, 0.55, 0.016);
        for (time, note, length, accent) in [
            (7.48, 52, 0.32, 0.85),
            (7.85, 55, 0.23, 0.73),
            (8.12, 57, 0.43, 0.91),
            (8.62, 59, 0.19, 0.71),
            (8.84, 62, 0.32, 0.77),
            (9.22, 64, 0.54, 0.95),
            (9.84, 62, 0.27, 0.76),
            (10.16, 59, 0.25, 0.8),
            (10.46, 57, 0.5, 0.9),
            (11.10, 64, 3.72, 0.97),
        ] {
            g.pick(time, note, length, accent, false);
        }
        // A little body resonance, still a direct pickup signal with no speaker or room.
        for (hz, q, mix) in [(178.0, 2.2, 0.10), (710.0, 1.6, 0.07)] {
            let w = TAU * hz / FS;
            let alpha = w.sin() / (2.0 * q);
            let (b, a1, a2) = (
                alpha / (1.0 + alpha),
                -2.0 * w.cos() / (1.0 + alpha),
                (1.0 - alpha) / (1.0 + alpha),
            );
            let (mut s1, mut s2) = (0.0, 0.0);
            for sample in &mut g.mix {
                let x = f64::from(*sample);
                let band = b * x + s1;
                s1 = s2 - a1 * band;
                s2 = -b * x - a2 * band;
                *sample = (x + mix * band) as f32;
            }
        }
        g.mix
    }
}

fn rms(signal: &[f32]) -> f64 {
    (signal.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / signal.len() as f64).sqrt()
}

fn peak(signal: &[f32]) -> f64 {
    signal.iter().map(|x| f64::from(x.abs())).fold(0.0, f64::max)
}

fn true_peak(signal: &[f32]) -> f64 {
    // Eight uniformly spaced phases of a 48-tap Blackman-windowed sinc, including sample peaks.
    // The phrase has silence at both edges longer than the interpolation kernel.
    let mut maximum = peak(signal);
    for phase in 1..8 {
        let mut h = [0.0; 48];
        for (i, coef) in h.iter_mut().enumerate() {
            let t = i as f64 - 23.0 - phase as f64 / 8.0;
            let w = PI * t / 24.0;
            *coef = (PI * t).sin() / (PI * t) * (0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos());
        }
        let norm: f64 = h.iter().sum();
        for frame in signal.windows(h.len()) {
            let interpolated: f64 = frame.iter().zip(h.iter()).map(|(&x, &c)| f64::from(x) * c).sum();
            maximum = maximum.max((interpolated / norm).abs());
        }
    }
    maximum
}

fn write_wav(path: &Path, signal: &[f32]) -> io::Result<()> {
    let mut w = BufWriter::new(File::create(path)?);
    let bytes = 3 * signal.len() as u32;
    w.write_all(b"RIFF")?;
    w.write_all(&(36 + bytes).to_le_bytes())?;
    w.write_all(b"WAVEfmt ")?;
    w.write_all(&16u32.to_le_bytes())?;
    w.write_all(&1u16.to_le_bytes())?; // integer PCM, mono
    w.write_all(&1u16.to_le_bytes())?;
    w.write_all(&RATE.to_le_bytes())?;
    w.write_all(&(RATE * 3).to_le_bytes())?;
    w.write_all(&3u16.to_le_bytes())?;
    w.write_all(&24u16.to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&bytes.to_le_bytes())?;
    for &v in signal {
        let pcm = (v * 8388608.0).round() as i32;
        w.write_all(&pcm.to_le_bytes()[..3])?;
    }
    w.flush()
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

fn main() -> Result<(), Box<dyn Error>> {
    let dir = env::args_os().nth(1).ok_or("pass the output directory")?;
    let dir = Path::new(&dir);
    fs::create_dir_all(dir)?;
    let mut dry = Guitar::phrase();
    let scale = 10f64.powf(-6.0 / 20.0) / peak(&dry);
    for x in &mut dry {
        *x *= scale as f32;
    }
    let mut tracks = vec![("dry", None, dry)];
    for (name, gain, drive_on) in [
        ("clean", 1.5, false),
        ("crunch", 5.0, false),
        ("lead", 8.5, false),
        ("crunch-pedal", 5.0, true),
        ("lead-pedal", 8.5, true),
    ] {
        let dry = &tracks[0].2;
        let mut amp = Amp::new(RATE);
        amp.set_params(&AmpParams {
            gain,
            drive_on,
            ..AmpParams::default()
        });
        amp.reset();
        let delay = amp.latency() as usize;
        let mut padded = dry.clone();
        padded.resize(dry.len() + delay, 0.0);
        let mut left = vec![0.0; padded.len()];
        let mut right = left.clone();
        amp.process([&padded, &padded], [&mut left, &mut right]);
        tracks.push((name, Some(gain), left[delay..].to_vec()));
    }
    let levels: Vec<_> = tracks.iter().map(|(_, _, x)| (rms(x), true_peak(x))).collect();
    let target = levels.iter().fold(levels[0].0, |target, &(r, p)| {
        target.min(r / p * 10f64.powf(-1.05 / 20.0))
    });
    if target < levels[0].0 {
        println!(
            "Common RMS reduced by {:.2} dB for true-peak headroom",
            db(levels[0].0 / target)
        );
    }
    println!("Takes are intentionally RMS level-matched for tone comparison.");
    for ((name, gain, mut signal), (r, tp)) in tracks.into_iter().zip(levels) {
        let unmatched = db(r);
        let trim = target / r;
        for x in &mut signal {
            *x *= trim as f32;
        }
        write_wav(&dir.join(format!("{name}.wav")), &signal)?;
        let gain = gain.map_or_else(|| "DI".into(), |v| format!("{v:.1}"));
        println!(
            "{name}.wav  RMS {:.2} dBFS  peak {:.2} dBFS  true peak {:.2} dBTP  GAIN {gain}  (unmatched RMS {unmatched:.2})",
            db(rms(&signal)),
            db(peak(&signal)),
            db(tp * trim)
        );
    }
    Ok(())
}
