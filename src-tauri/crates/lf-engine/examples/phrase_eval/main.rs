//! cargo run --release -p lf-engine --example phrase_eval -- [GuitarSet] [seed]
//! No tempo hints. Length bands are disjoint. Misses include abstentions.
//! Research only. Real adjacent guitar phrases are too ambiguous for automatic cuts.
mod phrase;
use lf_engine::grid::Meter;
use phrase::{find, HopFold, HOP};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, time::Instant};

struct Rng(u64);
impl Rng {
    fn u(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        (self.0 >> 32) as f64 / 4294967296.
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.u() * n as f64) as usize
    }
    fn normal(&mut self) -> f64 {
        (-2. * (1. - self.u()).ln()).sqrt() * (self.u() * std::f64::consts::TAU).cos()
    }
}

#[derive(Default)]
struct Stats {
    n: usize,
    lengths: [usize; 4],
    bars: usize,
    tempo: usize,
    starts: [usize; 3],
    none: usize,
    time: f64,
    max: f64,
}
type Table = BTreeMap<String, Stats>;

struct Take {
    samples: Vec<f32>,
    rate: u32,
    meter: Meter,
    bars: u32,
    start: f64,
    length: f64,
    press: f64,
}

fn measure(table: &mut Table, labels: &[&str], t: Take) {
    let rate = t.rate as f64;
    let mut hops = Vec::new();
    let mut fold = HopFold::new(t.rate);
    for x in t.samples.chunks(512) {
        let mut block = [[0.; 2]; 512];
        for (pair, &y) in block.iter_mut().zip(x) {
            *pair = [y; 2];
        }
        fold.fold(&block[..x.len()], |h| hops.push(h));
    }
    let press = (t.press * rate / HOP as f64) as usize;
    let before = Instant::now();
    let result = find(&hops, t.rate, press, t.meter, None);
    let ms = before.elapsed().as_secs_f64() * 1000.;
    if let Some(p) = &result {
        assert!((0.0..=1.0).contains(&p.confidence));
        assert!(p.alternatives.iter().all(|&(start, end, bars)| start < end && bars > 0));
    }
    let beat = t.length / (t.bars as u64 * t.meter.beats_per_bar()) as f64;
    for label in labels {
        let s = table.entry(label.to_string()).or_default();
        s.n += 1;
        s.time += ms;
        s.max = s.max.max(ms);
        if let Some(p) = &result {
            let err = ((p.end - p.start) as f64 / rate - t.length).abs() * 1000.;
            s.lengths[[5., 10., 25.].iter().filter(|&&x| err > x).count()] += 1;
            s.bars += usize::from(t.bars == p.bars);
            let bpm_ratio = p.bars as f64 / t.bars as f64 * t.length * rate / (p.end - p.start) as f64;
            s.tempo += usize::from((bpm_ratio - 1.).abs() <= 0.01);
            let off = (p.start as f64 / rate - t.start + 0.005).abs();
            s.starts[if off <= 0.020 {
                0
            } else if (off - beat).abs() <= 0.040 {
                1
            } else {
                2
            }] += 1;
        } else {
            s.none += 1;
            s.lengths[3] += 1;
            s.starts[2] += 1;
        }
    }
}

fn print(table: Table) {
    println!("scenario                       n | <=5   10   25 miss | bars bpm±1% | <=20 beat else | None | find ms avg/max");
    for (k, s) in table {
        let pct = |n| 100. * n as f64 / s.n as f64;
        let [a, b, c, d] = s.lengths.map(pct);
        let [x, y, z] = s.starts.map(pct);
        println!("{k:28} {:4} |{a:4.0} {b:4.0} {c:4.0} {d:4.0} | {:4.0} {:6.0} | {x:4.0} {y:4.0} {z:4.0} | {:4} | {:.2}/{:.2}",s.n,pct(s.bars),pct(s.tempo),s.none,s.time/s.n as f64,s.max);
    }
}

