//! Streaming onset times for KEEP. Compare adjacent 12.5 ms windows in four bands.
//! The audio callback never searches the PCM tape or allocates to answer a press.
use crate::grid::Frame;

const QUIET_MS: Frame = 1500;
const NO_ATTACK_MS: Frame = 4000;
const HOPS: usize = 5;
const HISTORY: usize = 2048; // over 90 s even at one attack every 45 ms
const QUIET_BINS: usize = QUIET_MS as usize / 25;

#[derive(Clone, Copy, Default)]
struct Hit {
    at: Frame,
    level: f32,
    preceding: f32,
    flux: f32,
}

pub(crate) struct Phrase {
    pub first: Frame,
    pub last: Frame,
    // After four seconds with no picks, a still-ringing chord can end on
    // the next downbeat even though a new phrase starts with that pick.
    pub ringing_from: Option<Frame>,
}

pub(crate) struct Hits {
    rate: Frame,
    hop: usize,
    used: usize,
    low: [[f32; 3]; 2],
    coef: [f32; 3],
    sum: [f32; 4],
    bands: [[f32; 4]; HOPS * 2],
    index: usize,
    peak: f32,
    levels: [f32; QUIET_BINS],
    bin: usize,
    ring: Box<[Hit]>,
    count: usize,
}

impl Hits {
    pub fn new(rate: u32) -> Self {
        Self {
            rate: rate as Frame,
            hop: ((rate as usize + 200) / 400).max(1),
            used: 0,
            low: [[0.; 3]; 2],
            coef: [180., 750., 3200.].map(|hz| 1. - (-std::f32::consts::TAU * hz / rate as f32).exp()),
            sum: [0.; 4],
            bands: [[0.; 4]; HOPS * 2],
            index: 0,
            peak: 0.,
            levels: [0.; QUIET_BINS],
            bin: 0,
            ring: vec![Hit::default(); HISTORY].into_boxed_slice(),
            count: 0,
        }
    }

    pub fn cut(&mut self) {
        self.used = 0;
        self.low = [[0.; 3]; 2];
        self.sum = [0.; 4];
        self.bands.fill([0.; 4]);
        self.index = 0;
        self.peak = 0.;
        self.levels.fill(0.);
        self.bin = 0;
        self.count = 0;
    }

    pub fn push(&mut self, start: Frame, input: &[[f32; 2]]) {
        for (i, pair) in input.iter().enumerate() {
            // Fold energies, not samples: a wide stereo patch can cancel in mono.
            for (low, &x) in self.low.iter_mut().zip(pair) {
                for (v, k) in low.iter_mut().zip(self.coef) {
                    *v += k * (x - *v);
                }
                let [a, b, c] = *low;
                for (s, y) in self.sum.iter_mut().zip([a, b - a, c - b, x - c]) {
                    *s += y * y;
                }
            }
            self.used += 1;
            if self.used == self.hop {
                self.used = 0;
                self.fold(start + i as Frame + 1);
            }
        }
    }

    fn fold(&mut self, now: Frame) {
        for v in self.low.iter_mut().flatten() {
            if v.abs() < 1e-20 {
                *v = 0.;
            }
        }
        self.bands[self.index % (2 * HOPS)] = std::mem::take(&mut self.sum);
        self.index += 1;
        let mut before = [0.; 4];
        let mut after = [0.; 4];
        for n in 0..HOPS {
            for k in 0..4 {
                before[k] += self.bands[(self.index + n) % (2 * HOPS)][k];
                after[k] += self.bands[(self.index + n + HOPS) % (2 * HOPS)][k];
            }
        }
        let energy = after.iter().sum::<f32>();
        let norm = (2 * self.hop * HOPS) as f32;
        self.peak = (self.peak * 0.998).max(energy);
        let floor = (self.peak * 0.0001).max(norm * 1e-7);
        let mut flux = 0.;
        for k in 0..4 {
            let rise = after[k] - before[k] * 1.6;
            if rise > 0. {
                flux += (rise / (floor + before[k])).ln_1p() * if k >= 2 { 1.5 } else { 1. };
            }
        }
        let at = now - (self.hop * HOPS) as Frame;
        if flux >= 3. && energy >= norm * 1e-6 && self.index >= HOPS {
            let new = self.count == 0 || at - self.ring[(self.count - 1) % HISTORY].at >= self.rate * 45 / 1000;
            if new {
                self.count += 1;
            }
            let hit = &mut self.ring[(self.count - 1) % HISTORY];
            if new || flux > hit.flux {
                let preceding = self.levels.iter().copied().fold(0., f32::max);
                *hit = Hit { at, level: energy, preceding, flux };
            }
        }
        // Keep the preceding sound level on the same time axis as the candidate.
        if self.index % (2 * HOPS) == 0 {
            self.bin = (self.bin + 1) % QUIET_BINS;
            self.levels[self.bin] = 0.;
        }
        self.levels[self.bin] = self.levels[self.bin].max(before.iter().sum());
    }

    pub fn phrase(&self, oldest: Frame) -> Option<Phrase> {
        // A noise floor that starts along with the tape looks like an attack.
        // Demand -46 dBFS there and for a change of playing level.
        let floor = (self.hop * HOPS * 2) as f32 * 0.005_f32.powi(2);
        let gap = self.rate * NO_ATTACK_MS / 1000;
        let mut phrase: Option<Phrase> = None;
        let mut softer: Option<Hit> = None;
        let mut typical = 0.;
        for i in self.count.saturating_sub(HISTORY)..self.count {
            let hit = self.ring[i % HISTORY];
            if hit.at < oldest || (hit.at - oldest < self.rate / 50 && hit.level < floor) {
                continue;
            }
            let Some(prev) = &mut phrase else {
                phrase = Some(Phrase { first: hit.at, last: hit.at, ringing_from: None });
                typical = hit.level;
                continue;
            };
            let quiet = hit.preceding < typical * 0.003;
            let rest = hit.at - prev.last >= gap || quiet;
            // About -18 dB. One touch cannot move the landing. A pair
            // separated by at least 250 ms can confirm a change of level.
            if hit.level < typical * 0.016 {
                if hit.level < floor {
                    continue;
                }
                if let Some(start) = softer {
                    let apart = hit.at - start.at;
                    if apart < self.rate / 4 {
                        continue;
                    }
                    if apart < gap {
                        if start.at - prev.last >= gap || start.preceding < typical * 0.003 {
                            prev.first = start.at;
                        }
                        prev.last = hit.at;
                        prev.ringing_from = None;
                        typical = (start.level + hit.level) * 0.5;
                        softer = None;
                        continue;
                    }
                }
                softer = Some(hit);
                continue;
            }
            softer = None;
            if rest {
                prev.ringing_from = (!quiet).then_some(prev.first);
                prev.first = hit.at;
                typical = hit.level;
            } else {
                // Keep the preceding chord across the strings of a strum.
                // Only keep_plan knows when the quarter-beat grace has ended.
                typical += (hit.level - typical) * 0.25;
            }
            prev.last = hit.at;
        }
        phrase
    }

    pub fn live_first(&self, oldest: Frame, now: Frame) -> Option<Frame> {
        let phrase = self.phrase(oldest)?;
        (now - phrase.last < self.rate * NO_ATTACK_MS / 1000).then_some(phrase.first)
    }

    pub fn audible(&self) -> bool {
        self.peak >= (self.hop * HOPS * 2) as f32 * 0.005_f32.powi(2)
    }
}
