//! OWNS: what crosses the RT boundary: the commands the UI (and, from Stage 4, native MIDI) sends, the
//! events the engine answers with, the per-callback context and I/O, and the unit seam
//! ([`UnitProcessor`]: every unit a slot's chain seats, stereo both ways). Commands and events travel only over rtrb rings; a full event ring refuses the
//! event and counts it, nothing blocks: a one-off event is lost, a lane's state and mix are offered
//! again at the next publish (`Looper::publish`).

use std::any::Any;

use crate::dsp::fx::{default_fx_states, FxKind, FxParam, FxState, MAX_PARAMS};
use crate::grid::{Frame, Meter};

pub const TRACK_COUNT: usize = 5;
/// The HOLD controls the engine tells apart ([`Action::Hold`]): pedals held down at once.
pub const HOLD_CONTROLS: usize = 16;
/// The plugin slots (`src/ui/state/instrument-slots.ts`: two instrument slots).
pub const SLOT_COUNT: usize = 2;

/// One stereo frame, `[left, right]`: what the lanes, the record tap and a session's stems hold (mono is
/// the same sample twice; no width flag travels with a signal).
pub type Pair = [f32; 2];

/// The units one slot's chain seats at most (`docs/unit-contract.md` §1).
pub const MAX_UNITS: usize = 8;

/// A pair folded to one channel, its mean: through `f64`, so two finite samples never sum past `f32`'s
/// range, and equal sides give that side bit for bit (a subnormal included).
#[inline]
pub fn fold(l: f32, r: f32) -> f32 {
    ((l as f64 + r as f64) * 0.5) as f32
}

/// The most latency one chain may sum to: one second of frames at `sample_rate`. An install past it is
/// refused ([`SeatRefusal::Latency`]), and every record line is sized for it ([`EngineConfig`]'s input
/// side plus this plus a block), so no compensation is ever clipped.
///
/// [`EngineConfig`]: crate::EngineConfig
pub fn max_chain_latency(sample_rate: u32) -> Frame {
    sample_rate as Frame
}

/// A unit's id: opaque, non-zero, minted by whoever asks for the unit; it names the instance and nothing
/// else (`docs/unit-contract.md` §1).
pub type UnitId = u32;

/// An install's token: opaque, carried back on [`crate::Returned`] so the host can tell two instances of
/// the same [`UnitId`] apart (a same-id reload evicted mid-crossfade). The device side never sends `0`;
/// the legacy [`crate::SlotPort::install`] sends `0`.
pub type InstallToken = u64;