const RATE: f64 = 44100.;

fn pluck(r: &mut Rng, buf: &mut [f32], at: f64, note: i32, amp: f32, duration: f64, muted: bool) {
    let hz = 440. * 2f64.powf((note as f64 - 69.) / 12.);
    let size = (RATE / hz - 0.5).round() as usize;
    let mut string: Vec<f32> = (0..size).map(|_| (r.u() as f32 - 0.5) * amp).collect();
    let loss = if muted { (-35. / hz).exp() } else { (-2.2 / hz).exp() } as f32;
    let count = (duration * RATE) as usize;
    let mut j = 0;
    for (i, x) in buf.iter_mut().skip((at * RATE) as usize).take(count).enumerate() {
        let next = if j + 1 == size { 0 } else { j + 1 };
        *x += string[j] * ((count - i) as f32 / 400.).min(1.);
        string[j] = 0.5 * loss * (string[j] + string[next]);
        j = next;
    }
}

const STYLES: [&str; 6] = ["muted", "palm eighths", "arpeggio", "swing", "lead", "clipped"];
fn synth(r: &mut Rng, style: usize, mode: usize, i: usize) -> Take {
    let meter = Meter::OFFERED[i % 3];
    let bars = [1, 2, 4, 8][i / 3 % 4];
    let beats = bars as usize * meter.beats_per_bar() as usize;
    let beat = 60. / (60. + 120. * r.u());
    let length = beat * beats as f64;
    let rounds = if mode < 2 { 1 } else { 2 };
    let error = r.u() * 0.65 - 0.25;
    let sd = 0.008 + 0.012 * r.u();
    let drift = (r.u() - 0.5) * 0.02;
    let intro = if mode == 3 { 3.6 } else { 1.3 };
    let press = intro + length * rounds as f64 + error;
    let mut samples = vec![0.; ((press + 0.3) * RATE) as usize];
    if mode == 3 {
        for k in 0..12 {
            let note = 40 + r.pick(25) as i32;
            let at = 0.8 + 0.22 * k as f64 + 0.035 * r.normal();
            pluck(r, &mut samples, at, note, 0.4, 0.28, false);
        }
    }
    let sub = if meter.num() == 6 { 3 } else { 2 };
    let mut pattern = vec![];
    for k in 0..beats * sub {
        let down = k % sub == 0;
        if k > 0
            && match style {
                1 | 2 => false,
                4 => !down || r.u() < 0.32,
                _ => r.u() < if down { 0.12 } else { 0.33 },
            }
        {
            continue;
        }
        let root = [40, 43, 45, 47, 48, 50, 52][r.pick(7)];
        let note = match style {
            2 => [40, 47, 52, 55, 59, 64][r.pick(6)],
            4 => root + 12,
            _ => root,
        };
        let mut pos = k as f64 / sub as f64;
        if style == 3 && sub == 2 && !down {
            pos += 1. / 6.;
        }
        pattern.push((pos, note, if down { 1. } else { 0.65 }));
    }
    let mut start = 0.;
    for cycle in 0..=rounds {
        for &(pos, note, accent) in &pattern {
            if cycle == rounds && (mode != 1 || pos > 0.) {
                break;
            }
            let phase = (cycle as f64 + pos / beats as f64) / rounds as f64;
            let at = intro
                + length * rounds as f64 * (phase + 0.5 * drift * phase * (phase - 1.))
                + r.normal() * sd;
            if cycle + 1 == rounds && pos == 0. {
                start = at;
            }
            let amp = accent * (0.25 + 0.5 * r.u()) as f32;
            let strings: &[i32] = match style {
                0 => &[0, 7, 12, 16],
                5 => &[0, 7, 12],
                _ => &[0],
            };
            for (j, &offset) in strings.iter().enumerate() {
                let onset = at + j as f64 * (0.002 + r.u() * 0.003);
                let duration = match style {
                    0 | 1 => 0.13,
                    2 => 1.4,
                    4 => beat * 1.4,
                    _ => beat * 0.42,
                };
                pluck(r, &mut samples, onset, note + offset, amp, duration, style <= 1);
            }
        }
    }
    if style == 5 {
        for x in &mut samples {
            *x = (*x * 14.).clamp(-0.8, 0.8) + (r.u() as f32 - 0.5) * 0.014;
        }
    }
    Take { samples, rate: RATE as u32, meter, bars, start, length, press }
}

