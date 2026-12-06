//! The amp selector. A press on an amp's name plays that amp, with its own section (GAIN, BASS, MID,
//! TREBLE, LEVEL, GATE) at the amp's starting values; INPUT, the player's own calibration, and every
//! pedal stay as they are. Which amp is lit follows VOICE alone.

use crate::params::{BASS, GAIN, GATE, LEVEL, MID, TREBLE, VOICE};

/// What an amp sets with itself, in `STARTS`' order.
pub(super) const SECTION: [usize; 6] = [GAIN, BASS, MID, TREBLE, LEVEL, GATE];

/// By VOICE value. CLASSIC is its warm clean at GAIN 1.5; CLEAN, CRUNCH and LEAD start where their
/// voices were tuned, GAIN 5 and the EQ flat, CRUNCH and LEAD with the gate just open. The four starts
/// have one integrated loudness, within 0.1 dB, as the mean over seven real DI guitar clips, CAB on,
/// pedal, delay and reverb off; a single clip parts them by up to 2.8 dB. CLASSIC's LEVEL sets that
/// loudness and the other voices' makeup is fitted to it (`lf-engine`'s `dsp::amp`). The selector leaves
/// the pedals as the player has them, so the match holds with them off: measure again when a voice changes.
pub(super) const STARTS: [[f64; 6]; 4] = [
    // CLASSIC: the hand-built amp
    [1.5, 5.0, 5.0, 5.5, 2.7, 0.0],
    // CLEAN
    [5.0, 5.0, 5.0, 5.0, 0.0, 0.0],
    // CRUNCH
    [5.0, 5.0, 5.0, 5.0, 0.0, 1.5],
    // LEAD
    [5.0, 5.0, 5.0, 5.0, 0.0, 2.0],
];

/// What a press on `amp` sets, VOICE first: (index, value).
pub(super) fn sets(amp: usize) -> impl Iterator<Item = (usize, f64)> {
    std::iter::once((VOICE, amp as f64)).chain(SECTION.into_iter().zip(STARTS[amp]))
}