/// A command, applied at `frame` (a device frame: a test's or a probe's; the app's senders, native MIDI
/// included, stamp none) or, with `None`, at the start of the next block the engine renders.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedCommand {
    pub frame: Option<Frame>,
    pub command: Command,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// The lane's REC/DUB core: record, commit, overdub, commit the layer.
    RecDub(u8),
    /// The lane's PLAY/STOP: commit and stop a capture, stop (or stop at the loop end), resume.
    PlayStop(u8),
    /// Abort: a count-in, an armed take, AUTO listening or an uncommitted take go back to EMPTY, an
    /// overdub layer is discarded, a playing lane stops now.
    Stop(u8),
    /// One-level UNDO/REDO of the lane's last overdub or TRIM.
    Undo(u8),
    Reverse(u8),
    /// Copy the lane into the first EMPTY lane (answered by [`Event::Copied`]).
    Copy(u8),
    /// WIDE COPY: COPY, the copy playing [`crate::looper::WIDE_MS`] behind its source and panned to
    /// the other side ([`crate::looper::Looper::copy`]); answered as COPY is.
    CopyWide(u8),
    /// TRIM (F16): the lane keeps its first `bars` bars as heard and repeats them across the loop, whose
    /// length stays; the loop before it becomes the lane's undo target. A committed lane only, over a
    /// loop of whole bars, `1 <= bars <` its bars; anything else is refused with a reason
    /// ([`Refusal::Capturing`], [`Refusal::Stopping`], [`Refusal::NoTrim`]).
    Trim(u8, u32),
    /// Clear the lane (the on-screen control confirms first).
    Clear(u8),
    PlayAll,
    StopAll,
    ClearAll,
    /// A hands-free press on the selected lane: gated, and refused with a reason (keys, pedals).
    Action(Action),
    /// A hands-free press bound to its lane: a press aimed at a named lane, and what a press held for a
    /// block job re-enters as, so a selection change meanwhile cannot move it.
    ActionOn(u8, Action),
    /// A hands-free press the engine does not run as an [`Action`] (TAP, GO LIVE), sent just before the
    /// setting it changes: a looper press all the same, so it disarms a pending pedal CLEAR. The setting
    /// alone does not (a slider, a settings replay).
    Press,
    SelectTrack(u8),
    SetBpm(f64),
    /// The meter the bars count in; dropped while the tempo is locked, as `SetBpm` is (they lock together).
    SetMeter(Meter),
    SetMetronome(bool),
    SetClickVolume(f32),
    /// The master output level (0..1) and its mute (`master.ts`).
    SetMasterVolume(f32),
    SetMasterMute(bool),
    SetLoopEndStop(bool),
    /// FADE's length in bars: 1, 2, 4 or 8 (another count snaps down to one of them, at least 1).
    SetFadeBars(u32),
    SetFixedLength(bool),
    SetFixedBars(f64),
    SetRetake(bool),
    SetAutoRecord(bool),
    SetAutoSensitivity(f64),
    SetVolume(u8, f32),
    SetMute(u8, bool),
    /// A lane's DUB FEEDBACK (0..1, default 1): what an overdub keeps of the loop it writes over, pass by
    /// pass (`input + feedback * old`); 0 replaces it.
    SetDubFeedback(u8, f32),
    /// A lane's pan, -1 (hard left) to 1 (hard right), default 0 (centre); clamped, and a value that is no
    /// number centres it. It glides there (`effects`); only this command glides a lane's pan.
    SetPan(u8, f32),
    /// A lane's FX parameter, in its def's units (`src/ui/state/fx-metadata.ts`).
    SetFxParam(u8, FxParam, f64),
    SetFxBypass(u8, FxKind, bool),
    /// Where the notes go: a built-in instrument, a plugin slot, or nowhere ([`NoteTarget::Off`]). Sent on
    /// a slot switch, not per note: it releases the held notes (of the instrument or slot it leaves) and
    /// hands a built-in instrument the wheels, even when the target stays (two slots may hold the same
    /// synth, as two web synths). A slot it lands on from another is handed the engine's last wheels on
    /// the frame while it seats a SYNTH (bent on one slot, centred on the other: the first plays centred
    /// when the target comes back; a slot it stays on took every wheel already), and the slot it leaves
    /// releases its notes as a pick does ([`SlotEventKind::AllNotesOff`]), where a plugin gets a NoteOff
    /// per held key.
    SelectInstrument(NoteTarget),
    /// A note (0..127) on the selected target; velocity 0..1. Sustain and the owner of a held note stay
    /// with the sender, native MIDI's one note router (the app's `engine_io::midi::router`). The
    /// instrument commands never wait behind a looper command that waits for a block job. On a built-in
    /// instrument a note on or off sounds `instruments::LEAD` frames after it is applied; a slot's chain
    /// gets it at the frame it is applied (a SYNTH there sounds it `instruments::LEAD` later).
    NoteOn(u8, f32),
    NoteOff(u8),
    /// The pitch wheel, in semitones: the built-in instruments, and the note-target slot's chain while
    /// it seats a SYNTH, on the command's frame as a [`SlotEventKind::PitchBend`] (a plugin there
    /// ignores it, D12; a chain with no SYNTH gets nothing, so a plugins-only rack renders as before).
    PitchBend(f64),
    /// The mod wheel, 0..1: as [`Command::PitchBend`], a [`SlotEventKind::Modulation`].
    Modulation(f64),
    /// Every held note released on the command's frame: the selected built-in instrument's, and the
    /// note-target slot's, a SYNTH there in one [`SlotEventKind::AllNotesOff`] (as today's bank
    /// releases), a plugin there a NoteOff per held key.
    AllNotesOff,
    /// GO LIVE: the slot's own input (its capture channel, picked on the device side) feeds the slot (an
    /// empty slot, or one holding an effect, passes it on as the wet signal; an instrument plugin takes
    /// no input). Off, the slot gets silence. A toggle ramps the slot's input over 5 ms from its frame
    /// (STATUS D23); the effect's own output is never gated. Both slots may be live at once. A toggled
    /// setting ([`Toggle::Live`]): answered by [`Event::Toggled`]; a slot past [`SLOT_COUNT`] is ignored.
    SetSlotLive(u8, bool),
    /// The slot's output level (linear, 0..): the per-plugin gain staging (`plugin-bridge.ts`), on both
    /// what is heard and what is recorded; an empty live slot's is its input's level.
    SetSlotGain(u8, f32),
    /// A built-in instrument's output level (linear, 0.., default 1), smoothed as a slot's gain: on what
    /// is heard and what is recorded, whether or not it is the note target, so a tail rings out at it.
    SetInstrumentGain(Instrument, f32),
    /// An input send on or off (`input_fx`): the ECHO, the REVERB or the RING MOD on the wet signal,
    /// heard and recorded. Off closes its input and lets its tail ring out. A rig setting, not a lane's.
    /// [`InputSend::Ott`] switches the input OTT instead ([`crate::dsp::ott`]): off by default, and then
    /// bit-transparent; a switch crossfades over 10 ms from its frame.
    SetInputSend(InputSend, bool),
    /// An input send's parameter, clamped to its range ([`InputSendParam::range`]); a value that is no
    /// number is ignored. A send's sounds from the next 128-frame quantum boundary, the OTT's from its
    /// own frame.
    SetInputSendParam(InputSendParam, f64),
    /// The live scope taps on or off ([`crate::scope`]): the UI asks for columns while the stage view
    /// is open and drops them when it closes. Off (the default) the engine folds nothing and pushes
    /// nothing. No [`Toggle`]: no pedal switches it and it answers with no [`Event::Toggled`] — it is a
    /// reader's subscription, not a setting the player plays with.
    SetScope(bool),
    /// The tuner on or off, outright ([`crate::tuner`]): idempotent, and answered by [`Event::Tuner`]
    /// only when the value changes. On while a take exists leaves it off, with no refusal. No
    /// [`Toggle`]: the engine closes the tuner on its own, so it is never kept or replayed.
    SetTuner(bool),
    /// A seated unit's bypass, outright (initialization, a script; `docs/unit-contract.md` §2), on the
    /// command's frame through [`UnitProcessor::set_bypass`]: a unit that bypasses itself gets it, any
    /// other is bypassed by its seat's crossfade to its input delayed by its latency, still called. The
    /// chain's latency stays. Answered by [`Event::Chain`]; an id no seat holds is dropped and counted
    /// ([`crate::Diag::unit_commands_dropped`]).
    SetUnitBypass(UnitId, bool),
    /// A seated unit's parameter (`docs/unit-contract.md` §2), on the command's frame through
    /// [`UnitProcessor::set_param`]. Answered by [`Event::UnitParam`] with the value the unit applied
    /// (clamped), owed per seat and param when the event ring is full: two values of one param applied
    /// before the ring takes the first answer fold by design into one answer (the later), so a reader
    /// takes each answer as the engine's current applied value and never counts answers against sends.
    /// An id no seat holds is dropped and counted ([`crate::Diag::unit_commands_dropped`]); a param the
    /// unit answers `None` to is dropped and counted ([`crate::Diag::unit_params_dropped`]).
    SetUnitParam(UnitId, UnitParam, f64),
    /// The take chain (`lane`, on): a chained EMPTY lane records next, from the seam, when a FIXED take on
    /// a chained lane closes on its own and commits ([`crate::looper::Looper::set_chain`]). Applied only
    /// while the lane is EMPTY, otherwise dropped; a lane's commit or CLEAR drops it. A setup control:
    /// no kept setting (never replayed on a rebuild) and no looper press (it disarms no CLEAR).
    SetChain(u8, bool),
}

impl Command {
    /// A command for the built-in instruments (notes, wheels, the pick, a level).
    pub fn is_instrument(&self) -> bool {
        matches!(
            self,
            Command::SelectInstrument(_)
                | Command::NoteOn(..)
                | Command::NoteOff(_)
                | Command::PitchBend(_)
                | Command::Modulation(_)
                | Command::AllNotesOff
                | Command::SetInstrumentGain(..)
        )
    }

    /// The unit a unit command names ([`Command::SetUnitBypass`], [`Command::SetUnitParam`],
    /// [`Action::ToggleUnit`] pressed or on a named lane).
    pub fn unit(&self) -> Option<UnitId> {
        match *self {
            Command::SetUnitBypass(unit, _)
            | Command::SetUnitParam(unit, ..)
            | Command::Action(Action::ToggleUnit(unit))
            | Command::ActionOn(_, Action::ToggleUnit(unit)) => Some(unit),
            _ => None,
        }
    }

    /// The built-in effect kind a [`Toggle::Units`] press names ([`Action::Toggle`] pressed or on a named
    /// lane): what switches every seated unit of that kind. `None` for any other command, and for a
    /// kind that is no built-in effect (`Plugin`, `Synth`), which names no toggle.
    pub fn kind_toggle(&self) -> Option<UnitKind> {
        match *self {
            Command::Action(Action::Toggle(Toggle::Units(kind))) | Command::ActionOn(_, Action::Toggle(Toggle::Units(kind))) if kind.is_builtin_effect() => Some(kind),
            _ => None,
        }
    }

    /// A command a plugin slot hears: the note target, the notes, the slot's live flag and gain, the
    /// input OTT's switch and controls (each slot runs an instance on its output), and per-unit or
    /// built-in-effect-kind bypass/param commands. Like the instrument commands it never waits behind
    /// the looper, and the engine renders the slots up to its frame before applying it (a
    /// [`Toggle::Units`] command splits a block's slot render only while a seat of that kind exists).
    pub fn reaches_slots(&self) -> bool {
        matches!(
            self,
            Command::SelectInstrument(_)
                | Command::NoteOn(..)
                | Command::NoteOff(_)
                | Command::AllNotesOff
                | Command::SetSlotLive(..)
                | Command::SetSlotGain(..)
                | Command::Action(Action::Toggle(Toggle::Live(_) | Toggle::Send(InputSend::Ott)))
                | Command::ActionOn(_, Action::Toggle(Toggle::Live(_) | Toggle::Send(InputSend::Ott)))
                | Command::SetInputSend(InputSend::Ott, _)
                | Command::SetUnitBypass(..)
                | Command::SetUnitParam(..)
                | Command::Action(Action::ToggleUnit(_))
                | Command::ActionOn(_, Action::ToggleUnit(_))
        ) || self.kind_toggle().is_some()
            || matches!(self, Command::SetInputSendParam(p, _) if p.send() == InputSend::Ott)
    }

