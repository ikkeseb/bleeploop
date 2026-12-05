//! The header's four presets. A preset sets every parameter but INPUT, which is the player's own
//! calibration, and reads as active exactly while all it sets match.

use crate::params::{INPUT, PARAM_COUNT};

/// A parameter added after INPUT would be missing from the presets.
const _: () = assert!(PARAM_COUNT == INPUT + 1);

/// How far a value a host stored and handed back may stray and still match.
const MATCH: f64 = 1e-3;

/// By parameter index: gain, bass, mid, treble, output dB, cab, OD, OD drive, OD tone, OD level,
/// gate. The outputs put the four at about -19 LUFS on `amp_render`'s phrase at its DI level, with
/// 4 dB or more to full scale: measure again when the amp's voicing changes.
pub(super) const PRESETS: [[f64; INPUT]; 4] = [
    // CLEAN
    [1.5, 5.0, 5.0, 5.5, 2.7, 1.0, 0.0, 5.0, 5.0, 5.0, 0.0],
    // CRUNCH
    [5.0, 5.0, 6.0, 5.5, 1.9, 1.0, 0.0, 5.0, 5.0, 5.0, 2.0],
    // LEAD
    [7.0, 5.0, 6.5, 5.5, -2.4, 1.0, 1.0, 5.0, 5.5, 6.0, 3.0],
    // HEAVY
    [8.0, 5.0, 4.0, 6.0, -0.9, 1.0, 1.0, 2.0, 6.0, 7.0, 4.0],
];

/// The preset the values are, if any.
pub(super) fn active(values: &[f64; PARAM_COUNT]) -> Option<usize> {
    PRESETS.iter().position(|preset| {
        preset
            .iter()
            .zip(values)
            .all(|(wanted, value)| (wanted - value).abs() < MATCH)
    })
}
