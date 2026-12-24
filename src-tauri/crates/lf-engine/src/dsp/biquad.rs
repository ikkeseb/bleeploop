//! Blink's biquad: the lowpass and highpass coefficient formulas and the filter kernel of
//! `platform/audio/biquad.{h,cc}`, at Chromium 153.0.8010.12 (x86 paths). [`super::filter`] owns the
//! per-quantum parameter handling of `modules/webaudio/biquad_filter_handler.cc`.
//!
//! Coefficients are fixed at the quantum's start, one set per frame or one for the quantum, and the kernel
//! runs frame by frame, so any block split of a quantum renders identically.
//!
//! Not ported: the other six filter types (no production path builds one), `getFrequencyResponse`,
//! and the tail time. Blink stops rendering a node whose input has been silent for longer than its
//! tail; here the node always renders, so after its input stops its output decays toward zero instead
//! of cutting to silence below 1/32768. Blink's audio thread runs with the CPU's flush-to-zero on: a
//! float output below `FLT_MIN` is flushed to zero here as it would be there.
//!
//! Ported from Chromium (Blink), Copyright The Chromium Authors, BSD-3-Clause.

use super::fdlibm;
use super::param::QUANTUM;

/// The filter types a production path builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterType {
    Lowpass,
    Highpass,
}

/// Blink's `pow10`: 10^x as `fdlibm::expf(x * ln 10)`, which rounds through float twice.
fn pow10(x: f64) -> f64 {
    // Blink writes ln 10 as 2.30258509299404568402, which is LN_10 as a double.
    fdlibm::expf((x * std::f64::consts::LN_10) as f32) as f64
}

/// Blink's `Biquad`'s coefficients for up to a quantum of frames, normalized by a0.
pub struct Coefficients {
    b0: [f64; QUANTUM],
    b1: [f64; QUANTUM],
    b2: [f64; QUANTUM],
    a1: [f64; QUANTUM],
    a2: [f64; QUANTUM],
    /// Whether [`Biquad::process`] reads a set per frame or the one at index 0.
    pub per_frame: bool,
}

impl Coefficients {
    /// A straight wire.
    pub fn new() -> Self {
        let zero = [0.0; QUANTUM];
        let mut c = Coefficients { b0: zero, b1: zero, b2: zero, a1: zero, a2: zero, per_frame: false };
        c.set_normalized(0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        c
    }

    /// The set at `index`; `cutoff` is normalized to Nyquist, `resonance` is in dB.
    pub fn set(&mut self, index: usize, kind: FilterType, cutoff: f64, resonance: f64) {
        let cutoff = cutoff.clamp(0.0, 1.0);
        let (open, shut) = match kind {
            FilterType::Lowpass => (1.0, 0.0),
            FilterType::Highpass => (0.0, 1.0),
        };
        if cutoff == open {
            // Everything gets through (a highpass's formulas at zero cancel a quadratic against itself).
            self.set_normalized(index, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        } else if cutoff == shut {
            self.set_normalized(index, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        } else {
            let resonance = pow10(resonance / 20.0);
            let theta = std::f64::consts::PI * cutoff;
            let alpha = fdlibm::sin(theta) / (2.0 * resonance);
            let cosw = fdlibm::cos(theta);
            let (beta, b1) = match kind {
                FilterType::Lowpass => ((1.0 - cosw) / 2.0, 1.0 - cosw),
                FilterType::Highpass => ((1.0 + cosw) / 2.0, -(1.0 + cosw)),
            };
            self.set_normalized(index, beta, b1, beta, 1.0 + alpha, -2.0 * cosw, 1.0 - alpha);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn set_normalized(&mut self, index: usize, b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) {
        let a0_inverse = 1.0 / a0;
        self.b0[index] = b0 * a0_inverse;
        self.b1[index] = b1 * a0_inverse;
        self.b2[index] = b2 * a0_inverse;
        self.a1[index] = a1 * a0_inverse;
        self.a2[index] = a2 * a0_inverse;
    }
}

/// One Blink `Biquad`'s memory: the direct-form I state.
#[derive(Clone, Copy, Default)]
pub struct Biquad {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad {
    /// Filter `signal`, frames `at..at + signal.len()` of the quantum `c` holds, in place. Blink
    /// evaluates in double and stores each output as float.
    pub fn process(&mut self, c: &Coefficients, at: usize, signal: &mut [f32]) {
        debug_assert!(at + signal.len() <= QUANTUM);
        let (mut x1, mut x2, mut y1, mut y2) = (self.x1, self.x2, self.y1, self.y2);
        for (k, s) in signal.iter_mut().enumerate() {
            let i = if c.per_frame { at + k } else { 0 };
            let x = *s as f64;
            let mut y = (c.b0[i] * x + c.b1[i] * x1 + c.b2[i] * x2 - c.a1[i] * y1 - c.a2[i] * y2) as f32;
            if y.abs() < f32::MIN_POSITIVE {
                y = 0.0f32.copysign(y);
            }
            *s = y;
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y as f64;
        }
        (self.x1, self.x2, self.y1, self.y2) = (x1, x2, y1, y2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48000.0;

    /// The magnitude response of the index-0 coefficients at `f` hertz.
    fn magnitude(b: &Coefficients, f: f64) -> f64 {
        let w = std::f64::consts::PI * f / (RATE as f64 / 2.0);
        let (c1, s1, c2, s2) = (w.cos(), -w.sin(), (2.0 * w).cos(), -(2.0 * w).sin());
        let num = (b.b0[0] + b.b1[0] * c1 + b.b2[0] * c2, b.b1[0] * s1 + b.b2[0] * s2);
        let den = (1.0 + b.a1[0] * c1 + b.a2[0] * c2, b.a1[0] * s1 + b.a2[0] * s2);
        (num.0.hypot(num.1)) / (den.0.hypot(den.1))
    }

    #[test]
    fn lowpass_and_highpass_follow_the_audio_eq_cookbook_with_q_in_db() {
        let mut b = Coefficients::new();
        b.set(0, FilterType::Lowpass, 1000.0 / 24000.0, 0.0);
        assert!((magnitude(&b, 0.0) - 1.0).abs() < 1e-9);
        // Q of 0 dB is a linear Q of 1: the response at the cutoff is exactly Q.
        assert!((magnitude(&b, 1000.0) - 1.0).abs() < 1e-6);
        b.set(0, FilterType::Lowpass, 1000.0 / 24000.0, 6.0);
        assert!((magnitude(&b, 1000.0) - 10f64.powf(0.3)).abs() < 1e-5);
        b.set(0, FilterType::Highpass, 1000.0 / 24000.0, 0.0);
        assert!((magnitude(&b, 23999.0) - 1.0).abs() < 1e-3 && magnitude(&b, 10.0) < 1e-3);
        // The edges.
        b.set(0, FilterType::Lowpass, 0.0, 0.0);
        assert_eq!([b.b0[0], b.a1[0]], [0.0, 0.0]);
        b.set(0, FilterType::Highpass, 0.0, 0.0);
        assert_eq!(b.b0[0], 1.0);
        b.set(0, FilterType::Lowpass, 1.5, 0.0);
        assert_eq!(b.b0[0], 1.0);
    }
}
