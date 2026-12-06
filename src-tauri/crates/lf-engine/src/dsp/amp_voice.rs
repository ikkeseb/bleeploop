//! The captured amp voices: Neural Amp Modeler captures of three amps (a clean amp, a crunch amp and a
//! high-gain lead amp), each as the amp alone and as the amp into a miked cabinet, run by `nam-rs` at
//! the host rate. The captures are local files, not part of the repository: a build embeds them when
//! all six are in `assets/amp/` (`build.rs` sets `lf_amp_captures`; `LF_AMP_CAPTURES=0` builds as if
//! they were absent), and without them Clean, Crunch and Lead play the hand-built amp
//! ([`super::amp::CAPTURES`]). To supply your own: `clean.nam`, `crunch.nam` and `lead.nam` the amp
//! alone, `clean-cab.nam`, `crunch-cab.nam` and `lead-cab.nam` the same amp with its cabinet, each a
//! 48 kHz NAM model (a slimmable container plays its full-width submodel). The drive ranges and makeup
//! below are measured for the captures this was tuned on. They are parsed once per process and built per
//! amp (all allocation is in [`Voices::new`]).
//!
//! GAIN drives the capture's input, linear in dB over a per-voice range. After the capture: a 10 Hz
//! DC blocker (the captures' output offset moves with the signal), a ±6 dB post EQ (low shelf 120 Hz,
//! bell 750 Hz Q 0.8, high shelf 3.2 kHz), then a static makeup per capture and GAIN position that
//! holds the loudness across the GAIN sweep and level-matches the voices to the hand-built amp at
//! default knobs (measured on real DI guitar, within 1.5 dB RMS). Switching voice or cabinet runs
//! the incoming capture, reset to its settled state, muted for 50 ms before a 20 ms linear
//! crossfade, so the onset of its history never sounds. Only the playing source runs, and the
//! incoming one during a switch.

// No voice routes here any more since the amp's own Clean, Crunch and Lead; the module goes next.
#![allow(dead_code)]

use super::amp::{flush, pole, Pole, BLOCK};
use nam_rs::{Model, ModelConfig, NamModel};
use std::f64::consts::{LN_10, PI};
use std::sync::OnceLock;

/// Captures in source order: per voice, the amp alone, then the amp with its cabinet.
#[cfg(lf_amp_captures)]
static FILES: &[&[u8]] = &[
    include_bytes!("../../assets/amp/clean.nam"),
    include_bytes!("../../assets/amp/clean-cab.nam"),
    include_bytes!("../../assets/amp/crunch.nam"),
    include_bytes!("../../assets/amp/crunch-cab.nam"),
    include_bytes!("../../assets/amp/lead.nam"),
    include_bytes!("../../assets/amp/lead-cab.nam"),
];
#[cfg(not(lf_amp_captures))]
static FILES: &[&[u8]] = &[];

/// GAIN 0 and 10 as input drive into each voice's capture, in dB.
const DRIVE_DB: [(f64, f64); 3] = [(-24.0, 0.0), (-24.0, 6.0), (-30.0, 6.0)];

/// Makeup in dB per capture (source order) at GAIN 0, 1, … 10, interpolated linearly between:
/// each capture's mean RMS over seven real DI clips (peaks −5 to −11 dBFS) brought to the hand-built
/// amp's at default knobs with the same cabinet setting.
const MAKEUP_DB: [[f64; 11]; 6] = [
    [24.8, 22.4, 20.0, 17.6, 15.2, 12.8, 10.6, 8.4, 6.4, 4.7, 3.2],
    [22.6, 20.2, 17.8, 15.4, 13.1, 10.7, 8.4, 6.2, 4.2, 2.4, 0.9],
    [15.5, 13.0, 10.7, 8.7, 6.9, 5.4, 4.3, 3.4, 2.7, 2.2, 1.7],
    [14.2, 11.7, 9.4, 7.4, 5.6, 4.2, 3.1, 2.3, 1.7, 1.3, 1.0],
    [3.4, 2.9, 2.4, 2.1, 1.8, 1.5, 1.4, 1.3, 1.2, 1.1, 0.9],
    [1.5, 1.1, 0.7, 0.4, 0.2, 0.0, -0.1, -0.2, -0.2, -0.3, -0.4],
];

const RUN_IN_S: f64 = 0.05;
const FADE_S: f64 = 0.02;

fn parsed() -> &'static [NamModel] {
    static PARSED: OnceLock<Vec<NamModel>> = OnceLock::new();
    PARSED.get_or_init(|| {
        FILES
            .iter()
            .map(|&bytes| {
                let file = NamModel::from_slice(bytes).expect("an embedded capture parses");
                // A slimmable container lists its submodels by width, the full model last.
                match file.config {
                    ModelConfig::Slimmable(config) => {
                        config.submodels.into_iter().last().expect("a submodel").model
                    }
                    _ => file,
                }
            })
            .collect()
    })
}

/// What the amp plays: the hand-built chain or one capture (an index in [`FILES`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Classic,
    Capture(usize),
}

