//! KEEP. Only the streaming reduction runs on the audio thread.
//! The search works in milliseconds, retaining fractional periods until the final cut.
use lf_engine::grid::Meter;

pub const HOP: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hop {
    pub energy: f32,
    pub bands: [f32; 4],
    pub min: f32,
    pub max: f32,
    // Sixteen-frame sums for a coarse pitch comparison off the audio thread.
    pub low: [f32; 8],
}

pub struct HopFold {
    hop: Hop,
    count: usize,
    low: [f32; 3],
    coef: [f32; 3],
}

impl HopFold {
    pub fn new(rate: u32) -> Self {
        Self {
            hop: Hop::default(),
            count: 0,
            low: [0.; 3],
            coef: [180., 750., 3200.].map(|hz| 1. - (-std::f32::consts::TAU * hz / rate as f32).exp()),
        }
    }

    pub fn push(&mut self, [l, r]: [f32; 2]) -> Option<Hop> {
        let x = (l + r) * 0.5;
        let h = &mut self.hop;
        if self.count == 0 {
            h.min = x;
            h.max = x;
        }
        h.min = h.min.min(x);
        h.max = h.max.max(x);
        h.energy += x * x;
        for i in 0..3 {
            self.low[i] += self.coef[i] * (x - self.low[i]);
        }
        h.low[self.count / 16] += x;
        let [a, b, c] = self.low;
        for (sum, y) in h.bands.iter_mut().zip([a, b - a, c - b, x - c]) {
            *sum += y * y;
        }
        self.count += 1;
        if self.count < HOP {
            return None;
        }
        self.count = 0;
        for x in &mut self.low {
            if x.abs() < 1e-20 {
                *x = 0.;
            }
        }
        Some(std::mem::take(h))
    }

