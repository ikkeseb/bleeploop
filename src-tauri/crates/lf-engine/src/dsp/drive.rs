//! What stands between the guitar and [`super::amp`]: a noise gate and a tube-screamer-style
//! overdrive. The gate runs at the host rate; the pedal runs in the amp's 8× domain, so its clipper
//! shares the amp's resampling filters and adds no latency.

use super::amp::{flush, pole, saturate, Pole};
use std::f64::consts::PI;

// Gate. A peak follower on a rumble-filtered copy of the signal decides; the gain it moves is
// applied to the unfiltered signal. It opens above the threshold and stays open until the follower
// has been 6 dB under it for the hold time.
const GATE_SIDECHAIN_HZ: f64 = 30.0;
const GATE_FOLLOWER_S: f64 = 0.015;
const GATE_OPEN_S: f64 = 0.0001;
const GATE_RELEASE_S: f64 = 0.04;
const GATE_HOLD_S: f64 = 0.06;
// Switching the gate off lets a muted signal back in at the knobs' glide, not at a note's speed.
const GATE_BYPASS_S: f64 = 0.005;

/// The open threshold's peak amplitude: −80 dBFS just above 0, 5 dB per knob step, −30 dBFS at 10.
/// `None` at 0: the gate is off.
pub(super) fn gate_threshold(knob: f32) -> Option<f64> {
    (knob > 0.0).then(|| 10f64.powf((-80.0 + 5.0 * f64::from(knob)) / 20.0))
}

#[derive(Clone, Copy)]
pub(super) struct GateTiming {
    sidechain: f64,
    follow: f64,
    open: f64,
    release: f64,
    bypass: f64,
    hold: u32,
}

impl GateTiming {
    pub(super) fn new(rate: f64) -> Self {
        let step = |seconds: f64| 1.0 - (-1.0 / (seconds * rate)).exp();
        Self {
            sidechain: pole((PI * GATE_SIDECHAIN_HZ / rate).tan()),
            follow: 1.0 - step(GATE_FOLLOWER_S),
            open: step(GATE_OPEN_S),
            release: step(GATE_RELEASE_S),
            bypass: step(GATE_BYPASS_S),
            hold: (GATE_HOLD_S * rate) as u32,
        }
    }
}

pub(super) struct Gate {
    sidechain: Pole,
    level: f64,
    gain: f64,
    open: bool,
    hold: u32,
    threshold: Option<f64>,
    // Opened by the knob, not by a note: fade in instead of snapping open mid-waveform.
    eased: bool,
}

impl Gate {
    /// Open when the gate is off, closed when it is on: silence then needs no release.
    pub(super) fn new(threshold: Option<f64>) -> Self {
        let off = threshold.is_none();
        Self {
            sidechain: Pole::default(),
            level: 0.0,
            gain: if off { 1.0 } else { 0.0 },
            open: off,
            hold: 0,
            threshold,
            eased: false,
        }
    }

    /// The gain for this frame, exactly 1 for as long as the gate has been off.
    #[inline]
    pub(super) fn gain(&mut self, x: f64, threshold: Option<f64>, t: &GateTiming) -> f64 {
        let heard = (x - self.sidechain.low(x, t.sidechain)).abs();
        self.level = flush(heard.max(self.level * t.follow));
        if threshold != self.threshold {
            self.threshold = threshold;
            // A knob on the move changes it again meanwhile: a fade-in under way stays one.
            self.eased |= !self.open && threshold.is_some_and(|open| self.level > open);
        }
        match threshold {
            // Engaging finds it open only for what is above the new threshold: hum between the
            // two thresholds must not hold it open.
            None => (self.open, self.hold) = (false, 0),
            Some(open) => {
                if self.level > open {
                    (self.open, self.hold) = (true, t.hold);
                } else if self.open && self.level > 0.5 * open {
                    self.hold = t.hold;
                } else if self.hold > 0 {
                    self.hold -= 1;
                } else {
                    self.open = false;
                }
            }
        }
        let (goal, step) = match (threshold, self.open) {
            (None, _) => (1.0, t.bypass),
            (Some(_), true) => (1.0, if self.eased { t.bypass } else { t.open }),
            (Some(_), false) => (0.0, t.release),
        };
        self.eased &= self.open && self.gain < 0.99;
        self.gain = flush(self.gain + step * (goal - self.gain));
        self.gain
    }
}

// Pedal. As in the classic circuit, the dry signal passes at unity and a high-passed copy is
// amplified, soft-clipped and added to it; a low-pass (TONE) then takes the top off. Lows stay
// clean, the mids are driven. The clipper is antiderivative-antialiased: 8× alone does not hold
// the amp's alias bar at 40 dB of gain.
const PEDAL_HP_HZ: f64 = 720.0;
const CEILING: f64 = 0.25;

/// What DRIVE sets: the clipper's gain (0 to 40 dB) and the output compensation that keeps LEVEL 5
/// about as loud as the pedal bypassed at the amp's reference DI level.
#[derive(Clone, Copy)]
pub(super) struct Drive {
    pub(super) knob: f64,
    gain: f64,
    makeup: f64,
}

impl Drive {
    /// `knob` is the panel position over 10.
    pub(super) fn new(knob: f64) -> Self {
        let gain = 100f64.powf(knob);
        // The clipped part's size for the reference DI's content above the high-pass.
        let clipped = CEILING * saturate(0.04 * gain / CEILING);
        Self {
            knob,
            gain,
            makeup: 1.6 / (1.0 + (clipped / 0.15).powi(2)).sqrt(),
        }
    }
}

pub(super) fn pedal_highpass(high_rate: f64) -> f64 {
    pole((PI * PEDAL_HP_HZ / high_rate).tan())
}

/// TONE's low-pass: 720 Hz at 0, 2 kHz at 5, 5.8 kHz at 10.
pub(super) fn pedal_tone(knob: f32, high_rate: f64) -> f64 {
    let hz = 720.0 * 2f64.powf(0.3 * f64::from(knob));
    pole((PI * hz / high_rate).tan())
}

/// LEVEL as a volume pot: silent at 0, unity at 5, +12 dB at 10.
pub(super) fn pedal_level(knob: f32) -> f64 {
    (f64::from(knob) / 5.0).powi(2)
}

#[derive(Default)]
pub(super) struct Pedal {
    highpass: Pole,
    // The clipper's last input, in units of the ceiling.
    last: f64,
    tone: Pole,
}

impl Pedal {
    /// One tick of the 8× domain, before LEVEL.
    #[inline]
    pub(super) fn tick(&mut self, x: f64, d: Drive, highpass: f64, tone: f64) -> f64 {
        let edge = x - self.highpass.low(x, highpass);
        // The mean of `saturate` from the last input to this one: the difference of its
        // antiderivative sqrt(1 + v²) over the step, rewritten so no step size divides by zero.
        let v = flush(edge * d.gain / CEILING);
        let u = std::mem::replace(&mut self.last, v);
        let clipped = (u + v) / ((1.0 + u * u).sqrt() + (1.0 + v * v).sqrt());
        let y = x + CEILING * clipped;
        self.tone.low(y, tone) * d.makeup
    }
}