/// A switch between two sources: the incoming one runs muted, then fades in.
pub(super) struct Switch {
    pub(super) from: Source,
    pub(super) to: Option<Source>,
    count: u32,
    run_in: u32,
    fade: u32,
}

impl Switch {
    pub(super) fn new(rate: f64, source: Source) -> Self {
        Self {
            from: source,
            to: None,
            count: 0,
            run_in: (RUN_IN_S * rate) as u32,
            fade: (FADE_S * rate) as u32,
        }
    }

    /// Jump to `source` with no fade.
    pub(super) fn settle(&mut self, source: Source) {
        self.from = source;
        self.to = None;
    }

    /// At a block's start: start a switch toward `want`, retarget one still muted, or cancel one
    /// that `want` takes back. Returns the source to reset before it runs.
    pub(super) fn begin(&mut self, want: Source) -> Option<Source> {
        match self.to {
            None if want != self.from => {
                self.to = Some(want);
                self.count = 0;
                Some(want)
            }
            Some(to) if to != want && self.count < self.run_in => {
                if want == self.from {
                    self.to = None;
                    None
                } else {
                    self.to = Some(want);
                    self.count = 0;
                    Some(want)
                }
            }
            _ => None,
        }
    }

    /// The incoming source's weight at the next frame (0 with no switch running).
    #[inline]
    pub(super) fn step(&mut self) -> f32 {
        if self.to.is_none() {
            return 0.0;
        }
        self.count = self.count.saturating_add(1);
        (self.count.saturating_sub(self.run_in) as f32 / self.fade.max(1) as f32).min(1.0)
    }

    /// At a block's end: a finished fade hands over to the incoming source.
    pub(super) fn end(&mut self) {
        if self.count >= self.run_in + self.fade {
            if let Some(to) = self.to.take() {
                self.from = to;
            }
        }
    }

    pub(super) fn runs(&self, source: Source) -> bool {
        self.from == source || self.to == Some(source)
    }

    /// Whether a capture other than `capture` plays, so the post chain is already running.
    pub(super) fn runs_other_capture(&self, capture: usize) -> bool {
        matches!(self.from, Source::Capture(c) if c != capture)
    }

    pub(super) fn runs_capture(&self) -> bool {
        matches!(self.from, Source::Capture(_)) || matches!(self.to, Some(Source::Capture(_)))
    }
}

// Simper's trapezoidal SVF, mixed to a shelf or a bell.
#[derive(Clone, Copy, Default)]
struct Band {
    a1: f64,
    a2: f64,
    a3: f64,
    m0: f64,
    m1: f64,
    m2: f64,
}

impl Band {
    fn new(kind: usize, tune: f64, db: f64) -> Self {
        let a = (db * LN_10 / 40.0).exp();
        let (g, k, m0, m1, m2) = match kind {
            // Low shelf, Q 0.7071.
            0 => {
                let k = std::f64::consts::SQRT_2;
                (tune / a.sqrt(), k, 1.0, k * (a - 1.0), a * a - 1.0)
            }
            // Bell, Q 0.8.
            1 => {
                let k = 1.0 / (0.8 * a);
                (tune, k, 1.0, k * (a * a - 1.0), 0.0)
            }
            // High shelf, Q 0.7071.
            _ => {
                let k = std::f64::consts::SQRT_2;
                (tune * a.sqrt(), k, a * a, k * (1.0 - a) * a, 1.0 - a * a)
            }
        };
        let a1 = 1.0 / (1.0 + g * (g + k));
        Self {
            a1,
            a2: g * a1,
            a3: g * g * a1,
            m0,
            m1,
            m2,
        }
    }
}

#[derive(Default)]
struct BandState(f64, f64);

impl BandState {
    #[inline]
    fn tick(&mut self, x: f64, b: &Band) -> f64 {
        let v3 = x - self.1;
        let v1 = b.a1 * self.0 + b.a2 * v3;
        let v2 = self.1 + b.a2 * self.0 + b.a3 * v3;
        self.0 = flush(2.0 * v1 - self.0);
        self.1 = flush(2.0 * v2 - self.1);
        b.m0 * x + b.m1 * v1 + b.m2 * v2
    }
}

const EQ_HZ: [f64; 3] = [120.0, 750.0, 3200.0];

/// BASS, MID or TREBLE (0 to 10, neutral at 5) as the post EQ's gain in dB.
pub(super) fn eq_db(knob: f32) -> f64 {
    1.2 * (f64::from(knob) - 5.0)
}

fn drive_db(capture: usize, tight: f64) -> f64 {
    let (lo, hi) = DRIVE_DB[capture / 2];
    lo + (hi - lo) * tight
}

fn makeup_db(capture: usize, tight: f64) -> f64 {
    let at = (tight * 10.0).clamp(0.0, 10.0);
    let i = (at as usize).min(9);
    let row = &MAKEUP_DB[capture];
    row[i] + (at - i as f64) * (row[i + 1] - row[i])
}

fn amplitude(db: f64) -> f64 {
    (db * LN_10 / 20.0).exp()
}

// One running capture's per-frame gains, recomputed only when GAIN moves.
#[derive(Clone, Copy)]
struct Gains {
    tight: f64,
    drive: f64,
    makeup: f64,
}