    /// A command for the input sends or the input OTT, a toggle included. It never waits behind the
    /// looper either: it touches only the sends and the OTT, which no block job moves, and the player
    /// hears the echo come on as they switch it. (A toggle that passes a held command disarms a pending CLEAR in its own turn:
    /// `engine.rs` `apply_due`.)
    pub fn is_input_send(&self) -> bool {
        matches!(
            self,
            Command::SetInputSend(..)
                | Command::SetInputSendParam(..)
                | Command::Action(Action::Toggle(Toggle::Send(_)))
                | Command::ActionOn(_, Action::Toggle(Toggle::Send(_)))
        )
    }
}

/// The three input sends (`input_fx`), on the live input before the record tap, and the input OTT,
/// switched as they are (IN FX's fourth row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSend {
    /// A tempo-synced feedback delay.
    Echo,
    Reverb,
    /// A ring modulator: the input times a sine carrier.
    Ring,
    /// The input OTT ([`crate::dsp::ott`]). No send: it is inline, on each source's own sound before
    /// what is heard and what is recorded split (each plugin slot's output, the built-in instruments'
    /// sum), so `input_fx` never sees it and keeps its three sends.
    Ott,
}

impl InputSend {
    pub const ALL: [InputSend; 4] = [InputSend::Echo, InputSend::Reverb, InputSend::Ring, InputSend::Ott];

    /// The key the UI sends (`src/platform/engine-wire.ts`).
    pub fn key(self) -> &'static str {
        ["echo", "reverb", "ring", "ott"][self as usize]
    }

    pub fn from_key(key: &str) -> Option<InputSend> {
        InputSend::ALL.into_iter().find(|s| s.key() == key)
    }
}

/// A setting (or built-in effect kind) a hands-free press switches ([`Action::Toggle`]): the click,
/// END STOP, FIXED, RETAKE, AUTO REC, each input send and the input OTT, each plugin slot's GO LIVE,
/// and every seated unit of a built-in effect kind ([`Toggle::Units`]). The engine owns each one's
/// value; a press says "switch it" and the engine reads the value it switches when the press applies,
/// so two producers (a pedal, a click on screen) never undo each other by sending what each last saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Click,
    EndStop,
    Fixed,
    Retake,
    AutoRec,
    Send(InputSend),
    /// A slot's GO LIVE ([`Command::SetSlotLive`]), by slot. It reaches the slots as its setter does
    /// ([`Command::reaches_slots`]) and disarms no pending CLEAR: GO LIVE's press sends [`Command::Press`]
    /// for that. A slot past [`SLOT_COUNT`] is no setting: the engine ignores it and answers nothing.
    Live(u8),
    /// Every seated unit of a built-in effect kind (`Echo`, `Reverb`, `Ring`, `Ott`) across both
    /// slots (`docs/unit-contract.md` §2, §6): if any is on (not bypassed), all go bypassed; else all
    /// come on; answered by one [`Event::Toggled`] and each changed [`Event::Chain`]; with none of
    /// that kind seated, does nothing. Not a kept setting: no setter ([`Toggle::setter`] returns
    /// `None`), its `Toggled` is never replayed on rebuild. A non-effect kind (`Plugin`, `Synth`)
    /// does not [`Toggle::exists`] and is ignored.
    Units(UnitKind),
}

impl Toggle {
    /// Kept toggles plus the four built-in effect kinds (`Units` takes `Send`'s four places once
    /// `input_fx` retires, returning `COUNT` to 11: `docs/unit-contract.md` §2).
    pub const COUNT: usize = 15;
    pub const ALL: [Toggle; Toggle::COUNT] = [
        Toggle::Click,
        Toggle::EndStop,
        Toggle::Fixed,
        Toggle::Retake,
        Toggle::AutoRec,
        Toggle::Send(InputSend::Echo),
        Toggle::Send(InputSend::Reverb),
        Toggle::Send(InputSend::Ring),
        Toggle::Send(InputSend::Ott),
        Toggle::Live(0),
        Toggle::Live(1),
        Toggle::Units(UnitKind::Echo),
        Toggle::Units(UnitKind::Reverb),
        Toggle::Units(UnitKind::Ring),
        Toggle::Units(UnitKind::Ott),
    ];

    /// Whether it names a valid toggle: every kept toggle within range, and [`Toggle::Units`] for a
    /// built-in effect kind (`Echo`, `Reverb`, `Ring`, `Ott`).
    pub fn exists(self) -> bool {
        match self {
            Toggle::Live(s) => usize::from(s) < SLOT_COUNT,
            Toggle::Units(k) => k.is_builtin_effect(),
            _ => true,
        }
    }

    /// Its position in [`Toggle::ALL`]; only for a toggle that [`exists`](Toggle::exists).
    pub fn index(self) -> usize {
        match self {
            Toggle::Click => 0,
            Toggle::EndStop => 1,
            Toggle::Fixed => 2,
            Toggle::Retake => 3,
            Toggle::AutoRec => 4,
            Toggle::Send(send) => 5 + send as usize,
            Toggle::Live(slot) => 9 + usize::from(slot),
            Toggle::Units(UnitKind::Echo) => 11,
            Toggle::Units(UnitKind::Reverb) => 12,
            Toggle::Units(UnitKind::Ring) => 13,
            Toggle::Units(UnitKind::Ott) => 14,
            Toggle::Units(_) => unreachable!("Toggle::index called on a non-effect UnitKind"),
        }
    }

    /// The setter that sets a kept toggle to `on` outright: what initialization and a settings replay
    /// send, and what the host's settings memory keeps for it. `None` for [`Toggle::Units`], which is
    /// no kept setting (a rebuild restores every seat's own bypass instead).
    pub fn setter(self, on: bool) -> Option<Command> {
        Some(match self {
            Toggle::Click => Command::SetMetronome(on),
            Toggle::EndStop => Command::SetLoopEndStop(on),
            Toggle::Fixed => Command::SetFixedLength(on),
            Toggle::Retake => Command::SetRetake(on),
            Toggle::AutoRec => Command::SetAutoRecord(on),
            Toggle::Send(send) => Command::SetInputSend(send, on),
            Toggle::Live(slot) => Command::SetSlotLive(slot, on),
            Toggle::Units(_) => return None,
        })
    }
}

/// An input send's parameter, or the input OTT's. The echo's time is an index into the lane delay's
/// divisions (`dsp::fx::DIVISIONS`: 1/4, 1/8, 1/8., 1/16); the ring's frequency is its carrier's, in
/// Hz; feedback and the levels are linear. The OTT's four are 0..1 ([`crate::dsp::ott::Setting`]):
/// DEPTH, TIME (the release, a quarter to four times), UP and DOWN (the curve's upward and downward
/// parts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSendParam {
    EchoTime,
    EchoFeedback,
    EchoLevel,
    ReverbLevel,
    RingFreq,
    RingLevel,
    OttDepth,
    OttTime,
    OttUpward,
    OttDownward,
}