fn main() {
    let now = Instant::now();
    let seed = std::env::args().nth(2).map(|x| x.parse().unwrap()).unwrap_or(9137);
    println!("seed {seed}, percentages in disjoint bins, None is a count included in misses");
    let mut r = Rng(seed);
    let mut table = Table::new();
    for (style, name) in STYLES.iter().enumerate() {
        for (mode, kind) in ["once", "once + downbeat", "twice", "noodle + twice"].iter().enumerate() {
            for i in 0..24 {
                let take = synth(&mut r, style, mode, i);
                measure(&mut table, &[&format!("{name}/{kind}"), kind, "generated"], take);
            }
        }
    }
    print(table);
    minute(&mut r);
    if let Some(path) = std::env::args()
        .nth(1)
        .filter(|p| Path::new(p).join("audio").is_dir() && Path::new(p).join("annotation").is_dir())
    {
        guitarset(Path::new(&path), &mut r);
    } else {
        println!("GuitarSet skipped");
    }
    println!("wall {:.2}s", now.elapsed().as_secs_f64());
}

fn minute(r: &mut Rng) {
    for rate in [44100u32, 48000, 96000, 192000] {
        let mut fold = HopFold::new(rate);
        let mut h = vec![];
        for i in 0..rate * 60 {
            let x = if i % (rate / 10) < rate / 20 { r.u() as f32 - 0.5 } else { 0. };
            if let Some(hop) = fold.push([x, x]) {
                h.push(hop);
            }
        }
        let mut times = [0.; 5];
        for t in &mut times {
            let before = Instant::now();
            std::hint::black_box(find(&h, rate, h.len(), Meter::FOUR_FOUR, None));
            *t = before.elapsed().as_secs_f64() * 1000.;
        }
        times.sort_by(f64::total_cmp);
        println!("60s dense attacks {rate} Hz, find median/max {:.2}/{:.2} ms", times[2], times[4]);
    }
}

// Move each pluck by up to 6 ms. Crossfade before the pick, keeping its pitch intact.
fn retime(r: &mut Rng, cut: &[f32], onsets: &[usize]) -> Vec<f32> {
    let mut result = cut.to_vec();
    let mut previous = 0;
    let mut from = 0;
    let mut shift = r.pick(529) as isize - 264;
    // Group strings picked together into a single strum.
    for &note in onsets.iter().chain(std::iter::once(&cut.len())) {
        let to = if note == cut.len() { note } else { note.saturating_sub(750) };
        if to < from + 650 && to != cut.len() {
            continue;
        }
        for (i, x) in result.iter_mut().enumerate().take(to).skip(from) {
            let sample = |d: isize| cut[i.saturating_add_signed(d).min(cut.len() - 1)];
            let f = ((i - from) as f32 / 320.).min(1.);
            *x = sample(previous) * (1. - f) + sample(shift) * f;
        }
        previous = shift;
        shift = r.pick(529) as isize - 264;
        from = to;
    }
    result
}

fn wav(path: &Path) -> Vec<f32> {
    let bytes = fs::read(path).unwrap();
    // GuitarSet microphone mixes are mono PCM16.
    assert_eq!(&bytes[20..28], &[1, 0, 1, 0, 68, 172, 0, 0]);
    assert_eq!(&bytes[34..36], &[16, 0]);
    let mut i = 12;
    loop {
        let n = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().unwrap()) as usize;
        if &bytes[i..i + 4] == b"data" {
            return bytes[i + 8..i + 8 + n]
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.)
                .collect();
        }
        i += 8 + n + n % 2;
    }
}

