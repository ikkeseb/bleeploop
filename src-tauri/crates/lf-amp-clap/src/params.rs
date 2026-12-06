//! The parameter table: names, ranges and the plain-value rules the host and the editor share.

use std::ffi::CStr;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    /// A panel knob, 0 to 10.
    Knob,
    Decibels,
    /// 0 (off) or 1 (on).
    Switch,
    /// Delay time, in ms.
    Milliseconds,
    /// One of the named positions 0, 1, …
    Choice(&'static [&'static str]),
}

/// The amp voices in `AmpVoice` order.
pub(crate) const VOICES: [&str; 4] = ["Classic", "Clean", "Crunch", "Lead"];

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
pub(crate) const VOICE: usize = 12;
pub(crate) const DELAY: usize = 13;
pub(crate) const DELAY_TIME: usize = 14;
pub(crate) const DELAY_FEEDBACK: usize = 15;
pub(crate) const DELAY_MIX: usize = 16;
pub(crate) const REVERB: usize = 17;
pub(crate) const REVERB_SIZE: usize = 18;
pub(crate) const REVERB_MIX: usize = 19;
pub(crate) const PARAM_COUNT: usize = 20;

pub(crate) const PARAMS: [Param; PARAM_COUNT] = [
    Param::knob(c"Gain", 5.0),
    Param::knob(c"Bass", 5.0),
    Param::knob(c"Mid", 5.0),
    Param::knob(c"Treble", 5.0),
    Param::decibels(c"Level", -24.0, 12.0),
    Param::switch(c"Cab", 1.0),
    Param::switch(c"OD", 0.0),
    // A boost into the amp rather than a second distortion: at 5 into Lead (GAIN 5, the pedal's TONE
    // and LEVEL at 5) the pedal adds 8.8 dB of compression and brings a chord's intermodulation up
    // to -9.3 dB re its notes, at 2 5.1 dB and -11.2 dB. The engine's `AmpParams::default()` keeps
    // 5; a saved state keeps its own value.
    Param::knob(c"OD Drive", 2.0),
    Param::knob(c"OD Tone", 5.0),
    Param::knob(c"OD Level", 5.0),
    Param::knob(c"Gate", 0.0),
    Param::decibels(c"Input", -12.0, 24.0),
    // A fresh instance and a state saved before the voices both play Classic (`state_load`).
    Param {
        name: c"Amp",
        min: 0.0,
        max: (VOICES.len() - 1) as f64,
        default: 0.0,
        kind: Kind::Choice(&VOICES),
    },
    Param::switch(c"Delay", 0.0),
    Param {
        name: c"Delay Time",
        min: 60.0,
        max: 1200.0,
        default: 320.0,
        kind: Kind::Milliseconds,
    },
    Param::knob(c"Delay Feedback", 2.4),
    Param::knob(c"Delay Mix", 3.75),
    Param::switch(c"Reverb", 0.0),
    Param::knob(c"Reverb Size", 5.0),
    Param::knob(c"Reverb Mix", 3.2),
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
            Kind::Switch | Kind::Choice(_) => value.round(),
            _ => value,
        })
    }

    /// The text a host shows for a plain value.
    pub fn text(&self, value: f64) -> String {
        match self.kind {
            Kind::Knob => format!("{value:.1}"),
            Kind::Decibels => format!("{value:.1} dB"),
            Kind::Milliseconds => format!("{value:.0} ms"),
            Kind::Switch => if value == 1.0 { "On" } else { "Off" }.into(),
            Kind::Choice(names) => names[value as usize].into(),
        }
    }

    pub fn parse(&self, text: &str) -> Option<f64> {
        let text = text.trim();
        let value = match self.kind {
            Kind::Switch if text.eq_ignore_ascii_case("on") => 1.0,
            Kind::Switch if text.eq_ignore_ascii_case("off") => 0.0,
            Kind::Choice(names) => match names.iter().position(|n| n.eq_ignore_ascii_case(text)) {
                Some(index) => index as f64,
                None => text.parse().ok()?,
            },
            Kind::Milliseconds => text
                .strip_suffix("ms")
                .unwrap_or(text)
                .trim_end()
                .parse()
                .ok()?,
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