impl InputSendParam {
    pub const ALL: [InputSendParam; 10] = [
        InputSendParam::EchoTime,
        InputSendParam::EchoFeedback,
        InputSendParam::EchoLevel,
        InputSendParam::ReverbLevel,
        InputSendParam::RingFreq,
        InputSendParam::RingLevel,
        InputSendParam::OttDepth,
        InputSendParam::OttTime,
        InputSendParam::OttUpward,
        InputSendParam::OttDownward,
    ];

    /// The key the UI sends (`src/platform/engine-wire.ts`).
    pub fn key(self) -> &'static str {
        ["echoTime", "echoFeedback", "echoLevel", "reverbLevel", "ringFreq", "ringLevel", "ottDepth", "ottTime", "ottUpward", "ottDownward"][self as usize]
    }

    pub fn from_key(key: &str) -> Option<InputSendParam> {
        InputSendParam::ALL.into_iter().find(|p| p.key() == key)
    }

    pub fn send(self) -> InputSend {
        match self {
            InputSendParam::EchoTime | InputSendParam::EchoFeedback | InputSendParam::EchoLevel => InputSend::Echo,
            InputSendParam::ReverbLevel => InputSend::Reverb,
            InputSendParam::RingFreq | InputSendParam::RingLevel => InputSend::Ring,
            InputSendParam::OttDepth | InputSendParam::OttTime | InputSendParam::OttUpward | InputSendParam::OttDownward => InputSend::Ott,
        }
    }

    /// Minimum, maximum and default (the UI's too: `src/params.ts`).
    pub fn range(self) -> (f64, f64, f64) {
        match self {
            InputSendParam::EchoTime => (0.0, (crate::dsp::fx::DIVISIONS.len() - 1) as f64, 1.0),
            InputSendParam::EchoFeedback => (0.0, crate::dsp::fx::MAX_FEEDBACK, 0.4),
            InputSendParam::EchoLevel => (0.0, 1.0, 0.5),
            InputSendParam::ReverbLevel => (0.0, 1.0, 0.5),
            InputSendParam::RingFreq => (20.0, 1500.0, 440.0),
            InputSendParam::RingLevel => (0.0, 1.0, 0.5),
            InputSendParam::OttDepth => (0.0, 1.0, crate::dsp::ott::DEFAULT_DEPTH),
            InputSendParam::OttTime => (0.0, 1.0, crate::dsp::ott::DEFAULT_TIME),
            InputSendParam::OttUpward => (0.0, 1.0, crate::dsp::ott::DEFAULT_UPWARD),
            InputSendParam::OttDownward => (0.0, 1.0, crate::dsp::ott::DEFAULT_DOWNWARD),
        }
    }
}

/// Where the notes go (`src/ui/state/instrument.ts`: the active slot's synth, or its plugin).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteTarget {
    Builtin(Instrument),
    /// The plugin in this slot (0..SLOT_COUNT).
    Slot(u8),
    /// Nowhere: a note sounds nothing (a slot whose source is off).
    Off,
}

/// The six built-in instruments (`src/ui/state/instruments.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instrument {
    Lead,
    Pad,
    Piano,
    Organ,
    Bass,
    Drums,
}

impl Instrument {
    pub const ALL: [Instrument; 6] = [Instrument::Lead, Instrument::Pad, Instrument::Piano, Instrument::Organ, Instrument::Bass, Instrument::Drums];

    /// The id the UI and the session file use.
    pub fn from_id(id: &str) -> Option<Instrument> {
        Instrument::ALL.into_iter().find(|i| i.id() == id)
    }

    pub fn id(self) -> &'static str {
        ["lead", "pad", "piano", "organ", "bass", "drum"][self as usize]
    }
}

/// A built-in unit's parameter (`docs/unit-contract.md` §2): the ten input-send/OTT parameters,
/// SYNTH's selected instrument, and each instrument's output gain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitParam {
    Send(InputSendParam),
    /// SYNTH's pick: the index in the UI's `SYNTHS` order (`src/ui/state/instruments.ts`; 0 lead,
    /// 1 bass, 2 pad, 3 piano, 4 organ, 5 drum: [`crate::units::SYNTH_IDS`], never [`Instrument`]'s
    /// order), rounded to the nearest; one outside 0..=5 is refused.
    Instrument,
    /// One SYNTH instrument's level, 0..[`crate::units::SYNTH_GAIN_MAX`], default 1.
    Gain(Instrument),
}

impl UnitParam {
    pub const COUNT: usize = InputSendParam::ALL.len() + 1 + Instrument::ALL.len();

    pub const ALL: [UnitParam; Self::COUNT] = [
        UnitParam::Send(InputSendParam::EchoTime),
        UnitParam::Send(InputSendParam::EchoFeedback),
        UnitParam::Send(InputSendParam::EchoLevel),
        UnitParam::Send(InputSendParam::ReverbLevel),
        UnitParam::Send(InputSendParam::RingFreq),
        UnitParam::Send(InputSendParam::RingLevel),
        UnitParam::Send(InputSendParam::OttDepth),
        UnitParam::Send(InputSendParam::OttTime),
        UnitParam::Send(InputSendParam::OttUpward),
        UnitParam::Send(InputSendParam::OttDownward),
        UnitParam::Instrument,
        UnitParam::Gain(Instrument::Lead),
        UnitParam::Gain(Instrument::Pad),
        UnitParam::Gain(Instrument::Piano),
        UnitParam::Gain(Instrument::Organ),
        UnitParam::Gain(Instrument::Bass),
        UnitParam::Gain(Instrument::Drums),
    ];

    pub fn index(self) -> usize {
        match self {
            UnitParam::Send(p) => p as usize,
            UnitParam::Instrument => InputSendParam::ALL.len(),
            UnitParam::Gain(i) => InputSendParam::ALL.len() + 1 + i as usize,
        }
    }

    /// The wire key (`docs/unit-contract.md` §2).
    pub fn key(self) -> &'static str {
        match self {
            UnitParam::Send(p) => p.key(),
            UnitParam::Instrument => "instrument",
            UnitParam::Gain(i) => match i {
                Instrument::Lead => "gainLead",
                Instrument::Pad => "gainPad",
                Instrument::Piano => "gainPiano",
                Instrument::Organ => "gainOrgan",
                Instrument::Bass => "gainBass",
                Instrument::Drums => "gainDrum",
            },
        }
    }

    pub fn from_key(key: &str) -> Option<UnitParam> {
        UnitParam::ALL.into_iter().find(|p| p.key() == key)
    }
}