fn guitarset(folder: &Path, r: &mut Rng) {
    let mut files: Vec<_> = fs::read_dir(folder.join("audio"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "wav"))
        .collect();
    files.sort();
    println!("GuitarSet, {} recordings. Adjacent means same annotated chord sequence.", files.len());
    let mut table = Table::new();
    for path in files {
        let stem = path.file_stem().unwrap().to_str().unwrap().trim_end_matches("_mix");
        let bpm = stem.split('-').nth(1).unwrap().parse::<f64>().unwrap();
        let part = stem.rsplit('_').next().unwrap();
        let audio = wav(&path);
        let jams: Value = serde_json::from_slice(
            &fs::read(folder.join("annotation").join(format!("{stem}.jams"))).unwrap(),
        )
        .unwrap();
        let annotations = jams["annotations"].as_array().unwrap();
        let data = |kind: &str| {
            annotations.iter().find(|a| a["namespace"] == kind).unwrap()["data"].as_array().unwrap()
        };
        let time = |v: &Value| v["time"].as_f64().unwrap();
        let mut beats: Vec<_> = data("beat_position").iter().map(time).collect();
        let chords = data("chord");
        let harmony: Vec<_> = beats
            .iter()
            .map(|t| chords.partition_point(|c| time(c) <= t + 0.001))
            .map(|i| &chords[i.saturating_sub(1)]["value"])
            .collect();
        let mut notes: Vec<_> = annotations
            .iter()
            .filter(|a| a["namespace"] == "note_midi")
            .flat_map(|a| a["data"].as_array().unwrap())
            .map(time)
            .collect();
        notes.sort_by(f64::total_cmp);
        beats.push(beats.last().unwrap() + 60. / bpm);
        let frame = |t: f64| (t * RATE).round() as usize;
        for bars in [1, 2, 4] {
            let n = bars * 4;
            let mut adjacent = Vec::new();
            let mut cuts = Vec::new();
            for i in (0..=harmony.len() - n).step_by(4) {
                if frame(beats[i + n]) > audio.len() {
                    continue;
                }
                cuts.push(i);
                if i + 2 * n <= harmony.len()
                    && frame(beats[i + 2 * n]) <= audio.len()
                    && harmony[i..i + n] == harmony[i + n..i + 2 * n]
                {
                    adjacent.push(i);
                }
            }
            let (kind, choices) =
                if adjacent.is_empty() { ("retimed", cuts) } else { ("adjacent", adjacent) };
            let i = choices[r.pick(choices.len())];
            let a = frame(beats[i]);
            let b = frame(beats[i + n]);
            let length = (b - a) as f64 / RATE;
            let mut samples = vec![0.; frame(1.25)];
            samples.extend_from_slice(&audio[a..b]);
            if kind == "adjacent" {
                samples.extend_from_slice(&audio[b..frame(beats[i + 2 * n])]);
            } else {
                let onsets: Vec<_> =
                    notes.iter().map(|&t| frame(t)).filter(|t| (a..b).contains(t)).map(|t| t - a).collect();
                samples.extend(retime(r, &audio[a..b], &onsets));
            }
            let start = 1.25 + length;
            let press = start + length + r.u() * 0.65 - 0.25;
            samples.resize(frame(press + 0.3), 0.);
            measure(
                &mut table,
                &[&format!("{kind} {part} {bars} bar"), kind, "GuitarSet"],
                Take {
                    samples,
                    rate: RATE as u32,
                    meter: Meter::FOUR_FOUR,
                    bars: bars as u32,
                    start,
                    length,
                    press,
                },
            );
        }
    }
    print(table);
}