impl Gains {
    fn new(capture: usize, tight: f64) -> Self {
        Self {
            tight,
            drive: amplitude(drive_db(capture, tight)),
            makeup: amplitude(makeup_db(capture, tight)),
        }
    }
}

/// The six captures (none in a build without them) and the shared post chain.
pub(super) struct Voices {
    models: Vec<Model>,
    dc_hp: f64,
    dc: Pole,
    glide: f64,
    tune: [f64; 3],
    eq_target: [f64; 3],
    eq_db: [f64; 3],
    bands: [Band; 3],
    eq: [BandState; 3],
    buffer: [f32; BLOCK],
    sum: [f64; BLOCK],
}

impl Voices {
    pub(super) fn new(rate: f64, glide: f64) -> Self {
        let files = parsed();
        let tune = EQ_HZ.map(|hz| (PI * hz / rate).tan());
        Self {
            models: files
                .iter()
                .map(|file| Model::from_nam(file).expect("an embedded capture builds"))
                .collect(),
            dc_hp: pole((PI * 10.0 / rate).tan()),
            dc: Pole::default(),
            glide,
            tune,
            eq_target: [0.0; 3],
            eq_db: [0.0; 3],
            bands: std::array::from_fn(|i| Band::new(i, tune[i], 0.0)),
            eq: Default::default(),
            buffer: [0.0; BLOCK],
            sum: [0.0; BLOCK],
        }
    }

    pub(super) fn set_eq(&mut self, db: [f64; 3]) {
        self.eq_target = db;
    }

    /// Return a capture to its settled state (allocation-free: a copy of the state kept at build).
    pub(super) fn reset_capture(&mut self, capture: usize) {
        self.models[capture].reset();
    }

    /// Clear the post chain's memories: the captured path starts again beside the hand-built amp.
    pub(super) fn reset_post(&mut self) {
        self.dc = Pole::default();
        self.eq = Default::default();
    }

    /// Clear every capture and the post chain; the EQ lands on its target.
    pub(super) fn reset(&mut self) {
        for model in &mut self.models {
            model.reset();
        }
        self.dc = Pole::default();
        self.eq = Default::default();
        self.eq_db = self.eq_target;
        self.bands = std::array::from_fn(|i| Band::new(i, self.tune[i], self.eq_db[i]));
    }

    /// Render one block of the captured path. `input` is the gated (and pedal-mixed) signal, `tight`
    /// GAIN / 10 and `trim` the output level per frame, `fade` the incoming source's weight. A switch
    /// between two captures is folded in; one against the hand-built amp is the caller's to weigh.
    pub(super) fn render(
        &mut self,
        switch: &Switch,
        input: &[f32],
        tight: &[f64],
        trim: &[f64],
        fade: &[f32],
        out: &mut [f32],
    ) {
        let n = input.len();
        let against_classic =
            switch.from == Source::Classic || switch.to == Some(Source::Classic);
        let sum = &mut self.sum[..n];
        sum.fill(0.0);
        for (source, incoming) in [(Some(switch.from), false), (switch.to, true)] {
            let Some(Source::Capture(capture)) = source else {
                continue;
            };
            let buffer = &mut self.buffer[..n];
            let mut gains = Gains::new(capture, tight[0]);
            for i in 0..n {
                if tight[i] != gains.tight {
                    gains = Gains::new(capture, tight[i]);
                }
                buffer[i] = (f64::from(input[i]) * gains.drive) as f32;
            }
            self.models[capture].process_buffer(buffer);
            let mut gains = Gains::new(capture, tight[0]);
            for i in 0..n {
                if tight[i] != gains.tight {
                    gains = Gains::new(capture, tight[i]);
                }
                // Against the hand-built amp the caller fades the whole captured path, post chain
                // and all, so the filters' tail fades with it.
                let weight = match (incoming, switch.to.is_some()) {
                    _ if against_classic => 1.0,
                    (true, _) => f64::from(fade[i]),
                    (false, true) => 1.0 - f64::from(fade[i]),
                    (false, false) => 1.0,
                };
                // A non-finite model output would poison the post chain for good.
                let y = f64::from(buffer[i]);
                let y = if y.is_finite() { y.clamp(-16.0, 16.0) } else { 0.0 };
                sum[i] += weight * gains.makeup * y;
            }
        }
        for i in 0..n {
            if self.eq_db != self.eq_target {
                for b in 0..3 {
                    let db = self.eq_db[b] + self.glide * (self.eq_target[b] - self.eq_db[b]);
                    self.eq_db[b] = if (db - self.eq_target[b]).abs() < 1e-9 {
                        self.eq_target[b]
                    } else {
                        db
                    };
                    self.bands[b] = Band::new(b, self.tune[b], self.eq_db[b]);
                }
            }
            let x = self.sum[i];
            let x = x - self.dc.low(x, self.dc_hp);
            let x = self.eq[0].tick(x, &self.bands[0]);
            let x = self.eq[1].tick(x, &self.bands[1]);
            let x = self.eq[2].tick(x, &self.bands[2]);
            out[i] = flush(x * trim[i]) as f32;
        }
    }
}