/// The named hands-free actions (`src/app/actions.ts`; GO LIVE stays with the plugin host). A lane action
/// acts on the lane the engine has selected when it applies the press (`Command::Action`), or on a named
/// one (`Command::ActionOn`), so a press right after NEXT TRACK acts on the new lane whatever the UI has
/// seen of the selection yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    RecDub,
    PlayStop,
    Undo,
    /// CLEAR on a pedal: the first press arms, the very next looper press on the same lane inside the
    /// confirm window clears.
    Clear,
    NextTrack,
    PrevTrack,
    PlayAll,
    StopAll,
    /// MUTE on or off (answered by [`Event::Muted`]; the UI follows the lane's [`Event::Mix`]).
    Mute,
    Reverse,
    /// COPY into the first EMPTY lane.
    Copy,
    /// WIDE COPY into the first EMPTY lane ([`Command::CopyWide`]), gated and refused as COPY is.
    CopyWide,
    /// TRIM to the first half of the loop's whole bars, rounded down, as the loop stands when the press
    /// applies; refused as [`Command::Trim`] is.
    Halve,
    /// HOLD's press on the selected lane (`Command::Action`) or a named one (`Command::ActionOn`), by the
    /// control (pedal) the UI numbers it with: REC/DUB, and once the press is accepted, that lane is where
    /// the same control's [`Action::Release`] acts, following any automatic CHAIN handoff. A refused
    /// press remembers nothing for its control and never touches another control's lane. A control
    /// number past [`HOLD_CONTROLS`] is remembered nowhere: its release does nothing.
    Hold(u8),
    /// HOLD's release, by the control whose press it answers: ends the capture on its lane (a count-in, a
    /// boundary arm or AUTO listening is cancelled, as REC/DUB's stop cancels it), and does nothing once
    /// the lane no longer captures (a take that FIXED closed stays closed). As `Command::Action`, its lane
    /// follows its accepted [`Action::Hold`] across automatic CHAIN handoffs; as `Command::ActionOn`,
    /// it is the named one.
    Release(u8),
    /// FADE (all): every playing lane fades to silence over the fade's bars and stops on the bar line;
    /// a second press while they fade stops them at once.
    FadeAll,
    /// Switch a setting from the value it has when the press applies, answered by [`Event::Toggled`], or
    /// refused with a reason (FIXED, RETAKE and AUTO REC while a take records; FIXED while RETAKE rolls over
    /// a loop; AUTO REC once a loop has locked the tempo: `Looper::toggle_gate`), the refusal on the
    /// selected lane and nothing switched. A looper press: it disarms a pending pedal CLEAR, refused or
    /// not, but for GO LIVE's ([`Toggle::Live`]). No lane: as `Command::ActionOn` it acts as `Command::Action` does, its lane ignored. The
    /// setters (`Command::SetMetronome` and the rest) stay for initialization and a settings replay.
    Toggle(Toggle),
    /// The tuner's press ([`crate::tuner`]): switch it from the value it has when the press applies,
    /// answered by [`Event::Tuner`]. Turning it on while a take exists is refused
    /// ([`Refusal::TunerCapturing`]) with nothing switched; turning it off never is. A looper press: it
    /// disarms a pending pedal CLEAR and waits behind a held looper command. No lane: as
    /// `Command::ActionOn` its lane is ignored.
    Tuner,
    /// A unit's plate lamp: switch its bypass from the value the engine has when the press applies, as
    /// [`Command::SetUnitBypass`] does (answered by [`Event::Chain`]; an unseated id is dropped and
    /// counted). A rig control, no looper press: it disarms no pending CLEAR, as GO LIVE's toggle does
    /// not. No lane: as `Command::ActionOn` its lane is ignored.
    ToggleUnit(UnitId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneState {
    Empty,
    Recording,
    Overdubbing,
    Playing,
    Stopped,
}

/// What the UI shows for a lane (the TS `TrackPublic`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneInfo {
    pub state: LaneState,
    /// The committed loop length, 0 before a commit.
    pub length: Frame,
    /// RECORDING but waiting for the counted downbeat or the master boundary.
    pub armed: bool,
    /// First-track AUTO REC listening for an onset.
    pub auto_armed: bool,
    pub can_undo: bool,
    /// The next UNDO brings back what the last one took away (an overdub or a TRIM); only with `can_undo`.
    pub can_redo: bool,
    /// The overdubs laid on the loop that plays, the one being played in included; a COPY carries them. 0 where that
    /// is not known: a loop a session brought back, and one a TRIM cut (it may have cut a layer away).
    pub layers: u32,
    /// UNDO holds an overdub out of the loop: the next one brings it back (`can_redo`, and not of a TRIM).
    pub layer_out: bool,
    /// The take in flight ends STOPPED: a PLAY/STOP press closed it, and it records on to its bar line.
    pub ends_stopped: bool,
    pub can_reverse: bool,
    pub reversed: bool,
    /// A pending stop: at the loop end (END STOP), or where a fade ends.
    pub stop_at: Option<Frame>,
    /// FADE: the lane fades to silence and stops at `stop_at`.
    pub fading: bool,
    /// RETAKE: the 1-based pass in flight, 0 when the lane is not rolling.
    pub retake_pass: u32,
    /// CLEAR is armed on this lane: its next CLEAR press, within the confirm window, clears it. Down when
    /// the window ends, on any other looper press (a HOLD release that ends a capture too) and when the
    /// device stops (`Looper::action`, `Looper::punch_out`).
    pub clear_armed: bool,
    /// The lane is in the take chain ([`Command::SetChain`]): set while it is EMPTY, kept while its chain
    /// take records, dropped by its commit or a CLEAR.
    pub chained: bool,
    /// The EMPTY lane whose REC approved a RETAKE and records from the seam once the pass in flight has
    /// finished. Down as soon as that no longer holds (another lane's REC, a stop, a CLEAR, an input gap,
    /// the device stopping).
    pub next: bool,
}

/// A lane's mix as the engine applied it: its volume, mute, DUB FEEDBACK and pan (its target, not where a
/// glide toward it has got to), and its FX chain's targets in [`FxKind::ALL`] order (filter, pitch,
/// stutter, delay, reverb). A snapshot carries one per lane ([`crate::SnapshotTrack`]), and the export's
/// wet master renders with it ([`crate::render`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaneMix {
    pub volume: f32,
    pub muted: bool,
    pub dub_feedback: f32,
    /// -1 (hard left) to 1 (hard right); 0 is the centre, where the lane plays as it did before pan.
    pub pan: f32,
    pub fx: [FxState; 5],
}

impl Default for LaneMix {
    /// A fresh or cleared lane's: unity, unmuted, a plain sum, centred, every effect bypassed at its
    /// defaults.
    fn default() -> Self {
        LaneMix { volume: 1.0, muted: false, dub_feedback: 1.0, pan: 0.0, fx: default_fx_states() }
    }
}

/// A [`LaneMix`] as [`Event::Mix`] carries it: the FX params as f32, so an event stays under twice the
/// size it has without one (a whole `LaneMix` would make every slot of the event ring three times
/// larger). Equal compact mixes are the same mix to the feed: a change within an f32's precision is
/// not sent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactMix {
    pub volume: f32,
    pub muted: bool,
    pub dub_feedback: f32,
    pub pan: f32,
    pub fx: [CompactFx; 5],
}

/// One effect of a [`CompactMix`]: [`FxState`] with its params as f32.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactFx {
    pub bypassed: bool,
    pub params: [f32; MAX_PARAMS],
}

impl From<&LaneMix> for CompactMix {
    fn from(m: &LaneMix) -> Self {
        CompactMix {
            volume: m.volume,
            muted: m.muted,
            dub_feedback: m.dub_feedback,
            pan: m.pan,
            fx: m.fx.map(|s| CompactFx { bypassed: s.bypassed, params: s.params.map(|p| p as f32) }),
        }
    }
}