    pub fn fold(&mut self, block: &[[f32; 2]], mut emit: impl FnMut(Hop)) {
        for &frame in block {
            if let Some(h) = self.push(frame) {
                emit(h);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Phrase {
    pub start: i64,
    pub end: i64,
    pub bars: u32,
    /// Strength of the evidence for this period, not a calibrated probability.
    pub confidence: f32,
    pub alternatives: Vec<(i64, i64, u32)>,
}

#[derive(Clone, Copy, Debug)]
struct Attack {
    t: f64,
    strength: f64,
    color: [f32; 36],
}

// The same strumming pattern on different chords is only a partial repeat.
fn fingerprint(h: &[Hop], ms: f64) -> [f32; 36] {
    let audio: Vec<_> = h.iter().flat_map(|x| x.low).collect();
    let mut color = [0.; 36];
    let mut norm = 0.;
    for (i, c) in color.iter_mut().enumerate() {
        let lag = (8000. / (ms * 82.407 * 2f64.powf(i as f64 / 12.))).round() as usize;
        if lag == 0 || audio.len() < lag * 2 {
            continue;
        }
        let (mut dot, mut power) = (0., 0.);
        for (&x, &y) in audio.iter().zip(&audio[lag..]) {
            dot += x * y;
            power += x * x + y * y;
        }
        *c = (2. * dot / power.max(1e-15)).max(0.).powi(2);
        norm += *c * *c;
    }
    let scale = 1. / norm.sqrt().max(1e-8);
    color.map(|c| c * scale)
}

fn attacks(h: &[Hop], ms: f64) -> Vec<Attack> {
    let peak = h.iter().map(|x| x.energy).fold(0., f32::max);
    if peak < HOP as f32 * 1e-9 {
        return vec![];
    }
    let width = |time: f64| (time / ms).round().max(1.) as usize;
    let w = width(13.);
    let mut flux = vec![0.; h.len()];
    let mut before = [0.; 4];
    let mut after = [0.; 4];
    for hop in h.iter().take(w) {
        for (s, v) in after.iter_mut().zip(hop.bands) {
            *s += v;
        }
    }
    // Compare adjacent windows. The floor stops a noisy tail voting as loudly as a pick.
    for (i, out) in flux.iter_mut().enumerate() {
        for k in 0..4 {
            let floor = peak * w as f32 * 0.0001;
            let growth = (after[k] - before[k] * 1.6).max(0.) / (floor + before[k].max(0.));
            *out += growth.ln_1p() * if k >= 2 { 1.5 } else { 1. };
            before[k] += h[i].bands[k] - if i >= w { h[i - w].bands[k] } else { 0. };
            after[k] += h.get(i + w).map_or(0., |x| x.bands[k]) - h[i].bands[k];
        }
    }
    let top = flux.iter().copied().fold(0., f32::max);
    let mut out = Vec::new();
    let radius = width(60.);
    for (i, &v) in flux.iter().enumerate() {
        if v < (top * 0.105).max(3.)
            || flux[i.saturating_sub(radius)..i].iter().any(|&x| x >= v)
            || flux[i + 1..(i + radius + 1).min(h.len())].iter().any(|&x| x > v)
        {
            continue;
        }
        let color = fingerprint(&h[i..(i + width(75.)).min(h.len())], ms);
        out.push(Attack { t: (i as f64 + 0.5) * ms, strength: (v / top) as f64, color });
    }
    out
}

fn similarity(a: Attack, b: Attack) -> f64 {
    let dot: f32 = a.color.iter().zip(b.color).map(|(x, y)| x * y).sum();
    if dot == 0. && a.color == [0.; 36] && b.color == [0.; 36] {
        return 0.8;
    }
    dot as f64
}

#[derive(Clone, Copy, Default, Debug)]
struct Repeat {
    len: f64,
    score: f64,
    color: f64,
    pairs: usize,
}

// A lag must explain both the attacks and the holes in the last two passes.
fn compare(notes: &[Attack], end: f64, lag: f64) -> Repeat {
    let lo = notes.partition_point(|a| a.t < end - 2. * lag - 65.);
    let mid = notes.partition_point(|a| a.t < end - lag - 65.);
    let hi = notes.partition_point(|a| a.t < end - 65.);
    let mut j = mid;
    let mut matches = Vec::new();
    for &a in &notes[lo..mid] {
        let t = a.t + lag;
        while j < hi && notes[j].t < t - 80. {
            j += 1;
        }
        if j >= hi {
            break;
        }
        if j + 1 < hi && (notes[j + 1].t - t).abs() < (notes[j].t - t).abs() {
            j += 1;
        }
        if (notes[j].t - t).abs() < 80. {
            matches.push((notes[j].t - a.t, similarity(a, notes[j])));
            j += 1;
        }
    }
    let n = matches.len();
    if n < 2 {
        return Repeat::default();
    }
    let mut len = lag;
    for _ in 0..3 {
        let (mut sw, mut sd) = (0., 0.);
        for &(d, _) in &matches {
            let w = 1. / (1. + ((d - len) / 48.).powi(4));
            sw += w;
            sd += d * w;
        }
        len = sd / sw;
    }
    let mut score = 0.;
    let mut color = 0.;
    for (d, c) in matches {
        color += c;
        score += (0.36 + 0.64 * c) / (1. + ((d - len) / 48.).powi(2));
    }
    Repeat { len, score: score * 2. / (hi - lo) as f64, color: color / n as f64, pairs: n }
}

fn repeated(notes: &[Attack], press: f64, min: f64) -> Repeat {
    let span = press - notes[0].t;
    let max = (span + 490.) * 0.5;
    // Vote in 10 ms bins, then do one-to-one matching only around local maxima.
    let mut bins = vec![0.; (max / 10.) as usize + 2];
    for (i, &b) in notes.iter().enumerate().rev() {
        if b.t < press - max - 450. {
            break;
        }
        for &a in notes[..i].iter().rev() {
            let lag = b.t - a.t;
            if lag > max {
                break;
            }
            if lag < min || b.t < press - lag - 460. {
                continue;
            }
            bins[(lag / 10.).round() as usize] += (0.3 + similarity(a, b)) / lag.sqrt();
        }
    }
    let smooth: Vec<f64> =
        (0..bins.len()).map(|i| bins[i.saturating_sub(4)..(i + 5).min(bins.len())].iter().sum()).collect();
    let mut peaks: Vec<_> =
        (1..bins.len() - 1).filter(|&i| smooth[i] > smooth[i - 1] && smooth[i] >= smooth[i + 1]).collect();
    peaks.sort_unstable_by(|&a, &b| smooth[b].total_cmp(&smooth[a]));
    let mut best = Repeat::default();
    for i in peaks.into_iter().take(48) {
        let lag = i as f64 * 10. + 20.;
        let rounds = (span / lag).round().max(2.);
        let aligned = (span - rounds * lag).abs() < 450.;
        let end = if aligned { notes[0].t + rounds * lag } else { press };
        let mut r = compare(notes, end, lag);
        if r.pairs < 2 {
            continue;
        }
        let error = span - rounds * r.len;
        if (-320.0..460.).contains(&error) {
            r = compare(notes, notes[0].t + rounds * r.len, r.len);
            r.score += if rounds == 2. { 0.13 } else { 0.04 };
        }
        r.score -= 0.24 / r.pairs.max(1) as f64;
        if r.score > best.score {
            best = r;
        }
    }
    // Don't double a phrase when its two halves really do repeat as well.
    while best.len >= 2. * min {
        let half = compare(notes, press, best.len * 0.5);
        let whole = compare(notes, press, best.len);
        if half.pairs < 3 || half.score + 0.025 < whole.score.max(0.7) || half.color + 0.045 < whole.color {
            break;
        }
        best = half;
    }
    best
}

const BARS: [u32; 6] = [1, 2, 4, 8, 3, 6];

fn prior(bpm: f64, bars: u32, hint: Option<f64>) -> f64 {
    let range = (bpm / bpm.clamp(70., 160.)).ln().abs();
    let mut cost = 0.12 * (bpm / 110.).ln().abs() + 0.48 * range;
    if !bars.is_power_of_two() {
        cost += 0.13;
    }
    if let Some(h) = hint {
        cost += 0.8 * (bpm / h).ln().abs().min(1.);
    }
    cost
}

#[derive(Clone, Copy, Debug, Default)]
struct Grid {
    len: f64,
    bars: u32,
    ticks: f64,
    score: f64,
    fit: f64,
}

// Score straight and triplet subdivisions, with extra weight for a counted beat.
fn grid(notes: &[Attack], start: f64, len: f64, meter: Meter, hint: Option<f64>) -> Grid {
    let mut best = Grid { score: -10., ..Grid::default() };
    for bars in BARS {
        let beats = (bars as u64 * meter.beats_per_bar()) as f64;
        let bpm = beats * 60000. / len;
        if !(40.0..=300.).contains(&bpm) {
            continue;
        }
        for sub in [2., 3.] {
            let ticks = beats * sub;
            let step = len / ticks;
            let (mut fit, mut pulse) = (0., 0.);
            for a in notes {
                let x = (a.t - start) / step;
                let k = x.round();
                let w = 1. / (1. + ((x - k) * step / 34.).powi(2));
                fit += w;
                if k % sub == 0. {
                    pulse += w;
                }
            }
            let n = notes.len() as f64;
            fit /= n;
            let compound = meter.pulses_per_beat() == 3;
            let score = fit + 0.19 * pulse / n
                - prior(bpm, bars, hint)
                - if (sub == 3.) != compound { 0.06 } else { 0. };
            if score > best.score {
                best = Grid { len, bars, ticks, score, fit };
            }
        }
    }
    best
}

fn single(notes: &[Attack], press: f64, meter: Meter, hint: Option<f64>) -> Grid {
    let start = notes[0].t;
    let span = press - start;
    let mut best = Grid { score: -10., ..Grid::default() };
    for delta in (-440..=292).step_by(4) {
        let len = span + delta as f64;
        if len < 550. {
            continue;
        }
        let mut g = grid(notes, start, len, meter, hint);
        g.score -= 0.08 * ((delta as f64 + 65.) / 350.).powi(2);
        if let Some(a) = notes.last() {
            let error = a.t - start - len;
            let attack = a.strength * (0.1 + 0.15 * similarity(notes[0], *a));
            g.score += attack / (1. + (error / 35.).powi(2));
            if error > 80. {
                g.score -= 0.18;
            }
        }
        if g.score > best.score {
            best = g;
        }
    }
    if best.ticks == 0. {
        return best;
    }
    // Fit a free intercept: a rushed first note mustn't bias the whole period.
    refine(notes, start, &mut best);
    best
}

fn refine(notes: &[Attack], start: f64, best: &mut Grid) {
    let mut origin = start;
    for _ in 0..4 {
        let (mut sw, mut sx, mut sy, mut sxx, mut sxy) = (0., 0., 0., 0., 0.);
        for a in notes {
            let x = ((a.t - origin) * best.ticks / best.len).round() / best.ticks;
            let w = 1. / (1. + ((a.t - origin - x * best.len) / 48.).powi(4));
            sw += w;
            sx += w * x;
            sy += w * a.t;
            sxx += w * x * x;
            sxy += w * x * a.t;
        }
        let det = sw * sxx - sx * sx;
        if det < 0.01 {
            break;
        }
        let len = (sw * sxy - sx * sy) / det;
        if (len - best.len).abs() > 55. {
            break;
        }
        best.len = len;
        origin = (sy - len * sx) / sw;
    }
}

/// Pass the completed history in time order. An early press can predict an end beyond it.
pub fn find(hops: &[Hop], rate: u32, press: usize, meter: Meter, hint: Option<f64>) -> Option<Phrase> {
    if rate == 0 || press > hops.len() {
        return None;
    }
    let hint = hint.filter(|h| h.is_finite() && *h > 0.);
    let ms = 1000. * HOP as f64 / rate as f64;
    let press = press as f64 * ms;
    let h = &hops[..hops.len().min(((press + 300.) / ms) as usize)];
    let notes = attacks(h, ms);
    let last = notes.last()?;
    if press - last.t > 3200. {
        return None;
    }
    let peak = h.iter().map(|x| x.energy).fold(0., f32::max);
    // Keep the lead-in across ordinary rests, but reset after a long break.
    let mut begin = None;
    for (i, a) in notes.iter().enumerate() {
        let quiet = if begin.is_some() { 2500. } else { 1000. };
        if a.t > press - 600. || a.t < quiet - 15. {
            continue;
        }
        let pre = &h[((a.t - quiet - 16.) / ms) as usize..((a.t - 16.) / ms) as usize];
        if pre.iter().all(|x| x.energy < peak * 0.001) {
            begin = Some(i);
        }
    }
    let notes = &notes[begin.unwrap_or(0)..];
    if notes.len() < 2 {
        return None;
    }
    let beats = meter.beats_per_bar() as f64;
    let r = repeated(notes, press, beats * 300.);
    let first = notes[0].t;
    let repeat = if begin.is_some() {
        r.score > 0.57 && (r.color > 0.59 || (r.pairs * 2 == notes.len() && r.color > 0.48))
    } else {
        r.score > 0.44 && r.color > 0.42
    };
    let (start, g, confidence) = if repeat {
        let cycles = ((press - first) / r.len).round().max(2.);
        let predicted = first + (cycles - 1.) * r.len;
        let anchored = begin.is_some() && (-320.0..470.).contains(&(press - predicted - r.len));
        // Without a quiet lead-in, look for the first corresponding pair near the wrap.
        let target = if anchored { predicted } else { press - r.len };
        let distance = |a: &Attack| {
            let dt = a.t - target;
            if anchored {
                return dt.abs() - 40. * a.strength;
            }
            let other = a.t - r.len;
            let j = notes.partition_point(|b| b.t < other - 65.);
            let paired = notes[j..]
                .iter()
                .take_while(|b| b.t < other + 65.)
                .map(|&b| similarity(*a, b))
                .fold(0., f64::max);
            let outside = (dt + 425.).min(0.).abs() + (dt - 275.).max(0.);
            4. * outside + dt * 0.5 - 90. * a.strength - 320. * paired
        };
        let start = notes.iter().min_by(|a, b| distance(a).total_cmp(&distance(b)))?.t;
        let mid = notes.partition_point(|a| a.t < start - 60.);
        let mut g = grid(&notes[mid..], start, r.len, meter, hint);
        // A steady subdivision across both passes gives an independent slope estimate.
        if g.fit > 0.68 && r.pairs >= 4 && r.color < 0.97 {
            let lo = notes.partition_point(|a| a.t < start - r.len - 60.);
            let mut fitted = g;
            refine(&notes[lo..], start, &mut fitted);
            if (fitted.len - g.len).abs() < 15. {
                g.len = fitted.len;
            }
        }
        (start, g, (r.score - 0.31) * 1.25)
    } else {
        let g = single(notes, press, meter, hint);
        if g.fit < 0.42 || (begin.is_none() && g.fit < 0.62) {
            return None;
        }
        (first, g, 0.66 * g.fit * (notes.len() as f64 / 6.).min(1.))
    };
    if g.bars == 0 {
        return None;
    }
    let frame = |t: f64| (t * rate as f64 / 1000.).round() as i64;
    let start = frame(start - 5.).max(0);
    let len = frame(g.len);
    let end = start + len;
    let mut alternatives = Vec::new();
    let half = g.bars / 2;
    let double = g.bars * 2;
    if g.bars % 2 == 0 && BARS.contains(&half) {
        alternatives.push((start, end, half));
    }
    if BARS.contains(&double) {
        alternatives.push((start, end, double));
    }
    if start >= len && BARS.contains(&double) {
        alternatives.push((start - len, end, double));
    }
    if alternatives.len() < 3 && g.bars % 2 == 0 && BARS.contains(&half) {
        alternatives.push((start + len / 2, end, half));
    }
    Some(Phrase { start, end, bars: g.bars, confidence: confidence.clamp(0., 1.) as f32, alternatives })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn riff(rounds: usize) -> Phrase {
        let mut h = Vec::new();
        let mut fold = HopFold::new(48000);
        for i in 0..60000 + rounds * 96000 {
            let x = if i >= 60000 && [0, 12000, 36000, 48000, 84000].contains(&((i - 60000) % 96000)) {
                1.
            } else {
                0.
            };
            if let Some(hop) = fold.push([x; 2]) {
                h.push(hop);
            }
        }
        find(&h, 48000, h.len(), Meter::FOUR_FOUR, None).unwrap()
    }

    #[test]
    fn twice() {
        let p = riff(2);
        assert!((p.end - p.start - 96000).abs() <= 240);
    }

    #[test]
    fn once() {
        let p = riff(1);
        assert!((p.end - p.start - 96000).abs() <= 240);
    }

    #[test]
    fn silence() {
        assert!(find(&[Hop::default(); 1000], 48000, 1000, Meter::FOUR_FOUR, None).is_none());
    }
}
