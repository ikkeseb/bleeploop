//! The amp selector. A press on an amp's name plays that amp, with its own section (GAIN, BASS, MID,
//! TREBLE, LEVEL, GATE) at the amp's starting values; INPUT, the player's own calibration, and every
//! pedal stay as they are. Which amp is lit follows VOICE alone.

use crate::params::{BASS, GAIN, GATE, LEVEL, MID, TREBLE, VOICE};

/// What an amp sets with itself, in `STARTS`' order.
pub(super) const SECTION: [usize; 6] = [GAIN, BASS, MID, TREBLE, LEVEL, GATE];

/// By VOICE value. The LEVELs were matched with each amp's former preset, which also set the pedals
/// (LEAD and CLASSIC with the OD pedal on, LEAD with the delay, CLEAN, CRUNCH and LEAD with the
/// reverb): those put the four within 0.3 dB of -21.4 dBFS RMS on `amp_render`'s phrase at its DI
/// level, delay and reverb tails included, with 4 dB or more to full scale (CLEAN, the least
/// compressed, sets that). The selector leaves the pedals as the player has them, so the match holds
/// only with those settings: measure again when a voice changes.
pub(super) const STARTS: [[f64; 6]; 4] = [
    // CLASSIC: the hand-built amp
    [8.0, 5.0, 4.0, 6.0, -2.3, 4.0],
    // CLEAN
    [3.0, 5.0, 5.0, 5.5, -3.1, 0.0],
    // CRUNCH
    [7.0, 5.0, 6.0, 5.5, -0.2, 2.0],
    // LEAD
    [7.0, 5.0, 6.5, 5.5, 1.2, 3.0],
];

/// What a press on `amp` sets, VOICE first: (index, value).
pub(super) fn sets(amp: usize) -> impl Iterator<Item = (usize, f64)> {
    std::iter::once((VOICE, amp as f64)).chain(SECTION.into_iter().zip(STARTS[amp]))
}