impl CompactMix {
    /// The mix at full width, each FX param as its f32 prints (the shortest decimal that reads back as
    /// it), so a value sent with up to seven significant digits comes back as it was sent. Not for the
    /// audio thread: it formats.
    pub fn widen(&self) -> LaneMix {
        let wide = |p: f32| p.to_string().parse::<f64>().unwrap_or(p as f64);
        LaneMix {
            volume: self.volume,
            muted: self.muted,
            dub_feedback: self.dub_feedback,
            pan: self.pan,
            fx: self.fx.map(|s| FxState { bypassed: s.bypassed, params: s.params.map(wide) }),
        }
    }
}

/// Why a hands-free press did nothing (`src/ui/looper/gates.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Stopping,
    PlayFirst,
    Reversed,
    OtherRecording,
    Empty,
    NoUndo,
    NoClear,
    /// The first CLEAR press: press again to clear.
    ConfirmClear,
    /// TRIM on a lane that records or overdubs.
    Capturing,
    /// TRIM with nothing to keep: no committed loop of two whole bars or more, or a bar count outside it.
    NoTrim,
    /// MUTE on an EMPTY lane.
    NoMute,
    /// REVERSE on a lane with no committed loop.
    NoReverse,
    /// COPY from a lane with no committed loop.
    NoCopy,
    /// COPY with no EMPTY lane to copy to.
    NoFreeLane,
    /// A press a fading lane cannot take (it stops where the fade ends).
    Fading,
    /// FADE with no lane playing.
    NoFade,
    /// FIXED switched while a take records or overdubs.
    FixedCapturing,
    /// FIXED switched while RETAKE, whose passes roll at the loop's length, overrides it over a loop.
    FixedRetake,
    /// RETAKE switched while a take records or overdubs (it is read at arm).
    RetakeCapturing,
    /// AUTO REC switched while a take records or overdubs.
    AutoRecCapturing,
    /// AUTO REC switched once a loop has locked the tempo (it only starts a first take).
    AutoRecLocked,
    /// The tuner pressed on while a take exists (a count-in, an armed or listening take, a recording,
    /// an overdub, a RETAKE roll).
    TunerCapturing,
}

impl Refusal {
    pub fn text(self) -> &'static str {
        match self {
            Refusal::Stopping => "stopping at loop end, wait or stop now",
            Refusal::PlayFirst => "play first to overdub",
            Refusal::Reversed => "overdub unavailable while reversed, switch to forward first",
            Refusal::OtherRecording => "another track is recording, stop it first",
            Refusal::Empty => "nothing to play, record first",
            Refusal::NoUndo => "nothing to undo, overdub first",
            Refusal::NoClear => "nothing to clear",
            Refusal::ConfirmClear => "press again to clear",
            Refusal::Capturing => "this track is recording, stop it first",
            Refusal::NoTrim => "nothing to trim, the loop needs two bars or more",
            Refusal::NoMute => "nothing to mute, record first",
            Refusal::NoReverse => "nothing to reverse, record first",
            Refusal::NoCopy => "nothing to copy, record first",
            Refusal::NoFreeLane => "no empty track to copy to",
            Refusal::Fading => "fading out, wait or stop now",
            Refusal::NoFade => "nothing is playing to fade",
            Refusal::FixedCapturing => "a take is recording, FIXED changes after it",
            Refusal::FixedRetake => "RETAKE is on, so FIXED is ignored",
            Refusal::RetakeCapturing => "a take is recording, RETAKE changes after it",
            Refusal::AutoRecCapturing => "a take is recording, AUTO REC changes after it",
            Refusal::AutoRecLocked => "AUTO REC starts a first take, clear all to use it",
            Refusal::TunerCapturing => "a take is recording, the tuner opens after it",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Lane { frame: Frame, lane: u8, info: LaneInfo },
    /// The master loop length (0 = none), the tempo, the meter and their lock.
    Transport { frame: Frame, master: Frame, bpm: u32, meter: Meter, locked: bool },
    /// A counted beat of the pulse (`Meter::pulses_per_beat` pulses; the pulses between click with no
    /// event): the beat LED, the count-in numeral, and whether it clicked.
    Beat { frame: Frame, beat_in_bar: u8, count_left: u8, clicked: bool },
    Selected { frame: Frame, lane: u8 },
    Refused { frame: Frame, lane: u8, reason: Refusal },
    /// A take or overdub layer whose window saw an input gap was discarded.
    TakeRejected { frame: Frame, lane: u8, overdub: bool },
    /// A RETAKE pass saw an input gap: it is dropped, and the kept pass before it with it.
    PassDropped { frame: Frame, lane: u8, pass: u32 },
    /// COPY into lane `to` is done. `feedback` is the DUB FEEDBACK it copied, the source's when COPY
    /// applied (the source's may have moved since). The destination's whole mix follows as its
    /// `Mix`, which the UI and the host's settings memory read.
    Copied { frame: Frame, from: u8, to: u8, feedback: f32 },
    /// The lane was cleared: its loop gone, its volume, mute, pan and FX back to their defaults (CLEAR, a
    /// pedal's confirmed CLEAR, and every lane at CLEAR ALL, an empty one included). A lane that goes
    /// EMPTY any other way (a cancelled count-in, a stopped or rejected first take) keeps its mix.
    Cleared { frame: Frame, lane: u8 },
    /// A MUTE action ([`Action::Mute`]) switched the lane's mute. The UI shows the mute from the lane's
    /// [`Event::Mix`], not from this event.
    Muted { frame: Frame, lane: u8, on: bool },
    /// The lane's mix as the engine applies it ([`crate::Looper::mix`]), sent when it differs from the
    /// last one the ring took for the lane (a new engine sends every lane's once): a setting, a COPY, a
    /// CLEAR, a pedal's MUTE and a load all reach the feed this way; a pan's glide sends one, its target.
    /// The host's settings memory keeps the last one per lane as the mix it replays into a new engine.
    Mix { frame: Frame, lane: u8, mix: CompactMix },
    /// A toggled setting's value as the engine applies it: the answer to every applied command of that
    /// setting, one each, with the value it left (an accepted [`Action::Toggle`], and its setter, even
    /// one that changed nothing; a refused toggle answers with its `Refused`). An answer the full ring
    /// refuses is owed and offered again at the next publish, at the setting's value then. The UI shows
    /// the setting from it; the host's settings memory counts the answers against what it sent, so an
    /// answer older than a setter still in flight never overwrites it (`engine_io/settings.rs`).
    Toggled { frame: Frame, toggle: Toggle, on: bool },
    /// The tuner's value, sent on every change whatever made it (its press, its setter, a take that
    /// came to exist, a stopped device). One the full ring refuses is owed and offered again at the
    /// next publish, at the value then. The UI shows the tuner exactly while the last one said on.
    Tuner { frame: Frame, on: bool },
    /// The engine's answer to a slot port's message ([`crate::SlotPort`]): applied on
    /// `frame` (a block start; a move that dips, on its reorder's frame; an exchange, as its new chain starts
    /// to run in), refused, or waiting (an edit held until no capture holds the alignment). Every held (`Waiting`) message gets exactly one second
    /// `Event::Seat` when it resolves — `Applied` on its frame (ahead of its [`Event::Chain`]) or
    /// `Refused(why)`. Owed until the ring takes it, as a lane's `Mix` is. In order within a slot, not across
    /// the two: the slots take turns at the ring, so a newer reply of one slot can arrive ahead of an
    /// older one of the other (a reader orders each slot's replies by that slot alone).
    Seat { frame: Frame, slot: u8, unit: UnitId, op: SeatOp, outcome: SeatOutcome },
    /// Slot `slot`'s chain as applied, head first: its first `len` seats (a withdrawn seat included, a
    /// leaving one not), each unit's id, kind, bypass and latency. Sent on `frame` whenever an edit, a
    /// move's reorder or a bypass command applies (one per change, at the chain as that change left it,
    /// after the message's own [`Event::Seat`]); owed until the ring takes it, as [`Event::Seat`] is.
    /// Never folded: a bypass command whose chain has no place among what its slot owes waits, with
    /// every bypass command sent after it, until the ring has taken enough. Ordered per slot, with that
    /// slot's [`Event::Seat`]s, as they are.
    Chain { frame: Frame, slot: u8, len: u8, seats: [ChainSeat; MAX_UNITS] },
    /// A unit parameter as the unit applied it ([`Command::SetUnitParam`], clamped by
    /// [`UnitProcessor::set_param`]), on the command's frame. Owed per seat and parameter when the full
    /// ring refuses it, offered again at the next publish: two values of one param applied before the
    /// ring takes the first answer fold by design into one answer (the later), so a reader takes each
    /// answer as the engine's current applied value and never counts answers against sends.
    UnitParam { frame: Frame, unit: UnitId, param: UnitParam, value: f64 },
}

/// One seat of an [`Event::Chain`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainSeat {
    pub unit: UnitId,
    pub kind: UnitKind,
    pub bypassed: bool,
    /// The latency the seat sums to its chain (a withdrawn seat's last), in frames: at most
    /// [`max_chain_latency`], so a `u32` (it keeps [`Event`] within `tests/mix_feed.rs`'s size bound).
    pub latency: u32,
}

