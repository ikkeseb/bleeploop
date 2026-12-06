//! The header's four presets. A preset sets every parameter but INPUT, which is the player's own
//! calibration, and reads as active exactly while all it sets match.

use crate::params::{INPUT, PARAM_COUNT};

/// How far a value a host stored and handed back may stray and still match.
const MATCH: f64 = 1e-3;

/// INPUT's place: never set, never compared.
const KEEP: f64 = f64::NAN;

/// By parameter index, so a new parameter cannot be left out: gain, bass, mid, treble, output dB,
/// cab, OD, OD drive, OD tone, OD level, gate, INPUT; voice; delay, time, feedback, mix; reverb,
/// size, mix. The outputs put the four within 0.3 dB of -21.4 dBFS RMS on `amp_render`'s phrase at
/// its DI level, delay and reverb tails included, with 4 dB or more to full scale (CLEAN, the least
/// compressed, sets that): measure again when a voice changes.
pub(super) const PRESETS: [[f64; PARAM_COUNT]; 4] = [
    // CLEAN
    [
        3.0, 5.0, 5.0, 5.5, -3.1, 1.0, 0.0, 5.0, 5.0, 5.0, 0.0, KEEP, // amp, pedal, gate
        1.0,  // Clean
        0.0, 320.0, 2.4, 3.75, // delay
        1.0, 5.0, 3.5, // reverb
    ],
    // CRUNCH
    [
        7.0, 5.0, 6.0, 5.5, -0.2, 1.0, 0.0, 5.0, 5.0, 5.0, 2.0, KEEP, // amp, pedal, gate
        2.0,  // Crunch
        0.0, 320.0, 2.4, 3.75, // delay
        1.0, 4.0, 2.5, // reverb
    ],
    // LEAD, the pedal on: 0.5 dB less crest factor than off, so more sustain.
    [
        7.0, 5.0, 6.5, 5.5, 1.2, 1.0, 1.0, 5.0, 5.5, 6.0, 3.0, KEEP, // amp, pedal, gate
        3.0,  // Lead
        1.0, 380.0, 3.0, 3.0, // delay
        1.0, 5.5, 3.0, // reverb
    ],
    // CLASSIC: the hand-built amp, dry
    [
        8.0, 5.0, 4.0, 6.0, -2.3, 1.0, 1.0, 2.0, 6.0, 7.0, 4.0, KEEP, // amp, pedal, gate
        0.0,  // Classic
        0.0, 320.0, 2.4, 3.75, // delay
        0.0, 5.0, 3.2, // reverb
    ],
];

/// What `preset` sets: (index, value) for every parameter but INPUT.
pub(super) fn sets(preset: usize) -> impl Iterator<Item = (usize, f64)> {
    PRESETS[preset]
        .into_iter()
        .enumerate()
        .filter(|&(index, _)| index != INPUT)
}

/// The preset the values are, if any.
pub(super) fn active(values: &[f64; PARAM_COUNT]) -> Option<usize> {
    (0..PRESETS.len()).position(|preset| {
        sets(preset).all(|(index, wanted)| (wanted - values[index]).abs() < MATCH)
    })
}
