//! Tone's `Filter` (`component/filter/Filter.js`, Tone 15.1.22): one or two cascaded Blink biquads whose
//! frequency and Q follow Tone [`Signal`]s.
//!
//! Tone connects a Signal into a param with `connectSignal`: the param's own schedule is cancelled and
//! set to 0 at time 0, and the Signal's output sums in. So each biquad param is its Signal, and is always
//! sample-accurate: Blink computes the biquad coefficients per frame whenever a Signal moves inside a
//! quantum (a ramp), once per quantum otherwise.
//!
//! Tone builds one BiquadFilterNode per cascade stage, each with the same connections, so every stage has
//! the same coefficients: they are computed once here and each stage keeps its own memory. Tone's detune
//! and gain Signals rest at 0 in every filter the app builds (and neither type reads its gain), and its
//! input and output Gains are unity copies: all are left out.

use super::biquad::{Biquad, Coefficients, FilterType};
use super::param::{Units, QUANTUM};
use super::signal::Signal;

/// The longest cascade a production path builds (Tone's -24 dB rolloff).
const MAX_STAGES: usize = 2;

/// Tone's `Filter` on a mono signal.
pub struct Filter {
    pub frequency: Signal,
    pub q: Signal,
    kind: FilterType,
    nyquist: f64,
    coefficients: Coefficients,
    stages: [Biquad; MAX_STAGES],
    count: usize,
}

impl Filter {
    /// `new Filter({ type, frequency, Q, rolloff })` built while `frame` renders; `stages` is the rolloff,
    /// 12 dB each.
    pub fn new(sample_rate: f32, kind: FilterType, frequency: f64, q: f64, stages: usize, frame: u64) -> Self {
        assert!((1..=MAX_STAGES).contains(&stages), "one or two stages");
        Filter {
            frequency: Signal::new(sample_rate, Units::Frequency, frequency, frame),
            q: Signal::new(sample_rate, Units::Positive, q, frame),
            kind,
            nyquist: 0.5 * sample_rate as f64,
            coefficients: Coefficients::new(),
            stages: [Biquad::default(); MAX_STAGES],
            count: stages,
        }
    }

    /// Render the Signals for the quantum at `quantum_start` and update the coefficients.
    pub fn begin_quantum(&mut self, quantum_start: u64) {
        self.begin_quantum_driven(quantum_start, None);
    }

    /// [`Filter::begin_quantum`] with a signal connected into `frequency` (an envelope driving the
    /// cutoff: `connectSignal` overrides the Signal, see [`ToneParam::connect_signal`]).
    ///
    /// [`ToneParam::connect_signal`]: super::param::ToneParam::connect_signal
    pub fn begin_quantum_driven(&mut self, quantum_start: u64, frequency: Option<&[f32; QUANTUM]>) {
        let q = self.q.process(quantum_start, None);
        let frequency = self.frequency.process(quantum_start, frequency);
        let constant = |values: &[f32; QUANTUM]| values.iter().all(|&v| v == values[0]);
        self.coefficients.per_frame = !(constant(frequency) && constant(q));
        let needed = if self.coefficients.per_frame { QUANTUM } else { 1 };
        for (k, (&f, &q)) in frequency.iter().zip(q).take(needed).enumerate() {
            self.coefficients.set(k, self.kind, f as f64 / self.nyquist, q as f64);
        }
    }

    /// Clear every stage's memory: the next frame filters as if the input before it were silence (no
    /// Blink counterpart: the engine's session boundary, `fx::FxChain::clear_history`).
    pub fn clear_memory(&mut self) {
        self.stages = Default::default();
    }

    /// Filter frames `at..at + source.len()` of the current quantum through the cascade.
    pub fn process(&mut self, at: usize, source: &[f32], dest: &mut [f32]) {
        dest.copy_from_slice(source);
        for s in self.stages[..self.count].iter_mut() {
            s.process(&self.coefficients, at, dest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48000.0;

    #[test]
    fn a_moving_cutoff_gives_per_frame_coefficients_and_a_resting_one_a_single_set() {
        let input: Vec<f32> = (0..QUANTUM).map(|k| ((k * 37 % 19) as f32 - 9.0) / 9.0).collect();
        let mut filter = Filter::new(RATE, FilterType::Lowpass, 350.0, 1.0, 1, 0);
        filter.frequency.param.connect_signal(true, 0);
        let ramp: [f32; QUANTUM] = std::array::from_fn(|k| 500.0 + k as f32);
        filter.begin_quantum_driven(0, Some(&ramp));
        assert!(filter.coefficients.per_frame);
        filter.begin_quantum_driven(128, Some(&[800.0; QUANTUM]));
        assert!(!filter.coefficients.per_frame);
        // The driving signal replaces the filter's own 350 Hz.
        let mut want = Coefficients::new();
        want.set(0, FilterType::Lowpass, 800.0 / 24000.0, 1.0);
        let (mut got, mut expected) = (vec![0.0f32; QUANTUM], input.clone());
        filter.process(0, &input, &mut got);
        Biquad::default().process(&want, 0, &mut expected);
        assert_eq!(got, expected);
    }

    #[test]
    fn any_split_of_a_quantum_renders_the_same() {
        let input: Vec<f32> = (0..QUANTUM).map(|k| ((k * 37 % 19) as f32 - 9.0) / 9.0).collect();
        let render = |split: usize| {
            let mut filter = Filter::new(RATE, FilterType::Highpass, 350.0, 1.0, 2, 0);
            filter.begin_quantum(0);
            let mut out = vec![0.0f32; QUANTUM];
            filter.process(0, &input[..split], &mut out[..split]);
            filter.process(split, &input[split..], &mut out[split..]);
            out
        };
        let whole = render(QUANTUM);
        for split in [1, 5, 64, 127] {
            assert_eq!(render(split), whole);
        }
    }
}