impl ChainSeat {
    pub const EMPTY: ChainSeat = ChainSeat { unit: 0, kind: UnitKind::Plugin, bypassed: false, latency: 0 };
}

/// The callback's view of the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessContext {
    /// Device frame of the block's first sample.
    pub frame: Frame,
    /// The device lost audio just before this block (an xrun): its first frame follows a gap, which
    /// spans the frames a jump in `frame` skipped. A point gap on a capture window's edge damages nothing.
    pub xrun: bool,
    /// This block's input never wholly reached the engine (the device side rendered silence or a splice
    /// in its place): the gap spans every frame of the block, so it damages every capture window the
    /// block overlaps, one that matches the block exactly included.
    pub damaged: bool,
    /// Input plus output latency the driver reports, in frames. A take starts this much (plus the
    /// plugin's latency and the master limiter's pre-delay) after its downbeat, so what the player heard
    /// and played lines up on the grid. A constant, not a user trim.
    pub align_frames: Frame,
    /// Of `align_frames`, the input side. A built-in instrument's note is played the output latency
    /// after the click the player heard, so its record path lags it by this (plus the plugin's latency,
    /// less the note's lead) to reach the grid where the guitar does.
    pub input_frames: Frame,
}

/// A note or a wheel for a slot's chain, `offset` frames into the `process` call that carries it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlotEvent {
    pub offset: u32,
    pub kind: SlotEventKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlotEventKind {
    /// Velocity 0..1.
    NoteOn { key: u8, velocity: f32 },
    NoteOff { key: u8 },
    /// The pitch wheel ([`Command::PitchBend`]), in semitones as sent: SYNTH applies it to its picked
    /// instrument, a plugin ignores it (owner decision D12). Only a SYNTH gets it, in a chain that seats
    /// one: a plugin seated beside it never does.
    PitchBend { semitones: f64 },
    /// The mod wheel ([`Command::Modulation`]), as sent (SYNTH clamps it to 0..1); a plugin ignores it
    /// (D12). Only a SYNTH gets it, as [`SlotEventKind::PitchBend`].
    Modulation { depth: f64 },
    /// Every note the unit holds released at once, as a pick releases them (`Bank::select`: at the
    /// sounding pitch, so a mono bass never falls back to an older key on its way out). Only a SYNTH
    /// gets it, held keys or not (as today's bank releases: a released bass's tail re-releases on it), in
    /// place of the NoteOff per held key a plugin gets: when it leaves (a removal, a withdrawal, a
    /// replacement), when the note target leaves its slot (or is selected again: once) and on
    /// [`Command::AllNotesOff`] (`slots.rs` `unit_events`, `Slot::release_all`); a plugin
    /// host never sees it and ignores it.
    AllNotesOff,
}

/// A chain's role, from its head (`docs/unit-contract.md` §The picture): today's rule per unit, lifted
/// to the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    /// Its head is an effect (or it is empty): it takes the slot's input while the slot is live; its
    /// output is the wet signal (heard after the limiter, recorded at the take's alignment).
    Effect,
    /// Its head is a source: it takes no input, plays the notes while its slot is the note target, and
    /// its output joins the master bus and is recorded where a built-in instrument's is.
    Instrument,
}

/// What a unit is: a loaded plugin or a built-in (`docs/unit-contract.md` §The picture). E1 seats
/// plugins and test units; the built-ins become units in E3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitKind {
    Plugin,
    Ott,
    Echo,
    Reverb,
    Ring,
    Synth,
}

impl UnitKind {
    /// Whether this kind is one of the four built-in effects ([`Toggle::Units`]).
    pub const fn is_builtin_effect(self) -> bool {
        matches!(self, UnitKind::Ott | UnitKind::Echo | UnitKind::Reverb | UnitKind::Ring)
    }
}

/// A unit as it is installed, read once ([`UnitProcessor::info`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitInfo {
    pub kind: UnitKind,
    /// A source plays notes and takes no input (its format's host calls it an instrument, or it is
    /// SYNTH): it only heads a chain, and the chain then goes where an instrument goes (the master bus
    /// and the record tap, on the instruments' record path). Every other unit is an effect.
    pub source: bool,
    /// Frames its output lags its input (an effect) or a note (a source), as it reported when it was
    /// activated. A chain's latency is the sum of its units'.
    pub latency: Frame,
}

/// The engine's clock for one `process` call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitCx {
    /// The call's first device frame.
    pub frame: Frame,
    /// The same frame on the DSP clock (the device frame less the frames the device skipped), on which
    /// the built-in DSP runs.
    pub dsp_frame: Frame,
    pub bpm: f64,
    pub meter: Meter,
}

/// Minimum interval between unit meter publishes per seated unit (`docs/unit-contract.md` §2): 4 ms.
pub const UNIT_METER_MS: f64 = 4.0;

/// Default entries the unit meter ring holds ([`crate::EngineConfig::unit_meter_capacity`]): 32
/// flushes of a full 2 × 8 rack (~128 ms at 4 ms cadence, ~2 s with a single unit).
pub const UNIT_METER_CAPACITY: usize = 512;

/// Minimum frames between consecutive meter publishes for one seat at `sample_rate`:
/// [`UNIT_METER_MS`] rounded up (a floor: 177 frames at 44.1 kHz, never 176's 3.99 ms), at least one
/// frame.
pub fn unit_meter_frames(sample_rate: u32) -> usize {
    ((sample_rate as f64 * UNIT_METER_MS / 1000.0).ceil() as usize).max(1)
}

