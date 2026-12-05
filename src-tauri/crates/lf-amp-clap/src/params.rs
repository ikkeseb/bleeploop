//! The parameter table: names, ranges and the plain-value rules the host and the editor share.

use std::ffi::CStr;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    /// A panel knob, 0 to 10.
    Knob,
    Decibels,
    /// 0 (off) or 1 (on).
    Switch,
}

pub(crate) struct Param {
    pub name: &'static CStr,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub kind: Kind,
}

// A parameter's index. Its public CLAP id is index + 1, and the state stores values in this order:
// append only.
pub(crate) const GAIN: usize = 0;
pub(crate) const BASS: usize = 1;
pub(crate) const MID: usize = 2;
pub(crate) const TREBLE: usize = 3;
pub(crate) const LEVEL: usize = 4;
pub(crate) const CAB: usize = 5;
pub(crate) const OD: usize = 6;
pub(crate) const OD_DRIVE: usize = 7;
pub(crate) const OD_TONE: usize = 8;
pub(crate) const OD_LEVEL: usize = 9;
pub(crate) const GATE: usize = 10;
pub(crate) const INPUT: usize = 11;
pub(crate) const PARAM_COUNT: usize = 12;

pub(crate) const PARAMS: [Param; PARAM_COUNT] = [
    Param::knob(c"Gain", 5.0),
    Param::knob(c"Bass", 5.0),
    Param::knob(c"Mid", 5.0),
    Param::knob(c"Treble", 5.0),
    Param::decibels(c"Level", -24.0, 12.0),
    Param::switch(c"Cab", 1.0),
    Param::switch(c"OD", 0.0),
    Param::knob(c"OD Drive", 5.0),
    Param::knob(c"OD Tone", 5.0),
    Param::knob(c"OD Level", 5.0),
    Param::knob(c"Gate", 0.0),
    Param::decibels(c"Input", -12.0, 24.0),
];

impl Param {
    const fn knob(name: &'static CStr, default: f64) -> Self {
        Self {
            name,
            min: 0.0,
            max: 10.0,
            default,
            kind: Kind::Knob,
        }
    }

    const fn decibels(name: &'static CStr, min: f64, max: f64) -> Self {
        Self {
            name,
            min,
            max,
            default: 0.0,
            kind: Kind::Decibels,
        }
    }

    const fn switch(name: &'static CStr, default: f64) -> Self {
        Self {
            name,
            min: 0.0,
            max: 1.0,
            default,
            kind: Kind::Switch,
        }
    }

    /// The plain value the plugin holds for `value`; `None` for a value that is no number.
    pub fn normalize(&self, value: f64) -> Option<f64> {
        if !value.is_finite() {
            return None;
        }
        let value = value.clamp(self.min, self.max);
        Some(match self.kind {
            Kind::Switch => value.round(),
            _ => value,
        })
    }

    pub fn parse(&self, text: &str) -> Option<f64> {
        let text = text.trim();
        let value = match self.kind {
            Kind::Switch if text.eq_ignore_ascii_case("on") => 1.0,
            Kind::Switch if text.eq_ignore_ascii_case("off") => 0.0,
            Kind::Decibels => text
                .strip_suffix("dB")
                .unwrap_or(text)
                .trim_end()
                .parse()
                .ok()?,
            _ => text.parse().ok()?,
        };
        self.normalize(value)
    }
}