/// Floor for [`BandMeter::level`] and [`BandMeter::level_peak`] in dBFS (`docs/unit-contract.md` §2).
pub const BAND_LEVEL_FLOOR_DB: f32 = -120.0;

/// One band's folded meter from [`UnitProcessor::take_meter`] (`docs/unit-contract.md` §2):
/// the OTT's low, mid and high bands over the samples processed since the last take.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BandMeter {
    /// Applied band gain in dB at the last sample processed.
    pub gain: f32,
    /// Smallest applied band gain in dB over the window.
    pub gain_min: f32,
    /// Largest applied band gain in dB over the window.
    pub gain_max: f32,
    /// Linked peak follower in dBFS (floored at [`BAND_LEVEL_FLOOR_DB`]) at the last sample.
    pub level: f32,
    /// Largest linked peak follower in dBFS (floored at [`BAND_LEVEL_FLOOR_DB`]) over the window.
    pub level_peak: f32,
}

/// One seated unit's folded meter on [`crate::EngineHandle::unit_meters`]
/// (`docs/unit-contract.md` §2): output peak per channel since the previous publish, and the unit's
/// per-band meter when [`UnitProcessor::take_meter`] reports one (the OTT).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitMeter {
    pub unit: UnitId,
    pub out: [f32; 2],
    pub bands: Option<[BandMeter; 3]>,
}

/// The unit seam: one unit of a slot's chain, run inside the engine callback. Its host builds and
/// activates it off the audio thread and installs it through the slot's [`crate::SlotPort`] under its
/// [`UnitId`]; the engine crossfades it in, and on removal crossfades it out, calls
/// [`UnitProcessor::stop`] on the audio thread and hands it back through the same port. The engine never
/// drops a unit: a drop frees memory and, for a plugin, calls into its DLL.
///
/// Always two channels; mono is the same samples twice. A plugin with a one-channel side is the
/// adapter's to fold (`docs/unit-contract.md` §7).
pub trait UnitProcessor: Send {
    /// Read once, at install: the kind, whether it is a source, its latency in frames. A plugin whose
    /// latency changes is restarted, which removes and reinstalls it.
    fn info(&self) -> UnitInfo;
    /// Render `out[0].len()` frames (every slice that long, at most the engine's `max_block`) from
    /// `cx.frame`, planar stereo both ways. `input` is the seat before it (the slot's gated input for the
    /// chain's first effect; silence for a source); `events` are the slot's notes, sorted by offset,
    /// every offset `< out[0].len()`. `out` is overwritten, every sample finite (the rack silences and
    /// counts a call that is not). Never allocates, locks or waits. Called on the audio thread, except
    /// one silent frame while no device runs, on the thread that holds the engine: a removal's released
    /// notes, just before [`UnitProcessor::stop`], and edits the unit owes ([`UnitProcessor::owes_edits`]). A SYNTH alone also gets calls of no
    /// frames, every event at offset 0: the slot's events sent ahead of a [`Command::SetUnitParam`] on
    /// its frame, handed to it before the param so the two apply in ring order
    /// (`Rack::set_unit_param`), and the engine's last wheels when it is seated in the note target's
    /// slot (installed, replacing, reseated: `Rack::apply`), ahead of everything the slot sends it.
    fn process(&mut self, cx: &UnitCx, input: [&[f32]; 2], events: &[SlotEvent], out: [&mut [f32]; 2]);
    /// A built-in unit's parameter, on its frame (`cx.frame`, before the frames from it are rendered):
    /// `Some(applied)` when the unit took it (clamped to its own range), `None` when `param` is not a
    /// parameter of this unit. A plugin's own parameters stay on its owner's ring and leave this `None`.
    /// Never allocates, locks or waits.
    fn set_param(&mut self, _cx: &UnitCx, _param: UnitParam, _value: f64) -> Option<f64> {
        None
    }
    /// Whether edits its owner sent wait for the unit's next `process` (a plugin takes its parameters
    /// there). While no device runs nothing renders, so the rack gives such a unit one silent frame: a tone
    /// saved meanwhile then holds what its sliders show. Never allocates, locks or waits.
    fn owes_edits(&self) -> bool {
        false
    }
    /// The bypass, on its frame (`cx.frame`, before the frames from it are rendered): an install that
    /// arrives bypassed, [`Command::SetUnitBypass`], [`Action::ToggleUnit`]. True: the unit bypasses
    /// itself (`docs/unit-contract.md` §3: ECHO, REVERB and RING MOD close their input and ring out, the
    /// OTT crossfades) and its seat passes its output on; false (the default): the seat crossfades to its
    /// input delayed by the unit's latency over 10 ms and back, the unit still called. Either way the
    /// chain's latency stays. Never allocates, locks or waits.
    fn set_bypass(&mut self, _cx: &UnitCx, _bypassed: bool) -> bool {
        false
    }
    /// Hand over and restart the meter fold (`docs/unit-contract.md` §2). False: it shows nothing
    /// (either this unit carries no band meter, or no samples were rendered since the last take).
    /// Never allocates, locks or waits.
    fn take_meter(&mut self, _bands: &mut [BandMeter; 3]) -> bool {
        false
    }
    /// Called once, after the last `process` and before the unit leaves the engine (CLAP
    /// `stop_processing`, VST3 `setProcessing(0)`); on the audio thread while a device runs, or on the
    /// thread that holds the engine while none does. May come without any `process` before it.
    fn stop(&mut self);
    /// The host's way back to its concrete unit.
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send>;
}

/// What a port message asked ([`Event::Seat`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatOp {
    /// An install at an index, a source's at the head; a replacement or a withdrawn seat's reseat.
    Install,
    Remove,
    /// The unit leaves and its seat stays (`docs/unit-contract.md` §3 lifecycle).
    Withdraw,
    Move,
    /// The slot's whole chain and its gain for another's ([`crate::SlotPort::exchange`]); its answer names
    /// the new head, or 0 for an empty chain.
    Exchange,
}

/// Why a port message did nothing: the units a refused install or exchange brought come straight back on
/// the port, never started or stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatRefusal {
    /// The chain already seats [`MAX_UNITS`].
    Full,
    /// The chain would sum past [`max_chain_latency`].
    Latency,
    /// The id is 0, already seated in either slot, or twice in one exchange.
    Id,
    /// A source goes only at the head (a seated source is replaced only when the install names it in
    /// `replaces`), and no effect goes ahead of a source; a move cannot take a source from the head or
    /// put an effect ahead of it.
    Placement,
    /// A removal, withdrawal or move of an id the slot does not seat (a withdrawal: one it seats a unit
    /// in), or an install that `replaces` one; or a message one of whose units panicked when its kind was read or its bypass set.
    Unknown,
}

/// How the engine took a port message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatOutcome {
    Applied,
    Refused(SeatRefusal),
    /// Held in its port, the slot's later messages behind it, until no capture holds the alignment: an
    /// install, removal or reseat that changes the chain's latency sum or its role, and every exchange
    /// (`docs/unit-contract.md` §7). When the hold ends it resolves with one second [`Event::Seat`]:
    /// `Applied` on its frame (before its [`Event::Chain`]) or `Refused(why)`.
    Waiting,
}
